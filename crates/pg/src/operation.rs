//! Running work on the PostgreSQL runtime, with one `cancel()` per operation.
//!
//! An [`Operation`] is the UI's end of a channel: the work runs as a task on the
//! [`Runtime`](crate::Runtime), and the result comes back through a one-shot channel that any
//! executor can await, so the UI never awaits Tokio I/O itself (ADR 0002).
//!
//! Cancelling a statement that is running on the server sends a real PostgreSQL cancel request.
//! A cancel request hits whatever the server process is running when it arrives, so a session
//! runs one operation at a time, and the next one waits until the cancel requests of the previous
//! one have been delivered. A cancel can therefore never stop a later statement by accident.
//!
//! A request that arrives before the server process has started the statement does nothing: the
//! server ignores a cancel request while it waits for a statement. An operation is marked running
//! before its statement reaches the server, so the request is sent again, at growing intervals,
//! until the operation ends.
//!
//! When the runtime stops, every operation that hasn't finished ends as "runtime stopped" (or
//! "canceled", if it was canceled first), even when the shutdown made its work fail with another
//! error first. See [`RuntimeHandle`].

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::runtime::Handle;
use tokio::sync::{Notify, oneshot};
use tokio::task::{AbortHandle, JoinHandle};
use tokio_postgres::CancelToken;

use crate::runtime::RuntimeHandle;
use crate::socket::{Address, Target};
use crate::tls::Connector;

/// Why an operation ended without a result of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Interruption {
    /// [`Operation::cancel`] was called.
    Canceled,
    /// The runtime stopped before the operation finished.
    RuntimeStopped,
}

/// Work running on the PostgreSQL runtime. Await it for the result, and call
/// [`Operation::cancel`] (or [`CancelHandle::cancel`]) to stop it.
///
/// Dropping an `Operation` does not stop the work: cancelling is always explicit.
#[must_use = "an operation runs whether or not it is awaited; keep it to get the result or cancel"]
pub struct Operation<T, E> {
    result: oneshot::Receiver<Result<T, E>>,
    handle: CancelHandle,
    interrupted: fn(Interruption) -> E,
}

impl<T, E> Operation<T, E> {
    /// Stops the operation. See [`CancelHandle::cancel`].
    pub fn cancel(&self) {
        self.handle.cancel();
    }

    /// A handle that cancels this operation, for code that doesn't hold the operation itself,
    /// such as a keybinding while another task awaits the result.
    pub fn cancel_handle(&self) -> CancelHandle {
        self.handle.clone()
    }
}

impl<T, E> Future for Operation<T, E> {
    type Output = Result<T, E>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match Pin::new(&mut self.result).poll(cx) {
            Poll::Ready(Ok(result)) => Poll::Ready(result),
            // The task ended without sending a result: a cancel aborted it, or the stopping
            // runtime dropped it.
            Poll::Ready(Err(_)) => {
                Poll::Ready(Err((self.interrupted)(self.handle.control.interruption())))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<T, E> std::fmt::Debug for Operation<T, E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Operation")
            .field("handle", &self.handle)
            .finish_non_exhaustive()
    }
}

/// Cancels one [`Operation`]. Cheap to clone; every clone cancels the same operation.
#[derive(Clone)]
pub struct CancelHandle {
    control: Arc<Control>,
}

impl CancelHandle {
    pub(crate) fn new(control: Arc<Control>) -> Self {
        Self { control }
    }

    /// Stops the operation, and returns at once without waiting for it to stop.
    ///
    /// - Still waiting for its turn on the session: it never runs, and ends as canceled.
    /// - Running a statement: a PostgreSQL cancel request is sent to the server, and sent again
    ///   at growing intervals (from 100 ms up to every 2 s) until the operation ends, so the
    ///   cancel also stops a statement that the server had not started yet when the first
    ///   request arrived. The statement ends as canceled, and the session stays usable: the next
    ///   operation on the session runs only once every request sent has been delivered, so no
    ///   request can stop it.
    /// - Running a statement that finishes before a request reaches it: its result is kept, as
    ///   the statement did its work. [`CancelHandle::is_cancel_requested`] still tells that the
    ///   cancel was asked for.
    /// - Opening a connection: the attempt is abandoned.
    /// - Already finished, or already cancelled: nothing happens.
    pub fn cancel(&self) {
        self.control.cancel();
    }

    /// Whether [`CancelHandle::cancel`] was called before the operation finished.
    pub fn is_cancel_requested(&self) -> bool {
        self.control.state().canceled
    }
}

impl std::fmt::Debug for CancelHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.control.state();
        f.debug_struct("CancelHandle")
            .field("phase", &state.phase)
            .field("canceled", &state.canceled)
            .finish()
    }
}

/// Where an operation is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Waiting for its turn on the session.
    Queued,
    /// Running on the server.
    Running,
    /// Done, with or without a result.
    Finished,
}

#[derive(Debug)]
struct State {
    phase: Phase,
    canceled: bool,
    /// The task that sends cancel requests until the operation finishes, if one was started.
    requests: Option<JoinHandle<()>>,
}

/// How an operation is stopped.
enum Stop {
    /// Abort the task: for work with nothing running on the server, like a connection attempt.
    Abort(OnceLock<AbortHandle>),
    /// Send a PostgreSQL cancel request for the session's server process. Boxed: it is far
    /// larger than an abort handle.
    Request(Box<CancelRequest>),
}

/// How long to wait before sending the cancel request again, the first time.
const FIRST_RESEND: Duration = Duration::from_millis(100);

/// The longest wait between two cancel requests for the same operation.
const LONGEST_RESEND: Duration = Duration::from_secs(2);

/// The waits between the cancel requests of one operation: doubling from [`FIRST_RESEND`] up to
/// [`LONGEST_RESEND`]. Quick at first, because a request that came too early is lost within a
/// network round trip; slower later, because every request is a new connection to the server.
fn resend_delays() -> impl Iterator<Item = Duration> {
    std::iter::successors(Some(FIRST_RESEND), |delay| {
        Some(delay.saturating_mul(2).min(LONGEST_RESEND))
    })
}

/// What sending a cancel request needs.
#[derive(Clone)]
pub(crate) struct CancelRequest {
    pub(crate) token: CancelToken,
    pub(crate) tls: Connector,
    /// The server, for the TLS handshake and the keepalive settings.
    pub(crate) target: Target,
    /// The address the session reached, where the request goes too.
    pub(crate) address: Address,
    pub(crate) runtime: Handle,
    /// How long delivering the request may take.
    pub(crate) timeout: Duration,
}

pub(crate) struct Control {
    state: Mutex<State>,
    /// Notified when the operation is canceled.
    wake: Notify,
    /// Notified when the operation finishes.
    finished: Notify,
    stop: Stop,
}

impl Control {
    fn new(stop: Stop) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                phase: Phase::Queued,
                canceled: false,
                requests: None,
            }),
            wake: Notify::new(),
            finished: Notify::new(),
            stop,
        })
    }

    /// Control for an operation that runs nothing, for tests.
    #[cfg(test)]
    pub(crate) fn for_test() -> Arc<Self> {
        Self::new(Stop::Abort(OnceLock::new()))
    }

    /// Control for an operation on a session, stopped by a cancel request.
    pub(crate) fn for_session(request: CancelRequest) -> Arc<Self> {
        Self::new(Stop::Request(Box::new(request)))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // The state is a few plain fields that are always consistent, so a panic elsewhere
        // while the lock was held leaves nothing to repair.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn cancel(self: &Arc<Self>) {
        let mut state = self.state();
        if state.canceled || state.phase == Phase::Finished {
            return;
        }
        state.canceled = true;
        self.wake.notify_waiters();
        match &self.stop {
            Stop::Abort(task) => {
                if let Some(task) = task.get() {
                    task.abort();
                }
            }
            Stop::Request(request) => match state.phase {
                Phase::Queued | Phase::Finished => {}
                Phase::Running => {
                    state.requests = Some(request.runtime.spawn(self.clone().send_requests()));
                }
            },
        }
    }

    /// Whether the operation was canceled.
    pub(crate) fn is_canceled(&self) -> bool {
        self.state().canceled
    }

    /// Why the operation ended, when it ended without a result of its own.
    fn interruption(&self) -> Interruption {
        if self.is_canceled() {
            Interruption::Canceled
        } else {
            Interruption::RuntimeStopped
        }
    }

    /// Resolves once the operation is canceled, whether it is queued or running.
    pub(crate) async fn canceled(&self) {
        loop {
            let notified = self.wake.notified();
            let mut notified = std::pin::pin!(notified);
            // Registered before the check, so a cancel in between still wakes it.
            notified.as_mut().enable();
            if self.is_canceled() {
                return;
            }
            notified.await;
        }
    }

    /// Marks the operation as running. False if it was canceled first, and must not run.
    pub(crate) fn start(&self) -> bool {
        let mut state = self.state();
        if state.canceled {
            state.phase = Phase::Finished;
            return false;
        }
        state.phase = Phase::Running;
        true
    }

    /// Marks the operation as finished, and returns the task sending its cancel requests, if
    /// any. The task stops sending, and ends once the request on its way, if any, has been
    /// delivered. The session waits for it before it runs anything else.
    pub(crate) fn finish(&self) -> Option<JoinHandle<()>> {
        let mut state = self.state();
        state.phase = Phase::Finished;
        self.finished.notify_waiters();
        state.requests.take()
    }

    /// Sends cancel requests until the operation finishes: the first at once, the next ones
    /// after [`resend_delays`]. One at a time, so the last one sent is always delivered (or
    /// given up on) before the task ends.
    async fn send_requests(self: Arc<Self>) {
        let Stop::Request(request) = &self.stop else {
            return;
        };
        let mut delays = resend_delays();
        loop {
            tracing::debug!("sending a cancel request");
            send_cancel_request(CancelRequest::clone(request)).await;
            let delay = delays.next().unwrap_or(LONGEST_RESEND);
            let finished = self.finished.notified();
            let mut finished = std::pin::pin!(finished);
            // Registered before the check, so finishing in between still ends the wait.
            finished.as_mut().enable();
            if self.state().phase == Phase::Finished {
                return;
            }
            tokio::select! {
                () = finished => return,
                () = tokio::time::sleep(delay) => {}
            }
        }
    }
}

async fn send_cancel_request(request: CancelRequest) {
    let CancelRequest {
        token,
        tls,
        target,
        address,
        timeout,
        ..
    } = request;
    let delivery = async {
        let socket = target
            .connect_to(&address)
            .await
            .map_err(|err| crate::ConnectError::Network(err).category())?
            .awaiting_close();
        token
            .cancel_query_raw(socket, tls.handshake(&target.host))
            .await
            .map_err(|err| crate::ConnectError::from_driver(err).category())
    };
    match tokio::time::timeout(timeout, delivery).await {
        Ok(Ok(())) => tracing::debug!("cancel request delivered"),
        Ok(Err(category)) => {
            tracing::warn!(error = category, "could not send a cancel request");
        }
        Err(_) => tracing::warn!("the cancel request timed out"),
    }
}

/// What the operation reports for its work's result. Work that failed once the runtime started
/// to stop failed because of the shutdown, whatever its error says: tearing down the runtime can
/// close the work's connection before it drops the work's own task.
fn settle<T, E>(
    result: Result<T, E>,
    runtime: &RuntimeHandle,
    control: &Control,
    interrupted: fn(Interruption) -> E,
) -> Result<T, E> {
    match result {
        Err(_) if runtime.is_stopped() => Err(interrupted(control.interruption())),
        result => result,
    }
}

/// Runs `work` on `runtime` and sends what [`settle`] makes of its result.
fn spawn_settled<T, E, F>(
    runtime: &RuntimeHandle,
    control: Arc<Control>,
    work: F,
    interrupted: fn(Interruption) -> E,
) -> (JoinHandle<()>, oneshot::Receiver<Result<T, E>>)
where
    F: Future<Output = Result<T, E>> + Send + 'static,
    T: Send + 'static,
    E: Send + 'static,
{
    let (sender, result) = oneshot::channel();
    let task_runtime = runtime.clone();
    let task = runtime.tokio().spawn(async move {
        let result = settle(work.await, &task_runtime, &control, interrupted);
        // The receiver may be gone: the caller dropped the operation.
        let _ = sender.send(result);
    });
    (task, result)
}

/// Runs `work` on `runtime` as an operation that cancelling aborts.
pub(crate) fn spawn_abortable<T, E, F>(
    runtime: &RuntimeHandle,
    work: F,
    interrupted: fn(Interruption) -> E,
) -> Operation<T, E>
where
    F: Future<Output = Result<T, E>> + Send + 'static,
    T: Send + 'static,
    E: Send + 'static,
{
    let control = Control::new(Stop::Abort(OnceLock::new()));
    let (task, result) = spawn_settled(runtime, control.clone(), work, interrupted);
    if let Stop::Abort(slot) = &control.stop {
        let _ = slot.set(task.abort_handle());
    }
    Operation {
        result,
        handle: CancelHandle { control },
        interrupted,
    }
}

/// Runs `work` on `runtime` under `control`, which the work uses to wait for its turn and to
/// honour cancel requests.
pub(crate) fn spawn_controlled<T, E, F>(
    runtime: &RuntimeHandle,
    control: Arc<Control>,
    work: F,
    interrupted: fn(Interruption) -> E,
) -> Operation<T, E>
where
    F: Future<Output = Result<T, E>> + Send + 'static,
    T: Send + 'static,
    E: Send + 'static,
{
    let (_task, result) = spawn_settled(runtime, control.clone(), work, interrupted);
    Operation {
        result,
        handle: CancelHandle { control },
        interrupted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    enum TestError {
        Canceled,
        Stopped,
        /// What work sees when the shutdown closes its connection first.
        Lost,
    }

    fn interrupted(why: Interruption) -> TestError {
        match why {
            Interruption::Canceled => TestError::Canceled,
            Interruption::RuntimeStopped => TestError::Stopped,
        }
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn handle(rt: &tokio::runtime::Runtime) -> RuntimeHandle {
        RuntimeHandle::new(rt.handle().clone())
    }

    #[test]
    fn cancel_requests_are_resent_quickly_at_first_then_less_often() {
        let delays: Vec<_> = resend_delays().take(8).map(|d| d.as_millis()).collect();
        assert_eq!(delays, [100, 200, 400, 800, 1600, 2000, 2000, 2000]);
    }

    #[test]
    fn an_operation_returns_its_result() {
        let rt = runtime();
        let op = spawn_abortable(&handle(&rt), async { Ok::<_, TestError>(42) }, interrupted);
        assert_eq!(rt.block_on(op), Ok(42));
    }

    #[test]
    fn cancelling_aborts_work_that_never_finishes() {
        let rt = runtime();
        let op = spawn_abortable(
            &handle(&rt),
            std::future::pending::<Result<(), TestError>>(),
            interrupted,
        );
        let handle = op.cancel_handle();
        assert!(!handle.is_cancel_requested());
        handle.cancel();
        assert!(handle.is_cancel_requested());
        assert_eq!(rt.block_on(op), Err(TestError::Canceled));
    }

    #[test]
    fn cancelling_a_finished_operation_keeps_its_result() {
        let rt = runtime();
        let op = spawn_abortable(&handle(&rt), async { Ok::<_, TestError>(7) }, interrupted);
        let handle = op.cancel_handle();
        let result = rt.block_on(op);
        // The task has finished, but nothing marked the abortable operation finished: a late
        // cancel only aborts a task that is already done.
        handle.cancel();
        assert_eq!(result, Ok(7));
    }

    #[test]
    fn a_stopped_runtime_is_reported() {
        let rt = runtime();
        let op = spawn_abortable(
            &handle(&rt),
            std::future::pending::<Result<(), TestError>>(),
            interrupted,
        );
        rt.shutdown_background();
        let other = runtime();
        assert_eq!(other.block_on(op), Err(TestError::Stopped));
    }

    #[test]
    fn debug_shows_the_phase() {
        let rt = runtime();
        let op = spawn_abortable(
            &handle(&rt),
            std::future::pending::<Result<(), TestError>>(),
            interrupted,
        );
        let text = format!("{op:?}");
        assert!(text.contains("Queued"), "{text}");
        op.cancel();
        assert!(format!("{op:?}").contains("canceled: true"));
    }

    #[test]
    fn work_that_fails_while_the_runtime_stops_reports_the_stop() {
        // The order behind issue #52: the runtime starts to stop, the shutdown closes the
        // connection, and the work fails with "connection lost" before its task is dropped.
        let rt = runtime();
        let runtime = handle(&rt);
        let stopping = runtime.clone();
        let op = spawn_abortable(
            &runtime,
            async move {
                stopping.stop();
                Err::<(), _>(TestError::Lost)
            },
            interrupted,
        );
        assert_eq!(rt.block_on(op), Err(TestError::Stopped));
    }

    #[test]
    fn a_result_from_work_that_finishes_while_the_runtime_stops_is_kept() {
        let rt = runtime();
        let runtime = handle(&rt);
        let stopping = runtime.clone();
        let op = spawn_abortable(
            &runtime,
            async move {
                stopping.stop();
                Ok::<_, TestError>(3)
            },
            interrupted,
        );
        assert_eq!(rt.block_on(op), Ok(3));
    }

    #[test]
    fn an_error_from_before_the_runtime_stops_is_kept() {
        let rt = runtime();
        let runtime = handle(&rt);
        let op = spawn_abortable(
            &runtime,
            async { Err::<(), _>(TestError::Lost) },
            interrupted,
        );
        let result = rt.block_on(op);
        runtime.stop();
        assert_eq!(result, Err(TestError::Lost));
    }

    #[test]
    fn a_canceled_operation_stays_canceled_when_the_runtime_stops() {
        let rt = runtime();
        let runtime = handle(&rt);
        let stopping = runtime.clone();
        let control = Control::new(Stop::Abort(OnceLock::new()));
        let canceling = control.clone();
        let op = spawn_controlled(
            &runtime,
            control,
            async move {
                canceling.cancel();
                stopping.stop();
                Err::<(), _>(TestError::Lost)
            },
            interrupted,
        );
        assert_eq!(rt.block_on(op), Err(TestError::Canceled));
    }
}
