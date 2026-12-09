//! The connection layer against a real server: sessions, typed errors, cancellation and lost
//! connections. Runs against every supported major version.
//!
//! The shared test server has no TLS, so these tests also cover what `sslmode` does when the
//! server doesn't offer it. `pg_tls.rs` covers a server with TLS.

use std::time::{Duration, Instant};

use sextant_core::connection::SslMode;
use sextant_core::secret::Secret;
use sextant_pg::test_support::{HoldingRelay, TestDatabase};
use sextant_pg::{
    ChannelBinding, ChannelBindingProblem, ConnectError, ConnectParams, ConnectProblem, Encryption,
    Health, LostReason, QueryError, Runtime, Session, SessionKind, TlsError,
};

/// How long a cancelled statement may take to end. Generous for slow CI machines; the point is
/// that it is far below the statement's 60 seconds.
const PROMPTLY: Duration = Duration::from_secs(10);

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

/// The single value of a one-row, one-column result.
async fn value(session: &Session, sql: &str) -> TestResult<String> {
    let rows = session.query_text(sql).await?;
    let value = rows.first().and_then(|row| row.first()).cloned().flatten();
    Ok(value.ok_or("no value")?)
}

/// Waits until the server process `pid` is inside `pg_sleep`, so a cancel hits the statement
/// while it runs. Polls the server's activity view; gives up after a minute.
async fn wait_until_active(admin: &tokio_postgres::Client, pid: &str) -> TestResult<()> {
    let pid: i32 = pid.parse()?;
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        let active: bool = admin
            .query_one(
                "SELECT count(*) > 0 FROM pg_stat_activity \
                 WHERE pid = $1 AND state = 'active' AND wait_event = 'PgSleep'",
                &[&pid],
            )
            .await?
            .get(0);
        if active {
            return Ok(());
        }
        tokio::task::yield_now().await;
    }
    Err(format!("server process {pid} never started its statement").into())
}

#[tokio::test]
async fn opens_a_user_session_and_a_separate_metadata_session() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();

    assert_eq!(connection.user().kind(), SessionKind::User);
    assert_eq!(connection.metadata().kind(), SessionKind::Metadata);
    assert_eq!(connection.health(), Health::Open);
    assert_eq!(
        value(connection.user(), "SELECT current_database()")
            .await
            .unwrap(),
        db.name()
    );

    let user_pid = value(connection.user(), "SELECT pg_backend_pid()")
        .await
        .unwrap();
    let metadata_pid = value(connection.metadata(), "SELECT pg_backend_pid()")
        .await
        .unwrap();
    assert_ne!(
        user_pid, metadata_pid,
        "the sessions share a server process"
    );

    assert_eq!(
        value(connection.user(), "SHOW application_name")
            .await
            .unwrap(),
        sextant_core::APP_NAME
    );
    assert_eq!(
        value(connection.metadata(), "SHOW application_name")
            .await
            .unwrap(),
        format!("{} (metadata)", sextant_core::APP_NAME)
    );
}

#[tokio::test]
async fn the_server_version_comes_from_the_startup_parameters() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();

    let reported = value(connection.user(), "SHOW server_version")
        .await
        .unwrap();
    assert_eq!(connection.server_version(), reported);
    assert_eq!(connection.metadata().server_version(), reported);
    assert!(reported.starts_with(char::is_numeric), "{reported}");
}

#[tokio::test]
async fn the_metadata_session_is_read_only_and_apart_from_user_transactions() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();
    let user = connection.user();
    let metadata = connection.metadata();

    assert_eq!(
        value(metadata, "SHOW default_transaction_read_only")
            .await
            .unwrap(),
        "on"
    );
    let err = metadata
        .query_text("CREATE TABLE written_by_metadata (id int)")
        .await
        .unwrap_err();
    assert!(
        matches!(&err, QueryError::Server(e) if e.code == "25006"),
        "{err:?}"
    );

    // An open transaction in the user's session is invisible to the metadata session.
    user.query_text("BEGIN; CREATE TABLE uncommitted (id int)")
        .await
        .unwrap();
    let seen = value(
        metadata,
        "SELECT count(*) FROM pg_tables WHERE tablename = 'uncommitted'",
    )
    .await
    .unwrap();
    assert_eq!(seen, "0");
    assert_eq!(
        value(user, "SHOW default_transaction_read_only")
            .await
            .unwrap(),
        "off"
    );
    user.query_text("ROLLBACK").await.unwrap();
}

#[tokio::test]
async fn server_options_and_application_name_reach_both_sessions() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let mut params = db.connect_params();
    params.application_name = Some("report job".into());
    params.server_options = Some("-c search_path=reporting".into());
    let connection = runtime.connect(params).await.unwrap();

    for session in [connection.user(), connection.metadata()] {
        assert_eq!(
            value(session, "SHOW search_path").await.unwrap(),
            "reporting"
        );
    }
    assert_eq!(
        value(connection.user(), "SHOW application_name")
            .await
            .unwrap(),
        "report job"
    );
    assert_eq!(
        value(connection.metadata(), "SHOW application_name")
            .await
            .unwrap(),
        "report job (metadata)"
    );
}

#[tokio::test]
async fn query_text_returns_every_row_with_nulls() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();

    let rows = connection
        .user()
        .query_text("SELECT 1, NULL; SELECT 'two', 'zwei' UNION ALL SELECT 'three', 'drei'")
        .await
        .unwrap();
    assert_eq!(
        rows,
        vec![
            vec![Some("1".to_owned()), None],
            vec![Some("two".to_owned()), Some("zwei".to_owned())],
            vec![Some("three".to_owned()), Some("drei".to_owned())],
        ]
    );
}

#[tokio::test]
async fn cancelling_a_running_statement_returns_promptly_and_keeps_the_session() {
    let db = TestDatabase::create().await.unwrap();
    let admin = db.connect().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();
    let user = connection.user();
    let pid = value(user, "SELECT pg_backend_pid()").await.unwrap();

    let sleeping = user.query_text("SELECT pg_sleep(60)");
    wait_until_active(&admin, &pid).await.unwrap();
    let started = Instant::now();
    sleeping.cancel();
    let result = sleeping.await;

    assert_eq!(result, Err(QueryError::Canceled));
    assert!(
        started.elapsed() < PROMPTLY,
        "cancel took {:?}",
        started.elapsed()
    );
    assert_eq!(value(user, "SELECT 40 + 2").await.unwrap(), "42");
    assert_eq!(
        value(user, "SELECT pg_backend_pid()").await.unwrap(),
        pid,
        "reconnected"
    );
    assert_eq!(connection.health(), Health::Open);
}

#[tokio::test]
async fn a_cancel_that_reaches_the_server_before_the_statement_still_stops_it() {
    let db = TestDatabase::create().await.unwrap();
    let relay = HoldingRelay::start(&db).await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(relay.connect_params(&db)).await.unwrap();
    let user = connection.user();

    // The statement waits in the relay, so the first cancel request reaches a server process
    // that is still waiting for it, and the server ignores the request.
    relay.hold();
    let sleeping = user.query_text("SELECT pg_sleep(60)");
    relay.holds_something().await;
    sleeping.cancel();
    relay.cancel_requests_delivered(1).await;
    let released = Instant::now();
    relay.release();

    let result = tokio::time::timeout(PROMPTLY, sleeping).await;
    assert_eq!(
        result,
        Ok(Err(QueryError::Canceled)),
        "after {:?}",
        released.elapsed()
    );
    // The requests stopped with the operation: none hits the next statement, which runs longer
    // than the longest wait between two requests.
    assert_eq!(
        value(user, "SELECT pg_sleep(2.5)::text || 'next'")
            .await
            .unwrap(),
        "next"
    );
    assert_eq!(connection.health(), Health::Open);
}

#[tokio::test]
async fn a_cancel_handle_cancels_from_elsewhere() {
    let db = TestDatabase::create().await.unwrap();
    let admin = db.connect().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();
    let user = connection.user();
    let pid = value(user, "SELECT pg_backend_pid()").await.unwrap();

    let sleeping = user.query_text("SELECT pg_sleep(60)");
    let handle = sleeping.cancel_handle();
    let waiter = tokio::spawn(sleeping);
    wait_until_active(&admin, &pid).await.unwrap();
    handle.cancel();
    handle.cancel(); // a second cancel changes nothing

    assert_eq!(waiter.await.unwrap(), Err(QueryError::Canceled));
    assert!(handle.is_cancel_requested());
    assert_eq!(
        value(user, "SELECT 'still here'").await.unwrap(),
        "still here"
    );
}

#[tokio::test]
async fn operations_run_in_turn_and_a_queued_one_can_be_cancelled() {
    let db = TestDatabase::create().await.unwrap();
    let admin = db.connect().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();
    let user = connection.user();
    let pid = value(user, "SELECT pg_backend_pid()").await.unwrap();

    let running = user.query_text("SELECT pg_sleep(60)");
    wait_until_active(&admin, &pid).await.unwrap();
    let queued = user.query_text("CREATE TABLE never_created (id int)");
    let after = user.query_text("SELECT 'after'");

    // The queued operation ends at once, without waiting for the one running.
    queued.cancel();
    assert_eq!(queued.await, Err(QueryError::Canceled));
    running.cancel();
    assert_eq!(running.await, Err(QueryError::Canceled));
    // The cancel request was for the sleep only: the next operation runs normally.
    assert_eq!(after.await.unwrap(), vec![vec![Some("after".to_owned())]]);
    assert_eq!(
        value(
            user,
            "SELECT count(*) FROM pg_tables WHERE tablename = 'never_created'"
        )
        .await
        .unwrap(),
        "0"
    );
}

#[tokio::test]
async fn cancelling_a_finished_operation_keeps_its_result() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();
    let user = connection.user();

    let quick = user.query_text("SELECT 1");
    let handle = quick.cancel_handle();
    assert_eq!(quick.await.unwrap(), vec![vec![Some("1".to_owned())]]);
    handle.cancel();
    assert!(!handle.is_cancel_requested());
    assert_eq!(value(user, "SELECT 2").await.unwrap(), "2");
}

#[tokio::test]
async fn a_statement_timeout_is_a_server_error_not_a_cancel() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();

    let err = connection
        .user()
        .query_text("SET statement_timeout = '10ms'; SELECT pg_sleep(5)")
        .await
        .unwrap_err();
    assert!(
        matches!(&err, QueryError::Server(e) if e.code == "57014"),
        "{err:?}"
    );
}

#[tokio::test]
async fn server_errors_keep_their_details() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();

    let err = connection
        .user()
        .query_text("SELECT * FROM missing_table")
        .await
        .unwrap_err();
    let QueryError::Server(err) = err else {
        panic!("{err:?}");
    };
    assert_eq!(err.code, "42P01");
    assert_eq!(err.severity, "ERROR");
    assert!(err.message.contains("missing_table"), "{err:?}");
    assert!(!err.is_authorization());
    assert_eq!(
        value(connection.user(), "SELECT 'usable'").await.unwrap(),
        "usable"
    );
}

#[tokio::test]
async fn a_terminated_session_is_reported_as_lost() {
    let db = TestDatabase::create().await.unwrap();
    let admin = db.connect().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();
    let pid: i32 = value(connection.user(), "SELECT pg_backend_pid()")
        .await
        .unwrap()
        .parse()
        .unwrap();

    let lost = connection.lost();
    admin
        .execute("SELECT pg_terminate_backend($1)", &[&pid])
        .await
        .unwrap();
    let (session, reason) = lost.await;

    assert_eq!(session, SessionKind::User);
    assert!(
        matches!(&reason, LostReason::Terminated(e) if e.code == "57P01"),
        "{reason:?}"
    );
    assert_eq!(connection.health(), Health::Lost(reason.clone()));
    assert_eq!(connection.user().health(), Health::Lost(reason));
    assert_eq!(connection.metadata().health(), Health::Open);
    assert_eq!(
        connection.user().query_text("SELECT 1").await,
        Err(QueryError::ConnectionLost)
    );
    // The metadata session is untouched.
    assert_eq!(value(connection.metadata(), "SELECT 1").await.unwrap(), "1");
}

#[tokio::test]
async fn a_statement_on_a_session_that_dies_reports_it() {
    let db = TestDatabase::create().await.unwrap();
    let admin = db.connect().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();
    let pid = value(connection.user(), "SELECT pg_backend_pid()")
        .await
        .unwrap();

    let sleeping = connection.user().query_text("SELECT pg_sleep(60)");
    wait_until_active(&admin, &pid).await.unwrap();
    let pid: i32 = pid.parse().unwrap();
    admin
        .execute("SELECT pg_terminate_backend($1)", &[&pid])
        .await
        .unwrap();

    let err = sleeping.await.unwrap_err();
    assert!(
        matches!(&err, QueryError::Server(e) if e.code == "57P01")
            || err == QueryError::ConnectionLost,
        "{err:?}"
    );
    let reason = connection.user().lost().await;
    assert!(
        matches!(
            reason,
            LostReason::Terminated(_) | LostReason::Closed | LostReason::Network(_)
        ),
        "{reason:?}"
    );
}

#[tokio::test]
async fn reconnecting_opens_fresh_sessions() {
    let db = TestDatabase::create().await.unwrap();
    let admin = db.connect().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();
    let pid: i32 = value(connection.user(), "SELECT pg_backend_pid()")
        .await
        .unwrap()
        .parse()
        .unwrap();
    admin
        .execute("SELECT pg_terminate_backend($1)", &[&pid])
        .await
        .unwrap();
    connection.user().lost().await;

    let fresh = connection.reconnect().await.unwrap();
    assert_eq!(fresh.health(), Health::Open);
    assert_eq!(fresh.params(), connection.params());
    let new_pid: i32 = value(fresh.user(), "SELECT pg_backend_pid()")
        .await
        .unwrap()
        .parse()
        .unwrap();
    assert_ne!(new_pid, pid);
}

#[tokio::test]
async fn sslmodes_that_allow_plain_text_connect_without_tls() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();
    for mode in [SslMode::Disable, SslMode::Allow, SslMode::Prefer] {
        let mut params = db.connect_params();
        params.tls.mode = mode;
        let connection = runtime.connect(params).await.unwrap();
        assert_eq!(connection.encryption(), Encryption::None, "{mode}");
        assert_eq!(connection.user().encryption(), Encryption::None, "{mode}");
    }
}

#[tokio::test]
async fn sslmodes_that_require_tls_refuse_a_server_without_it() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let mut params = db.connect_params();
    params.tls.mode = SslMode::Require;
    let err = runtime.connect(params).await.unwrap_err();
    assert!(
        matches!(err, ConnectError::Tls(TlsError::NotSupportedByServer)),
        "{err:?}"
    );
    assert_eq!(err.category(), "tls");
    assert_eq!(err.problem(), ConnectProblem::TlsNotSupported);
}

#[tokio::test]
async fn required_channel_binding_fails_without_tls() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();
    // `allow` and `prefer` try TLS, which this server refuses, and fall back to a plain session
    // that can't be bound; `disable` fails before connecting.
    for mode in [SslMode::Disable, SslMode::Allow, SslMode::Prefer] {
        let mut params = db.connect_params();
        params.tls.mode = mode;
        params.channel_binding = ChannelBinding::Require;
        let err = runtime.connect(params).await.unwrap_err();
        assert!(
            matches!(
                err,
                ConnectError::ChannelBinding(ChannelBindingProblem::NotEncrypted)
            ),
            "{mode}: {err:?}"
        );
        assert_eq!(err.category(), "channel-binding");
    }
    // Without TLS, `prefer` logs in without channel binding.
    let mut params = db.connect_params();
    params.channel_binding = ChannelBinding::Prefer;
    let connection = runtime.connect(params).await.unwrap();
    assert_eq!(connection.encryption(), Encryption::None);
}

#[tokio::test]
async fn a_wrong_password_is_an_authentication_error() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let mut params = db.connect_params();
    params.password = Some(Secret::new("not-the-password"));
    let err = runtime.connect(params).await.unwrap_err();
    assert!(
        matches!(&err, ConnectError::Auth(e) if e.code == "28P01" && e.is_authorization()),
        "{err:?}"
    );
    assert_eq!(err.category(), "auth");
    assert_eq!(err.problem(), ConnectProblem::WrongPassword);
    assert_eq!(err.server_error().map(|e| e.code.as_str()), Some("28P01"));
}

#[tokio::test]
async fn a_missing_password_is_asked_for() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let mut params = db.connect_params();
    params.password = None;
    let err = runtime.connect(params).await.unwrap_err();
    assert!(matches!(err, ConnectError::PasswordRequired), "{err:?}");
    assert_eq!(err.problem(), ConnectProblem::PasswordRequired);
}

#[tokio::test]
async fn an_unknown_database_is_a_server_error() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let mut params = db.connect_params();
    params.database = "no_such_database".into();
    let err = runtime.connect(params).await.unwrap_err();
    assert!(
        matches!(&err, ConnectError::Server(e) if e.code == "3D000"),
        "{err:?}"
    );
    assert_eq!(err.problem(), ConnectProblem::UnknownDatabase);
}

#[tokio::test]
async fn an_unreachable_server_is_a_network_error() {
    let runtime = Runtime::new().unwrap();
    // Port 1 is reserved and nothing listens on it, so the connection is refused at once.
    let params = ConnectParams::new("127.0.0.1", 1, "postgres", "postgres");
    let err = runtime.connect(params).await.unwrap_err();
    assert!(matches!(err, ConnectError::Network(_)), "{err:?}");
    assert_eq!(err.category(), "network");
    assert_eq!(err.problem(), ConnectProblem::ConnectionRefused);
}

#[tokio::test]
async fn a_server_that_never_answers_times_out() {
    // A listener that accepts connections and never says a word.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let silent = tokio::spawn(async move {
        let mut accepted = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            accepted.push(socket);
        }
    });
    let runtime = Runtime::new().unwrap();
    let mut params = ConnectParams::new("127.0.0.1", port, "postgres", "postgres");
    params.tls.mode = SslMode::Disable;
    params.connect_timeout = Some(Duration::from_millis(300));

    let err = runtime.connect(params).await.unwrap_err();
    assert!(
        matches!(err, ConnectError::Timeout(t) if t == Duration::from_millis(300)),
        "{err:?}"
    );
    assert_eq!(err.category(), "timeout");
    assert_eq!(err.problem(), ConnectProblem::Timeout);
    silent.abort();
}

#[tokio::test]
async fn a_connection_attempt_can_be_cancelled() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let silent = tokio::spawn(async move {
        let mut accepted = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            accepted.push(socket);
        }
    });
    let runtime = Runtime::new().unwrap();
    let mut params = ConnectParams::new("127.0.0.1", port, "postgres", "postgres");
    params.connect_timeout = None;

    let attempt = runtime.connect(params);
    attempt.cancel();
    let err = attempt.await.unwrap_err();
    assert!(matches!(err, ConnectError::Canceled), "{err:?}");
    assert_eq!(err.problem(), ConnectProblem::Canceled);
    silent.abort();
}

#[tokio::test]
async fn operations_report_a_stopped_runtime() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();
    let sleeping = connection.user().query_text("SELECT pg_sleep(60)");
    drop(runtime);

    assert_eq!(sleeping.await, Err(QueryError::RuntimeStopped));
    assert!(matches!(
        connection.user().health(),
        Health::Lost(LostReason::RuntimeStopped)
    ));
    assert_eq!(connection.user().lost().await, LostReason::RuntimeStopped);
}
