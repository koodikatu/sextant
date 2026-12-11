//! Open connections: the user's session and the metadata session, their health, and the
//! operations that run on them.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, PoisonError, Weak};
use std::task::Poll;
use std::time::Duration;

use jiff::tz::TimeZone;
use sextant_core::connection::SslMode;
use sextant_core::transaction::TransactionState;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_postgres::config::SslMode as PgSslMode;
use tokio_postgres::{AsyncMessage, CancelToken, Client, SimpleQueryMessage, Statement};

use crate::connect::{ChannelBinding, ConnectParams, TargetSession, connection_attempt};
use crate::error::{ConnectError, LostReason, Notice, QueryError};
use crate::operation::{self, CancelRequest, Control, Interruption, Operation};
use crate::runtime::RuntimeHandle;
use crate::socket::{Address, Socket, Target};
use crate::tls::{self, Attempt, ChannelBindingProblem, Connector, Encryption, TlsStream};
use crate::type_lookup::{TypeSource, changes_types};
use crate::wire::{self, Observer, Ready};

/// How long delivering a cancel request may take when the connection has no timeout.
const CANCEL_TIMEOUT: Duration = crate::connect::DEFAULT_CONNECT_TIMEOUT;

/// The two sessions of a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SessionKind {
    /// Where the user's SQL runs, with the user's transactions and session settings.
    User,
    /// Where Sextant loads metadata, so introspection never touches the user's transactions or
    /// session state (development rules §3). Read-only: every transaction on it defaults to
    /// `READ ONLY`.
    Metadata,
}

/// Whether a session's connection is still there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    /// Connected.
    Open,
    /// The connection is gone. Sextant does not reconnect by itself: the user decides, with
    /// [`Connection::reconnect`]. Once the [`Runtime`](crate::Runtime) has stopped, the reason
    /// is always [`LostReason::RuntimeStopped`].
    Lost(LostReason),
}

/// One row of a text result: each column's value as PostgreSQL prints it, or `None` for NULL.
pub type TextRow = Vec<Option<String>>;

/// A connection to a database: two sessions on the same server, as the same role.
///
/// Dropping the connection closes both sessions.
#[derive(Debug)]
pub struct Connection {
    user: Session,
    metadata: Session,
    params: ConnectParams,
}

impl Connection {
    /// The session where the user's SQL runs.
    pub fn user(&self) -> &Session {
        &self.user
    }

    /// The read-only session for introspection.
    pub fn metadata(&self) -> &Session {
        &self.metadata
    }

    /// The parameters the connection was opened with.
    pub fn params(&self) -> &ConnectParams {
        &self.params
    }

    /// The server's version, as the user session reported it. See [`Session::server_version`].
    pub fn server_version(&self) -> &str {
        self.user.server_version()
    }

    /// The weaker encryption of the two sessions. They are set up alike, but `allow` and
    /// `prefer` decide for each session separately.
    pub fn encryption(&self) -> Encryption {
        self.user.encryption().min(self.metadata.encryption())
    }

    /// [`Health::Lost`] as soon as either session is lost, else [`Health::Open`].
    pub fn health(&self) -> Health {
        match self.user.health() {
            Health::Open => self.metadata.health(),
            lost => lost,
        }
    }

    /// Resolves when either session is lost, with the session and the reason. Any executor
    /// can await it.
    pub fn lost(&self) -> impl Future<Output = (SessionKind, LostReason)> + Send + 'static {
        let user = self.user.lost();
        let metadata = self.metadata.lost();
        async move {
            tokio::select! {
                biased;
                reason = user => (SessionKind::User, reason),
                reason = metadata => (SessionKind::Metadata, reason),
            }
        }
    }

    /// Whether the user's open transaction has changed anything yet: `Some(true)` once it has
    /// written (and so been given a transaction ID), `Some(false)` while it has only read, and
    /// `None` when the server doesn't say. Also `Some(false)` when no transaction is open.
    ///
    /// Asked on the metadata session, from `pg_stat_activity`, so nothing runs on the user's
    /// session and its transaction is left alone (development rules §3, §6).
    pub fn uncommitted_changes(&self) -> Operation<Option<bool>, QueryError> {
        let process_id = i32::try_from(self.user.process_id()).unwrap_or(0);
        self.metadata.run(move |client| async move {
            let row = client
                .query_opt(
                    "SELECT backend_xid IS NOT NULL FROM pg_catalog.pg_stat_activity \
                     WHERE pid = $1",
                    &[&process_id],
                )
                .await?;
            Ok::<_, tokio_postgres::Error>(row.and_then(|row| row.get::<_, Option<bool>>(0)))
        })
    }

    /// Makes the user's session forget the types it looked up on the metadata session
    /// (ADR 0021), as the user refreshes the schema: an enum keeps its OID when another session
    /// adds or renames its labels, so only a new lookup sees them. The next statement that
    /// needs a type looks it up again on the metadata session, and a lookup running now serves
    /// its own statement but isn't remembered.
    ///
    /// Runs nothing on either session, and leaves the user's transaction alone.
    pub fn forget_types(&self) {
        self.user.inner.types.forget();
    }

    /// Opens a new connection with the same parameters, for when the user asks to reconnect.
    /// This connection is left as it is.
    pub fn reconnect(&self) -> Operation<Connection, ConnectError> {
        connect(&self.user.inner.runtime, self.params.clone())
    }
}

/// One PostgreSQL session: a server process, with its own transactions and settings. Cheap to
/// clone; clones share the session.
///
/// A session runs one operation at a time, in the order they were started.
#[derive(Clone)]
pub struct Session {
    inner: Arc<SessionInner>,
}

struct SessionInner {
    kind: SessionKind,
    client: Arc<Client>,
    cancel_token: CancelToken,
    connector: Connector,
    encryption: Encryption,
    /// The server's version, as it reported it when the session started.
    server_version: String,
    /// The server and the address the session reached, for cancel requests.
    target: Target,
    address: Address,
    health: watch::Receiver<Health>,
    time_zone: watch::Receiver<ZoneSetting>,
    /// `default_transaction_read_only`, as the server last reported it.
    read_only: watch::Receiver<bool>,
    /// What the server said when it was last ready for a query, and its process ID.
    published: Arc<wire::Published>,
    ready: watch::Receiver<Ready>,
    /// Asks the connection task to confirm that it has published everything it read so far.
    settle: mpsc::UnboundedSender<oneshot::Sender<()>>,
    /// Where the connection task sends the server's notices, while someone listens.
    notices: Arc<NoticeListener>,
    /// Done when the operation started last has finished: the end of the queue of operations
    /// waiting for their turn.
    queue: std::sync::Mutex<Option<oneshot::Receiver<()>>>,
    runtime: RuntimeHandle,
    cancel_timeout: Duration,
    /// Where the types of the session's statements are looked up: on the user's session, the
    /// metadata session.
    types: TypeSource,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("kind", &self.inner.kind)
            .field("encryption", &self.inner.encryption)
            .field("health", &self.health())
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Which of the connection's sessions this is.
    pub fn kind(&self) -> SessionKind {
        self.inner.kind
    }

    /// Whether the session is encrypted, and how well the server was checked.
    pub fn encryption(&self) -> Encryption {
        self.inner.encryption
    }

    /// The server's version, such as `17.2` or `16.4 (Debian 16.4-1)`, as the server reported
    /// it when the session started (the `server_version` parameter). No SQL is run for it.
    /// Empty if the server didn't report it.
    pub fn server_version(&self) -> &str {
        &self.inner.server_version
    }

    /// Whether the session's connection is still there.
    pub fn health(&self) -> Health {
        // Checked first: the shutdown may have closed the connection, or dropped the task that
        // watches it, in either order.
        if self.inner.runtime.is_stopped() {
            return Health::Lost(LostReason::RuntimeStopped);
        }
        let health = self.inner.health.borrow().clone();
        if health == Health::Open && self.inner.health.has_changed().is_err() {
            // The task watching the connection is gone without a word: the runtime stopped.
            return Health::Lost(LostReason::RuntimeStopped);
        }
        health
    }

    /// The session's `TimeZone` setting, as the server last reported it. It follows
    /// `SET TIME ZONE`: once an operation has finished, this reflects what it changed.
    pub fn time_zone_name(&self) -> String {
        self.inner.time_zone.borrow().name.clone()
    }

    /// The time zone to show timestamps with time zone in: the session's `TimeZone` setting,
    /// so values look as they do in `psql` on the same session. If Sextant doesn't know the
    /// setting's name, UTC; the UTC offset is always shown, so values stay unambiguous.
    pub fn time_zone(&self) -> TimeZone {
        self.inner.time_zone.borrow().zone.clone()
    }

    /// Whether a transaction block is open, as the server said when it was last ready for a
    /// query (its `ReadyForQuery` status). Once an operation has finished, this includes what it
    /// did, also when it failed.
    pub fn transaction(&self) -> TransactionState {
        self.inner.ready.borrow().state
    }

    /// Watches [`Session::transaction`]: see [`TransactionWatch`].
    pub fn watch_transaction(&self) -> TransactionWatch {
        let mut ready = self.inner.ready.clone();
        ready.mark_unchanged();
        TransactionWatch {
            ready,
            lost: Box::pin(self.lost()),
        }
    }

    /// The server process's ID (`pg_backend_pid()`), as the server sent it when the session
    /// started. No SQL is run for it.
    pub fn process_id(&self) -> u32 {
        self.inner.published.process_id()
    }

    /// Whether every transaction on the session is read-only by default: the
    /// `default_transaction_read_only` setting, as the server last reported it. Read-only
    /// connections and the metadata session start with it on.
    pub fn is_read_only(&self) -> bool {
        *self.inner.read_only.borrow()
    }

    /// Commits the open transaction block. With no block open, the server warns and does
    /// nothing; in a failed block, `COMMIT` rolls back, as in `psql`.
    pub fn commit(&self) -> Operation<(), QueryError> {
        self.run(|client| async move { client.batch_execute("COMMIT").await })
    }

    /// Rolls back the open transaction block.
    pub fn rollback(&self) -> Operation<(), QueryError> {
        self.run(|client| async move { client.batch_execute("ROLLBACK").await })
    }

    /// Resolves when the session's connection is lost. Any executor can await it.
    pub fn lost(&self) -> impl Future<Output = LostReason> + Send + 'static {
        let mut health = self.inner.health.clone();
        let runtime = self.inner.runtime.clone();
        async move {
            let reason = match health
                .wait_for(|health| matches!(health, Health::Lost(_)))
                .await
            {
                Ok(health) => match &*health {
                    Health::Lost(reason) => reason.clone(),
                    Health::Open => LostReason::RuntimeStopped,
                },
                Err(_) => LostReason::RuntimeStopped,
            };
            if runtime.is_stopped() {
                LostReason::RuntimeStopped
            } else {
                reason
            }
        }
    }

    /// Runs one or more SQL statements with the simple query protocol and returns every row
    /// they produce, as text.
    ///
    /// Meant for small results, such as checking a connection; the query engine streams large
    /// results instead. The text is never logged.
    pub fn query_text(&self, sql: impl Into<String>) -> Operation<Vec<TextRow>, QueryError> {
        let sql = sql.into();
        self.run(move |client| async move {
            let messages = client.simple_query(&sql).await?;
            Ok::<_, tokio_postgres::Error>(
                messages
                    .into_iter()
                    .filter_map(|message| match message {
                        SimpleQueryMessage::Row(row) => Some(
                            (0..row.len())
                                .map(|i| row.get(i).map(str::to_owned))
                                .collect(),
                        ),
                        _ => None,
                    })
                    .collect(),
            )
        })
    }

    /// Runs `work` with the session's client, as a cancellable operation that waits for its
    /// turn. The building block for everything that runs on a session.
    pub(crate) fn run<T, E, F, Fut>(&self, work: F) -> Operation<T, QueryError>
    where
        F: FnOnce(Arc<Client>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, E>> + Send + 'static,
        E: WorkError + 'static,
        T: Send + 'static,
    {
        let control = self.control();
        let task_control = control.clone();
        let session = self.clone();
        let place = self.queue();
        operation::spawn_controlled(
            &self.inner.runtime,
            control,
            async move { session.perform(&task_control, place, work).await },
            query_interrupted,
        )
    }

    async fn perform<T, E, F, Fut>(
        &self,
        control: &Control,
        place: Place,
        work: F,
    ) -> Result<T, QueryError>
    where
        F: FnOnce(Arc<Client>) -> Fut,
        Fut: Future<Output = Result<T, E>>,
        E: WorkError,
    {
        let turn = self.begin(control, place).await?;
        let result = work(self.inner.client.clone()).await;
        self.end(control, turn).await;
        result.map_err(|err| err.into_query_error(control.is_canceled()))
    }

    /// A reference to this session that doesn't keep it open.
    pub(crate) fn downgrade(&self) -> WeakSession {
        WeakSession(Arc::downgrade(&self.inner))
    }

    /// The control of a new operation on this session, which cancels with a cancel request.
    pub(crate) fn control(&self) -> Arc<Control> {
        Control::for_session(CancelRequest {
            token: self.inner.cancel_token.clone(),
            tls: self.inner.connector.clone(),
            target: self.inner.target.clone(),
            address: self.inner.address.clone(),
            runtime: self.inner.runtime.tokio().clone(),
            timeout: self.inner.cancel_timeout,
        })
    }

    /// The runtime the session's work runs on.
    pub(crate) fn runtime(&self) -> &RuntimeHandle {
        &self.inner.runtime
    }

    /// The driver's client, for an operation that has its turn.
    pub(crate) fn client(&self) -> &Client {
        &self.inner.client
    }

    /// Prepares `sql` for an operation that has its turn. The types the driver doesn't know are
    /// looked up on the connection's metadata session, never on this one (see
    /// [`TypeSource::look_up`]), so nothing but `sql` runs here. Check `control` afterwards: a
    /// cancel while the lookup waited reaches no statement on this session.
    pub(crate) async fn prepare(
        &self,
        control: &Control,
        sql: &str,
    ) -> Result<Statement, tokio_postgres::Error> {
        self.inner
            .client
            .prepare_with_type_lookup(sql, |oids| self.inner.types.look_up(control, oids))
            .await
    }

    /// Called after each statement of the user's own, `sql`, for an operation that has its
    /// turn. A statement that can change types, such as `ALTER TYPE ... ADD VALUE`, makes the
    /// session forget the types it found before, and so does the end of the transaction it ran
    /// in, here or when the operation ends: an enum keeps its OID when its labels change, and
    /// the metadata session sees the change only once it commits (ADR 0021).
    pub(crate) async fn statement_ran(&self, sql: &str) {
        if changes_types(sql) {
            self.inner.types.types_changed();
        }
        if self.inner.types.waits_for_transaction_end() {
            // The statement's `ReadyForQuery` may still be on its way.
            self.answered().await;
            self.inner.types.transaction_is(self.transaction());
        }
    }

    /// A place at the end of the queue of operations, for an operation being started. Taken
    /// when the operation starts, not when its task first runs, so operations run in the order
    /// they were started.
    pub(crate) fn queue(&self) -> Place {
        let (done, next) = oneshot::channel();
        let mut queue = self
            .inner
            .queue
            .lock()
            // An `Option` is always consistent: nothing to repair after a panic.
            .unwrap_or_else(PoisonError::into_inner);
        Place {
            previous: queue.replace(next),
            done,
        }
    }

    /// Waits for the operation's turn and marks it running. Fails if it is canceled first, or
    /// if the session's connection is gone.
    pub(crate) async fn begin(&self, control: &Control, place: Place) -> Result<Turn, QueryError> {
        let Place { mut previous, done } = place;
        let waited = tokio::select! {
            biased;
            () = control.canceled() => false,
            () = after(previous.as_mut()) => true,
        };
        if !waited {
            // The operations after this one still wait for the ones before it.
            self.inner.runtime.tokio().spawn(async move {
                after(previous.as_mut()).await;
                drop(done);
            });
            return Err(QueryError::Canceled);
        }
        let turn = Turn { _done: done };
        if !control.start() {
            return Err(QueryError::Canceled);
        }
        if let Health::Lost(_) = self.health() {
            control.finish();
            return Err(QueryError::ConnectionLost);
        }
        Ok(turn)
    }

    /// Ends an operation that [`Session::begin`] started, and passes the turn on.
    pub(crate) async fn end(&self, control: &Control, turn: Turn) {
        self.answered().await;
        self.settled().await;
        self.inner.types.transaction_is(self.transaction());
        if let Some(request) = control.finish() {
            // Hold the turn until the server has the cancel request, so it can't hit the
            // next operation.
            let _ = request.await;
        }
        drop(turn);
    }

    /// Receives the server's notices until the returned listener is dropped. Only one listener
    /// at a time: the operation that has the turn.
    pub(crate) fn listen_for_notices(&self) -> Notices {
        let (sender, receiver) = mpsc::unbounded_channel();
        *self.inner.notices.lock() = Some(sender);
        Notices {
            receiver,
            listener: self.inner.notices.clone(),
        }
    }
}

/// A [`Session`] that may have been closed: it doesn't keep the session open.
#[derive(Clone)]
pub(crate) struct WeakSession(Weak<SessionInner>);

impl WeakSession {
    /// The session, while something else keeps it open.
    pub(crate) fn upgrade(&self) -> Option<Session> {
        self.0.upgrade().map(|inner| Session { inner })
    }
}

/// Tells when the server reports a session's transaction state. Created by
/// [`Session::watch_transaction`].
pub struct TransactionWatch {
    ready: watch::Receiver<Ready>,
    lost: Pin<Box<dyn Future<Output = LostReason> + Send>>,
}

impl TransactionWatch {
    /// Waits until the server is ready for a query again, which it is after every statement,
    /// and returns the transaction state it reported, changed or not. `None` once the session
    /// is lost: its transaction is gone with it. Any executor can await it.
    pub async fn next(&mut self) -> Option<TransactionState> {
        tokio::select! {
            biased;
            _ = &mut self.lost => None,
            changed = self.ready.changed() => {
                changed.ok()?;
                Some(self.ready.borrow_and_update().state)
            }
        }
    }
}

impl std::fmt::Debug for TransactionWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TransactionWatch")
            .field("state", &self.ready.borrow().state)
            .finish_non_exhaustive()
    }
}

/// An operation's place in the queue of a session's operations.
pub(crate) struct Place {
    /// Done when the operation before this one has finished; `None` for the first.
    previous: Option<oneshot::Receiver<()>>,
    /// Dropped when this operation has finished.
    done: oneshot::Sender<()>,
}

/// An operation's turn on its session. Dropping it lets the next operation run.
pub(crate) struct Turn {
    _done: oneshot::Sender<()>,
}

/// Resolves when the operation before has finished: it dropped its end of the channel.
async fn after(previous: Option<&mut oneshot::Receiver<()>>) {
    if let Some(previous) = previous {
        let _ = previous.await;
    }
}

/// An error from work on a session, turned into a [`QueryError`] when the work ends.
pub(crate) trait WorkError: Send {
    /// The error as the operation reports it. `canceled` says whether the user canceled the
    /// operation.
    fn into_query_error(self, canceled: bool) -> QueryError;
}

impl WorkError for tokio_postgres::Error {
    fn into_query_error(self, canceled: bool) -> QueryError {
        QueryError::from_driver(&self, canceled)
    }
}

impl Session {
    /// Waits until the server has answered everything sent to it with a `ReadyForQuery`, so
    /// [`Session::transaction`] includes what the operation did, or until the connection is
    /// gone.
    pub(crate) async fn answered(&self) {
        tokio::select! {
            biased;
            () = self.inner.published.answered() => {}
            _ = self.lost() => {}
        }
    }

    /// Waits until the connection task has published the settings the server reported along
    /// with the last result, such as a new `TimeZone`, and passed on its notices. The task does
    /// that before it handles the request, so a finished operation's changes are always
    /// visible.
    pub(crate) async fn settled(&self) {
        let (done, confirmed) = oneshot::channel();
        if self.inner.settle.send(done).is_ok() {
            let _ = confirmed.await;
        }
    }
}

/// Where the connection task sends notices: nowhere unless an operation listens, so notices
/// never pile up.
#[derive(Default)]
struct NoticeListener(std::sync::Mutex<Option<mpsc::UnboundedSender<Notice>>>);

impl NoticeListener {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<mpsc::UnboundedSender<Notice>>> {
        // An `Option` is always consistent: nothing to repair after a panic.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, notice: Notice) {
        if let Some(sender) = &*self.lock() {
            let _ = sender.send(notice);
        }
    }
}

/// The notices a session receives while this is alive; see [`Session::listen_for_notices`].
pub(crate) struct Notices {
    receiver: mpsc::UnboundedReceiver<Notice>,
    listener: Arc<NoticeListener>,
}

impl Notices {
    /// The next notice that has arrived, without waiting.
    pub(crate) fn try_next(&mut self) -> Option<Notice> {
        self.receiver.try_recv().ok()
    }
}

impl Drop for Notices {
    fn drop(&mut self) {
        *self.listener.lock() = None;
    }
}

/// The session's `TimeZone` setting and the time zone it names.
#[derive(Clone, Debug)]
struct ZoneSetting {
    name: String,
    zone: TimeZone,
}

impl ZoneSetting {
    fn new(name: &str) -> ZoneSetting {
        let zone = crate::value::resolve_time_zone(name).unwrap_or_else(|| {
            tracing::warn!("unknown session time zone; showing timestamps with time zone in UTC");
            TimeZone::UTC
        });
        ZoneSetting {
            name: name.to_owned(),
            zone,
        }
    }
}

fn query_interrupted(why: Interruption) -> QueryError {
    match why {
        Interruption::Canceled => QueryError::Canceled,
        Interruption::RuntimeStopped => QueryError::RuntimeStopped,
    }
}

fn connect_interrupted(why: Interruption) -> ConnectError {
    match why {
        Interruption::Canceled => ConnectError::Canceled,
        Interruption::RuntimeStopped => ConnectError::RuntimeStopped,
    }
}

/// Opens a connection on `runtime`: both sessions, at the same time.
pub(crate) fn connect(
    runtime: &RuntimeHandle,
    params: ConnectParams,
) -> Operation<Connection, ConnectError> {
    operation::spawn_abortable(runtime, open(runtime.clone(), params), connect_interrupted)
}

async fn open(runtime: RuntimeHandle, params: ConnectParams) -> Result<Connection, ConnectError> {
    let span = connection_attempt(&params);
    let result = async {
        let user = params.resolved_user(|key| std::env::var(key).ok())?;
        let attempts = tls::plan(
            &params.tls,
            &params.host,
            params.default_cert_dir.as_deref(),
        )?;
        let attempts = binding_attempts(attempts, params.tls.mode, params.channel_binding)?;
        let (user_session, metadata) = tokio::try_join!(
            open_session(SessionKind::User, &runtime, &params, &user, &attempts),
            open_session(SessionKind::Metadata, &runtime, &params, &user, &attempts),
        )?;
        user_session.inner.types.set_metadata(metadata.downgrade());
        Ok(Connection {
            user: user_session,
            metadata,
            params: params.clone(),
        })
    };
    let result: Result<Connection, ConnectError> =
        tracing::Instrument::instrument(result, span.clone()).await;
    span.in_scope(|| match &result {
        Ok(connection) => {
            tracing::info!(encryption = ?connection.encryption(), "connected");
        }
        Err(err) => tracing::warn!(error = err.category(), "connection failed"),
    });
    result
}

/// The attempts that can meet `channel_binding` under `sslmode`. With `require`, only a TLS
/// session can be bound: attempts that can only end up without TLS are dropped, and when none
/// is left the connection fails before it starts. When the `sslmode` itself does not insist on
/// TLS (`allow`, `prefer`), a server without TLS is reported as a channel binding problem rather
/// than a TLS one.
fn binding_attempts(
    mut attempts: Vec<Attempt>,
    sslmode: SslMode,
    channel_binding: ChannelBinding,
) -> Result<Vec<Attempt>, ConnectError> {
    if channel_binding == ChannelBinding::Require {
        attempts.retain(|attempt| attempt.forces_tls() != Some(false));
        if attempts.is_empty() {
            return Err(ConnectError::ChannelBinding(
                ChannelBindingProblem::NotEncrypted,
            ));
        }
        if matches!(sslmode, SslMode::Allow | SslMode::Prefer) {
            for attempt in &mut attempts {
                attempt.mode = PgSslMode::Prefer;
            }
        }
    }
    Ok(attempts)
}

/// Opens one session, trying the attempts in order. A later attempt is only tried when
/// [`worth_retrying`] says so.
async fn open_session(
    kind: SessionKind,
    runtime: &RuntimeHandle,
    params: &ConnectParams,
    user: &str,
    attempts: &[Attempt],
) -> Result<Session, ConnectError> {
    let mut last_error = None;
    let mut used_tls = None;
    for attempt in attempts {
        if let (Some(previous), Some(error)) = (used_tls, &last_error)
            && !worth_retrying(error, previous, attempt)
        {
            break;
        }
        let connector = attempt.connector();
        match open_once(kind, runtime, params, user, attempt, connector.clone()).await {
            Ok(session) => return Ok(session),
            Err(err) => {
                used_tls = Some(connector.was_used());
                last_error = Some(err);
            }
        }
    }
    Err(last_error.unwrap_or(ConnectError::Protocol(
        "no connection attempt was made".into(),
    )))
}

/// Whether `next` is worth trying after an attempt failed with `error`, as libpq decides for
/// `allow` and `prefer`. `used_tls` says whether the failed attempt had set up a TLS session.
///
/// - The server refused the session: try again if `next` changes whether TLS is used.
/// - TLS failed, typically in the handshake: try again if `next` goes without TLS, which only
///   `prefer` plans after a TLS attempt. libpq does this in every supported version, before
///   and after PostgreSQL 17's rework of encryption negotiation. It is a downgrade, but
///   `prefer` never protects against an active attacker, and the session then reports
///   [`Encryption::None`].
/// - Anything else (network, timeout, settings) would fail the same way again.
fn worth_retrying(error: &ConnectError, used_tls: bool, next: &Attempt) -> bool {
    match error {
        ConnectError::Tls(_) => next.forces_tls() == Some(false),
        error if error.is_server_refusal() => next.forces_tls().is_none_or(|tls| tls != used_tls),
        _ => false,
    }
}

async fn open_once(
    kind: SessionKind,
    runtime: &RuntimeHandle,
    params: &ConnectParams,
    user: &str,
    attempt: &Attempt,
    connector: Connector,
) -> Result<Session, ConnectError> {
    let config = driver_config(kind, params, user, attempt.mode);
    let target = Target {
        host: params.host.clone(),
        port: params.port,
        keepalives: params.keepalives,
    };
    let published = wire::Published::new();
    let connecting = async {
        let (socket, address) = target.connect().await.map_err(ConnectError::Network)?;
        // Unless TLS is off, the driver asks for it first, and the server answers with one
        // byte that is not a message.
        let socket = socket.observed(Observer::new(
            published.clone(),
            attempt.mode != PgSslMode::Disable,
        ));
        let (client, connection) = config
            .connect_raw(socket, connector.handshake(&params.host))
            .await
            .map_err(|err| match ConnectError::from_driver(err) {
                ConnectError::ChannelBinding(_) => {
                    ConnectError::ChannelBinding(connector.binding_problem())
                }
                other => other,
            })?;
        Ok::<_, ConnectError>((client, connection, address))
    };
    let (client, connection, address) = match params.connect_timeout {
        Some(timeout) => tokio::time::timeout(timeout, connecting)
            .await
            .map_err(|_| ConnectError::Timeout(timeout))?,
        None => connecting.await,
    }?;
    check_target_session(
        params.target_session,
        &connection,
        forces_read_only(kind, params),
    )?;
    let encryption = connector.encryption();
    let server_version = connection
        .parameter(SERVER_VERSION)
        .unwrap_or_default()
        .to_owned();
    let (health_sender, health) = watch::channel(Health::Open);
    let (time_zone_sender, time_zone) = watch::channel(ZoneSetting::new(
        connection.parameter(TIME_ZONE).unwrap_or("UTC"),
    ));
    let (read_only_sender, read_only) =
        watch::channel(connection.parameter(READ_ONLY) == Some("on"));
    let (settle, settle_requests) = mpsc::unbounded_channel();
    let notices = Arc::new(NoticeListener::default());
    runtime.tokio().spawn(drive(
        kind,
        connection,
        Published {
            health: health_sender,
            time_zone: time_zone_sender,
            read_only: read_only_sender,
            notices: notices.clone(),
        },
        settle_requests,
        runtime.clone(),
    ));
    let ready = published.subscribe();
    Ok(Session {
        inner: Arc::new(SessionInner {
            kind,
            cancel_token: client.cancel_token(),
            client: Arc::new(client),
            connector,
            encryption,
            server_version,
            target,
            address,
            health,
            time_zone,
            read_only,
            published,
            ready,
            settle,
            notices,
            queue: std::sync::Mutex::new(None),
            runtime: runtime.clone(),
            cancel_timeout: params.connect_timeout.unwrap_or(CANCEL_TIMEOUT),
            types: TypeSource::default(),
        }),
    })
}

/// Whether Sextant starts the session with `default_transaction_read_only` on: the metadata
/// session always, the user's session on read-only connections.
fn forces_read_only(kind: SessionKind, params: &ConnectParams) -> bool {
    kind == SessionKind::Metadata || params.read_only
}

/// Checks libpq's `target_session_attrs` with what the server reported when the session
/// started (`in_hot_standby` and `default_transaction_read_only`, which every supported
/// version reports), as libpq does since PostgreSQL 14, so no SQL runs for it. When Sextant made
/// the session read-only itself, only a standby refuses writes.
fn check_target_session(
    target: TargetSession,
    connection: &tokio_postgres::Connection<Socket, TlsStream>,
    forced_read_only: bool,
) -> Result<(), ConnectError> {
    let on = |name: &str| connection.parameter(name) == Some("on");
    let standby = on(HOT_STANDBY);
    let read_only = on(READ_ONLY);
    let refusal = match target {
        TargetSession::ReadWrite if standby || (read_only && !forced_read_only) => {
            "database does not allow writes"
        }
        TargetSession::ReadOnly if !standby && !read_only => "database is not read only",
        _ => return Ok(()),
    };
    Err(ConnectError::Network(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        refusal,
    )))
}

/// The tokio-postgres configuration for one session.
fn driver_config(
    kind: SessionKind,
    params: &ConnectParams,
    user: &str,
    ssl_mode: tokio_postgres::config::SslMode,
) -> tokio_postgres::Config {
    // Sextant opens the socket itself (ADR 0018): host, port, keepalives and
    // `target_session_attrs` are handled in `open_once`, not by the driver.
    let mut config = tokio_postgres::Config::new();
    config
        .user(user)
        .ssl_mode(ssl_mode)
        .channel_binding(match params.channel_binding {
            ChannelBinding::Disable => tokio_postgres::config::ChannelBinding::Disable,
            ChannelBinding::Prefer => tokio_postgres::config::ChannelBinding::Prefer,
            ChannelBinding::Require => tokio_postgres::config::ChannelBinding::Require,
        });
    if !params.database.is_empty() {
        config.dbname(&params.database);
    }
    if let Some(password) = &params.password {
        config.password(password.expose());
    }
    let name = params.effective_application_name();
    match kind {
        SessionKind::User => config.application_name(name),
        SessionKind::Metadata => config.application_name(format!("{name} (metadata)")),
    };
    let mut options: Vec<&str> = params
        .server_options
        .as_deref()
        .map(str::trim)
        .filter(|options| !options.is_empty())
        .into_iter()
        .collect();
    // Last, so the user's own options can't turn it off. On the user's session of a read-only
    // connection, the server refuses writes, not just the UI (development rules §2).
    if forces_read_only(kind, params) {
        options.push("-c default_transaction_read_only=on");
    }
    if !options.is_empty() {
        config.options(options.join(" "));
    }
    config
}

/// The run-time parameter with the session's time zone, which the server reports whenever it
/// changes.
const TIME_ZONE: &str = "TimeZone";
/// The parameter the server reports its version in when a session starts.
const SERVER_VERSION: &str = "server_version";
/// The setting that makes transactions read-only by default, which the server reports whenever
/// it changes.
const READ_ONLY: &str = "default_transaction_read_only";
/// Whether the server is a standby, which the server reports.
const HOT_STANDBY: &str = "in_hot_standby";

/// What the connection task publishes to the session.
struct Published {
    health: watch::Sender<Health>,
    time_zone: watch::Sender<ZoneSetting>,
    read_only: watch::Sender<bool>,
    notices: Arc<NoticeListener>,
}

/// Drives a session's connection until it ends, then records why. Publishes the session's time
/// zone whenever the server reports a new one, and passes notices to the operation listening
/// for them.
///
/// Notices are never logged: they can contain data (development rules §6). Nobody listening,
/// they are dropped.
async fn drive(
    kind: SessionKind,
    mut connection: tokio_postgres::Connection<Socket, TlsStream>,
    published: Published,
    mut settle_requests: mpsc::UnboundedReceiver<oneshot::Sender<()>>,
    runtime: RuntimeHandle,
) {
    let Published {
        health,
        time_zone,
        read_only,
        notices,
    } = published;
    let reason = loop {
        let message = std::future::poll_fn(|cx| {
            let message = connection.poll_message(cx);
            if let Some(name) = connection.parameter(TIME_ZONE) {
                time_zone.send_if_modified(|current| {
                    let changed = current.name != name;
                    if changed {
                        *current = ZoneSetting::new(name);
                    }
                    changed
                });
            }
            let on = connection.parameter(READ_ONLY) == Some("on");
            read_only.send_if_modified(|current| std::mem::replace(current, on) != on);
            // Everything read so far is published: confirm to operations that wait for it.
            while let Poll::Ready(Some(done)) = settle_requests.poll_recv(cx) {
                let _ = done.send(());
            }
            message
        })
        .await;
        match message {
            Some(Ok(AsyncMessage::Notice(notice))) => notices.send(Notice::from(&notice)),
            // Notifications (`LISTEN`): nothing listens to them yet.
            Some(Ok(_)) => {}
            Some(Err(err)) => break LostReason::from_driver(&err),
            None => break LostReason::Closed,
        }
    };
    // A stopping runtime closes connections as it goes: that is not worth a warning.
    if health.receiver_count() > 0 && !runtime.is_stopped() {
        tracing::warn!(session = ?kind, reason = lost_category(&reason), "session lost");
    }
    health.send_replace(Health::Lost(reason));
}

fn lost_category(reason: &LostReason) -> &'static str {
    match reason {
        LostReason::Terminated(_) => "terminated",
        LostReason::Network(_) => "network",
        LostReason::Closed => "closed",
        LostReason::Protocol(_) => "protocol",
        LostReason::RuntimeStopped => "runtime-stopped",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sextant_core::secret::Secret;

    fn params() -> ConnectParams {
        let mut params = ConnectParams::new("db.test", 5433, "shop", "app");
        params.password = Some(Secret::new("pw"));
        params
    }

    #[test]
    fn the_user_session_gets_the_users_settings() {
        let mut params = params();
        params.server_options = Some(" -c search_path=app ".into());
        params.channel_binding = ChannelBinding::Require;
        let config = driver_config(SessionKind::User, &params, "app", PgSslMode::Require);
        assert_eq!(
            config.get_channel_binding(),
            tokio_postgres::config::ChannelBinding::Require
        );
        assert_eq!(config.get_user(), Some("app"));
        assert_eq!(config.get_dbname(), Some("shop"));
        assert_eq!(config.get_password(), Some(&b"pw"[..]));
        assert_eq!(config.get_ssl_mode(), PgSslMode::Require);
        assert_eq!(config.get_application_name(), Some(sextant_core::APP_NAME));
        assert_eq!(config.get_options(), Some("-c search_path=app"));
        // Sextant opens the socket itself: the driver gets no host.
        assert!(config.get_hosts().is_empty());

        // A read-only connection's user session is read-only on the server, whatever the
        // user's own options say.
        params.read_only = true;
        params.server_options = Some("-c default_transaction_read_only=off".into());
        let config = driver_config(SessionKind::User, &params, "app", PgSslMode::Require);
        assert_eq!(
            config.get_options(),
            Some("-c default_transaction_read_only=off -c default_transaction_read_only=on")
        );
        params.server_options = None;
        let config = driver_config(SessionKind::User, &params, "app", PgSslMode::Require);
        assert_eq!(
            config.get_options(),
            Some("-c default_transaction_read_only=on")
        );
    }

    #[test]
    fn the_metadata_session_is_read_only_and_named_apart() {
        let mut params = params();
        params.database = String::new();
        params.password = None;
        params.application_name = Some("report".into());
        let config = driver_config(SessionKind::Metadata, &params, "app", PgSslMode::Disable);
        assert_eq!(config.get_dbname(), None, "the server's default database");
        assert_eq!(
            config.get_channel_binding(),
            tokio_postgres::config::ChannelBinding::Prefer
        );
        assert_eq!(config.get_password(), None);
        assert_eq!(config.get_application_name(), Some("report (metadata)"));
        assert_eq!(
            config.get_options(),
            Some("-c default_transaction_read_only=on")
        );

        params.server_options = Some("-c search_path=app".into());
        params.channel_binding = ChannelBinding::Disable;
        let config = driver_config(SessionKind::Metadata, &params, "app", PgSslMode::Disable);
        assert_eq!(
            config.get_channel_binding(),
            tokio_postgres::config::ChannelBinding::Disable
        );
        assert_eq!(
            config.get_options(),
            Some("-c search_path=app -c default_transaction_read_only=on")
        );
    }

    #[test]
    fn lost_categories_are_stable() {
        assert_eq!(lost_category(&LostReason::Closed), "closed");
        assert_eq!(
            lost_category(&LostReason::Network(String::new())),
            "network"
        );
        assert_eq!(
            lost_category(&LostReason::Protocol(String::new())),
            "protocol"
        );
        assert_eq!(
            lost_category(&LostReason::RuntimeStopped),
            "runtime-stopped"
        );
    }

    #[test]
    fn unknown_time_zone_settings_show_utc() {
        let setting = ZoneSetting::new("Mars/Olympus_Mons");
        assert_eq!(setting.name, "Mars/Olympus_Mons");
        assert_eq!(setting.zone, TimeZone::UTC);
        let setting = ZoneSetting::new("<+05:30>-05:30");
        let instant = sextant_core::value::TimestampTz::from_pg_micros(0);
        assert_eq!(instant.offset_in(&setting.zone), 19_800);
    }

    fn planned(mode: sextant_core::connection::SslMode) -> Vec<Attempt> {
        let settings = sextant_core::connection::TlsSettings {
            mode,
            ..Default::default()
        };
        tls::plan(&settings, "db.test", None).unwrap()
    }

    fn refused(code: &str) -> ConnectError {
        let error = Box::new(crate::ServerError {
            code: code.to_owned(),
            severity: "FATAL".to_owned(),
            message: "no pg_hba.conf entry".to_owned(),
            detail: None,
            hint: None,
            position: None,
            context: None,
        });
        if error.is_authorization() {
            ConnectError::Auth(error)
        } else {
            ConnectError::Server(error)
        }
    }

    fn handshake_failed() -> ConnectError {
        ConnectError::Tls(crate::TlsError::Handshake(
            "received fatal alert: HandshakeFailure".to_owned(),
        ))
    }

    #[test]
    fn prefer_goes_without_tls_after_a_failed_handshake_or_a_refusal_over_tls() {
        use sextant_core::connection::SslMode;
        let attempts = planned(SslMode::Prefer);
        let [first, plain] = attempts.as_slice() else {
            panic!("prefer plans two attempts");
        };
        assert_eq!(first.forces_tls(), None);
        assert_eq!(plain.forces_tls(), Some(false));

        // The server accepted TLS, but the handshake failed: libpq retries without TLS.
        assert!(worth_retrying(&handshake_failed(), false, plain));
        // The server refused the session over TLS (`hostssl ... reject`), so it may accept it
        // without.
        assert!(worth_retrying(&refused("28000"), true, plain));
        assert!(worth_retrying(&refused("53300"), true, plain));
        // The server has no TLS and refused the plain session already: the same again.
        assert!(!worth_retrying(&refused("28000"), false, plain));
        // Neither the network nor a timeout gets better without TLS.
        for used_tls in [false, true] {
            let network = ConnectError::Network(std::io::ErrorKind::ConnectionReset.into());
            assert!(!worth_retrying(&network, used_tls, plain));
            let timeout = ConnectError::Timeout(Duration::from_secs(10));
            assert!(!worth_retrying(&timeout, used_tls, plain));
            assert!(!worth_retrying(
                &ConnectError::PasswordRequired,
                used_tls,
                plain
            ));
        }
    }

    #[test]
    fn allow_tries_tls_only_after_a_refusal_without_it() {
        use sextant_core::connection::SslMode;
        let attempts = planned(SslMode::Allow);
        let [plain, tls] = attempts.as_slice() else {
            panic!("allow plans two attempts");
        };
        assert_eq!(plain.forces_tls(), Some(false));
        assert_eq!(tls.forces_tls(), Some(true));

        assert!(worth_retrying(&refused("28000"), false, tls));
        assert!(!worth_retrying(&refused("28000"), true, tls));
        // A failed handshake never leads to another TLS attempt.
        assert!(!worth_retrying(&handshake_failed(), false, tls));
        let network = ConnectError::Network(std::io::ErrorKind::ConnectionRefused.into());
        assert!(!worth_retrying(&network, false, tls));
    }

    #[test]
    fn unusable_tls_settings_fail_before_connecting() {
        let runtime = crate::Runtime::new().unwrap();
        let mut params = params();
        params.tls.mode = sextant_core::connection::SslMode::VerifyFull;
        params.default_cert_dir = None;
        let outer = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let err = outer.block_on(runtime.connect(params)).unwrap_err();
        assert!(
            matches!(err, ConnectError::Tls(crate::TlsError::NoRootCertificate)),
            "{err:?}"
        );
    }

    #[test]
    fn a_weak_sslmode_with_system_roots_fails_before_connecting() {
        let runtime = crate::Runtime::new().unwrap();
        let mut params = params();
        params.tls.mode = SslMode::Prefer;
        params.tls.root_cert = Some(tls::SYSTEM_ROOT_CERT.into());
        let outer = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let err = outer.block_on(runtime.connect(params)).unwrap_err();
        assert!(
            matches!(
                err,
                ConnectError::Tls(crate::TlsError::WeakSslMode(SslMode::Prefer))
            ),
            "{err:?}"
        );
        assert_eq!(err.problem(), crate::ConnectProblem::InvalidSettings);
    }

    #[test]
    fn required_channel_binding_only_tries_tls() {
        use sextant_core::connection::TlsSettings;
        let plan = |mode, host| {
            let settings = TlsSettings {
                mode,
                ..TlsSettings::default()
            };
            tls::plan(&settings, host, None).unwrap()
        };
        let modes = |attempts: &[Attempt]| -> Vec<PgSslMode> {
            attempts.iter().map(|attempt| attempt.mode).collect()
        };
        for (mode, expected) in [
            (SslMode::Allow, vec![PgSslMode::Prefer]),
            (SslMode::Prefer, vec![PgSslMode::Prefer]),
            (SslMode::Require, vec![PgSslMode::Require]),
        ] {
            let attempts =
                binding_attempts(plan(mode, "db.test"), mode, ChannelBinding::Require).unwrap();
            assert_eq!(modes(&attempts), expected, "{mode}");
        }
        // Without `require`, nothing changes.
        for binding in [ChannelBinding::Disable, ChannelBinding::Prefer] {
            let attempts =
                binding_attempts(plan(SslMode::Allow, "db.test"), SslMode::Allow, binding).unwrap();
            assert_eq!(modes(&attempts), [PgSslMode::Disable, PgSslMode::Require]);
        }
        // Nothing can be bound without TLS: `disable` and Unix sockets fail up front.
        for (mode, host) in [(SslMode::Disable, "db.test"), (SslMode::Require, "/run/pg")] {
            let result = binding_attempts(plan(mode, host), mode, ChannelBinding::Require);
            assert!(
                matches!(
                    result,
                    Err(ConnectError::ChannelBinding(
                        ChannelBindingProblem::NotEncrypted
                    ))
                ),
                "{mode} {host}"
            );
        }
    }
}
