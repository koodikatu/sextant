//! Transactions against a real server: the state the server reports after every statement,
//! manual commit, commit and rollback, uncommitted changes, read-only connections and
//! `target_session_attrs`. Runs against every supported major version.

use sextant_core::transaction::TransactionState::{self, Failed, Idle, InTransaction};
use sextant_pg::connect::TargetSession;
use sextant_pg::sql::Script;
use sextant_pg::test_support::TestDatabase;
use sextant_pg::{
    ConnectError, Connection, Event, ExecuteOptions, Outcome, QueryError, Runtime, Session,
};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

async fn connect(db: &TestDatabase) -> TestResult<(Runtime, Connection)> {
    let runtime = Runtime::new()?;
    let connection = runtime.connect(db.connect_params()).await?;
    Ok((runtime, connection))
}

/// Runs `sql` to the end and returns how it ended.
async fn run_with(session: &Session, sql: &str, options: ExecuteOptions) -> Outcome {
    let mut execution = session.execute_with(Script::new(sql), options);
    loop {
        match execution.next().await {
            Some(Event::Ended(outcome)) => return outcome,
            Some(_) => {}
            None => return Outcome::Interrupted(QueryError::RuntimeStopped),
        }
    }
}

async fn run(session: &Session, sql: &str) -> Outcome {
    run_with(session, sql, ExecuteOptions::default()).await
}

const MANUAL: ExecuteOptions = ExecuteOptions { auto_commit: false };

/// The state after running `sql`.
async fn state_after(session: &Session, sql: &str) -> TransactionState {
    run(session, sql).await;
    session.transaction()
}

/// How many rows of `table` another session sees: only committed ones.
async fn committed_rows(db: &TestDatabase, table: &str) -> TestResult<i64> {
    let client = db.connect().await?;
    let rows = client
        .query(
            "SELECT count(*) FROM pg_class WHERE relname = $1 AND relkind = 'r'",
            &[&table],
        )
        .await?;
    let exists: i64 = rows.first().map_or(0, |row| row.get(0));
    if exists == 0 {
        return Ok(-1);
    }
    let row = client
        .query_one(&format!("SELECT count(*) FROM {table}"), &[])
        .await?;
    Ok(row.get(0))
}

#[tokio::test]
async fn the_state_follows_the_server_through_every_transition() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();
    let user = connection.user();
    assert_eq!(user.transaction(), Idle);

    assert_eq!(state_after(user, "SELECT 1").await, Idle);
    // An error outside a block leaves nothing open.
    assert_eq!(state_after(user, "SELECT nope").await, Idle);
    assert_eq!(state_after(user, "BEGIN").await, InTransaction);
    assert_eq!(
        state_after(user, "CREATE TABLE t (id int PRIMARY KEY)").await,
        InTransaction
    );
    assert_eq!(state_after(user, "SAVEPOINT s").await, InTransaction);
    // An error in a block fails it...
    assert_eq!(
        state_after(user, "INSERT INTO t VALUES (1), (1)").await,
        Failed
    );
    // ...and every statement after it fails too, without changing that.
    assert_eq!(state_after(user, "SELECT 1").await, Failed);
    // A savepoint brings the block back.
    assert_eq!(
        state_after(user, "ROLLBACK TO SAVEPOINT s").await,
        InTransaction
    );
    assert_eq!(state_after(user, "COMMIT").await, Idle);
    // `COMMIT` in a failed block rolls back and ends it.
    assert_eq!(
        state_after(user, "BEGIN; INSERT INTO t VALUES (2); SELECT 1/0").await,
        Failed
    );
    assert_eq!(state_after(user, "COMMIT").await, Idle);
    assert_eq!(committed_rows(&db, "t").await.unwrap(), 0);
    // A deferred constraint that fails at `COMMIT` ends the block too.
    run(
        user,
        "CREATE TABLE d (id int, CONSTRAINT u UNIQUE (id) DEFERRABLE INITIALLY DEFERRED)",
    )
    .await;
    assert_eq!(
        state_after(user, "BEGIN; INSERT INTO d VALUES (1), (1)").await,
        InTransaction
    );
    assert!(matches!(run(user, "COMMIT").await, Outcome::Failed { .. }));
    assert_eq!(user.transaction(), Idle);
    // Transaction control inside a function's body is not visible from the SQL, but the
    // server's state is.
    run(
        user,
        "CREATE PROCEDURE opens() LANGUAGE plpgsql AS $$BEGIN COMMIT; END$$",
    )
    .await;
    assert_eq!(state_after(user, "CALL opens()").await, Idle);
    // The simple query protocol is tracked the same way.
    user.query_text("BEGIN").await.unwrap();
    assert_eq!(user.transaction(), InTransaction);
    user.query_text("ROLLBACK").await.unwrap();
    assert_eq!(user.transaction(), Idle);
    // The metadata session's state is its own.
    assert_eq!(state_after(user, "BEGIN").await, InTransaction);
    assert_eq!(connection.metadata().transaction(), Idle);
}

#[tokio::test]
async fn watching_reports_every_statement_until_the_session_is_lost() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();
    let user = connection.user();
    let mut watch = user.watch_transaction();
    assert!(format!("{watch:?}").contains("Idle"));

    run(user, "SELECT 1").await;
    assert_eq!(watch.next().await, Some(Idle));
    run(user, "BEGIN").await;
    assert_eq!(watch.next().await, Some(InTransaction));
    run(user, "SELECT nope").await;
    assert_eq!(watch.next().await, Some(Failed));

    let admin = db.connect().await.unwrap();
    admin
        .execute(
            "SELECT pg_terminate_backend($1)",
            &[&i32::try_from(user.process_id()).unwrap()],
        )
        .await
        .unwrap();
    assert_eq!(watch.next().await, None);
}

#[tokio::test]
async fn the_process_id_comes_from_the_session_start() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();
    for session in [connection.user(), connection.metadata()] {
        let rows = session.query_text("SELECT pg_backend_pid()").await.unwrap();
        let reported = rows[0][0].clone().unwrap();
        assert_eq!(session.process_id().to_string(), reported);
    }
    assert_ne!(
        connection.user().process_id(),
        connection.metadata().process_id()
    );
}

#[tokio::test]
async fn commit_and_rollback_end_the_open_block() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();
    let user = connection.user();
    run(user, "CREATE TABLE t (id int)").await;

    run(user, "BEGIN; INSERT INTO t VALUES (1)").await;
    assert_eq!(committed_rows(&db, "t").await.unwrap(), 0);
    user.rollback().await.unwrap();
    assert_eq!(user.transaction(), Idle);
    assert_eq!(committed_rows(&db, "t").await.unwrap(), 0);

    run(user, "BEGIN; INSERT INTO t VALUES (1)").await;
    user.commit().await.unwrap();
    assert_eq!(user.transaction(), Idle);
    assert_eq!(committed_rows(&db, "t").await.unwrap(), 1);

    // A failed block can be rolled back.
    run(user, "BEGIN; SELECT nope").await;
    assert_eq!(user.transaction(), Failed);
    user.rollback().await.unwrap();
    assert_eq!(user.transaction(), Idle);
    // With nothing open, both are harmless.
    user.commit().await.unwrap();
    user.rollback().await.unwrap();
    assert_eq!(user.transaction(), Idle);
}

#[tokio::test]
async fn with_auto_commit_off_changes_wait_for_a_commit() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();
    let user = connection.user();

    // The first statement opens a block, which the rest of the script joins.
    let outcome = run_with(
        user,
        "CREATE TABLE t (id int); INSERT INTO t VALUES (1)",
        MANUAL,
    )
    .await;
    assert_eq!(outcome, Outcome::Completed);
    assert_eq!(user.transaction(), InTransaction);
    assert_eq!(committed_rows(&db, "t").await.unwrap(), -1);
    user.rollback().await.unwrap();
    assert_eq!(committed_rows(&db, "t").await.unwrap(), -1);

    run_with(user, "CREATE TABLE t (id int)", MANUAL).await;
    run_with(user, "INSERT INTO t VALUES (1)", MANUAL).await;
    user.commit().await.unwrap();
    assert_eq!(committed_rows(&db, "t").await.unwrap(), 1);

    // Even a `SELECT` opens a block, as in `psql`: it keeps its snapshot until the commit.
    run_with(user, "SELECT 1", MANUAL).await;
    assert_eq!(user.transaction(), InTransaction);
    user.rollback().await.unwrap();

    // Statements the server refuses in a block run on their own.
    for sql in ["VACUUM t", "CREATE INDEX CONCURRENTLY i ON t (id)"] {
        assert_eq!(
            run_with(user, sql, MANUAL).await,
            Outcome::Completed,
            "{sql}"
        );
        assert_eq!(user.transaction(), Idle, "{sql}");
    }
    // The user's own transaction control works as written.
    let outcome = run_with(
        user,
        "BEGIN ISOLATION LEVEL SERIALIZABLE; INSERT INTO t VALUES (2); COMMIT",
        MANUAL,
    )
    .await;
    assert_eq!(outcome, Outcome::Completed);
    assert_eq!(user.transaction(), Idle);
    assert_eq!(committed_rows(&db, "t").await.unwrap(), 2);
    // A failing statement fails the block it opened.
    assert!(matches!(
        run_with(user, "INSERT INTO nope VALUES (1)", MANUAL).await,
        Outcome::Failed { statement: 0 }
    ));
    assert_eq!(user.transaction(), Failed);
    user.rollback().await.unwrap();
    // With auto-commit on, each statement commits on its own.
    run(user, "INSERT INTO t VALUES (3)").await;
    assert_eq!(user.transaction(), Idle);
    assert_eq!(committed_rows(&db, "t").await.unwrap(), 3);
}

#[tokio::test]
async fn uncommitted_changes_are_read_from_the_metadata_session() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();
    let user = connection.user();
    run(user, "CREATE TABLE t (id int)").await;

    assert_eq!(connection.uncommitted_changes().await.unwrap(), Some(false));
    run(user, "BEGIN; SELECT * FROM t").await;
    assert_eq!(connection.uncommitted_changes().await.unwrap(), Some(false));
    run(user, "INSERT INTO t VALUES (1)").await;
    assert_eq!(connection.uncommitted_changes().await.unwrap(), Some(true));
    // Asking never touched the user's transaction.
    assert_eq!(user.transaction(), InTransaction);
    user.rollback().await.unwrap();
    assert_eq!(connection.uncommitted_changes().await.unwrap(), Some(false));
}

#[tokio::test]
async fn read_only_connections_are_enforced_by_the_server() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    client
        .batch_execute("CREATE TABLE t (id int)")
        .await
        .unwrap();
    let runtime = Runtime::new().unwrap();
    let mut params = db.connect_params();
    params.read_only = true;
    params.server_options = Some("-c default_transaction_read_only=off".into());
    let connection = runtime.connect(params).await.unwrap();
    let user = connection.user();
    assert!(user.is_read_only());

    for sql in [
        "INSERT INTO t VALUES (1)",
        "UPDATE t SET id = 2",
        "DELETE FROM t",
        "CREATE TABLE u (id int)",
        "DROP TABLE t",
        "TRUNCATE t",
    ] {
        let mut execution = user.execute(Script::new(sql));
        let mut code = None;
        while let Some(event) = execution.next().await {
            if let Event::Finished {
                result: Err(failure),
                ..
            } = event
                && let QueryError::Server(server) = failure.error
            {
                code = Some(server.code);
            }
        }
        assert_eq!(code.as_deref(), Some("25006"), "{sql}");
    }
    // Reading works, also in an explicit block and with auto-commit off.
    assert_eq!(
        run(user, "SELECT count(*) FROM t").await,
        Outcome::Completed
    );
    assert_eq!(run_with(user, "SELECT 1", MANUAL).await, Outcome::Completed);
    user.rollback().await.unwrap();
    assert_eq!(committed_rows(&db, "t").await.unwrap(), 0);

    // The server reports the setting, so a session that turns it off shows it.
    run(user, "SET default_transaction_read_only = off").await;
    assert!(!user.is_read_only());
    run(user, "RESET default_transaction_read_only").await;
    assert!(user.is_read_only(), "back to the session's starting value");

    // Ordinary connections are not read-only.
    let (_other_runtime, ordinary) = connect(&db).await.unwrap();
    assert!(!ordinary.user().is_read_only());
    assert!(ordinary.metadata().is_read_only());
}

#[tokio::test]
async fn target_session_attrs_are_checked_without_sql() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();

    // A primary is read-write, for both sessions, even though the metadata session (and the
    // user's session of a read-only connection) is read-only by Sextant's own choice.
    for read_only in [false, true] {
        let mut params = db.connect_params();
        params.target_session = TargetSession::ReadWrite;
        params.read_only = read_only;
        let connection = runtime.connect(params).await.unwrap();
        assert_eq!(connection.user().is_read_only(), read_only);
    }
    let mut params = db.connect_params();
    params.target_session = TargetSession::ReadOnly;
    let err = runtime.connect(params).await.unwrap_err();
    assert!(
        matches!(&err, ConnectError::Network(io) if io.kind() == std::io::ErrorKind::PermissionDenied),
        "{err:?}"
    );
    // A server whose default is read-only is not a read-write target.
    let mut params = db.connect_params();
    params.target_session = TargetSession::ReadWrite;
    params.server_options = Some("-c default_transaction_read_only=on".into());
    let err = runtime.connect(params.clone()).await.unwrap_err();
    assert!(matches!(&err, ConnectError::Network(_)), "{err:?}");
    params.target_session = TargetSession::ReadOnly;
    let connection = runtime.connect(params).await.unwrap();
    assert!(connection.user().is_read_only());
}
