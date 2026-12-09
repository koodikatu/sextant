//! Smoke tests for the PostgreSQL test harness, run against every supported major version.

use sextant_pg::test_support::{self, TestDatabase, TestServer};

/// The server's major version, from `server_version_num` (for example 170002 for 17.2).
async fn server_major(client: &tokio_postgres::Client) -> Result<i64, tokio_postgres::Error> {
    let row = client
        .query_one("SELECT current_setting('server_version_num')::int", &[])
        .await?;
    Ok(i64::from(row.get::<_, i32>(0) / 10_000))
}

#[tokio::test]
async fn runs_against_the_selected_version() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();

    assert_eq!(
        server_major(&client).await.unwrap(),
        i64::from(test_support::version().unwrap())
    );
}

#[tokio::test]
async fn connects_to_its_own_database() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();

    let row = client
        .query_one("SELECT current_database()", &[])
        .await
        .unwrap();
    let current: String = row.get(0);
    assert_eq!(current, db.name());
    assert_eq!(db.config().get_dbname(), Some(db.name()));
}

#[tokio::test]
async fn each_test_database_is_fresh_and_isolated() {
    let server = TestServer::from_env().await.unwrap();
    let a = server.create_database().await.unwrap();
    let b = server.create_database().await.unwrap();
    assert_ne!(a.name(), b.name());

    let client_a = a.connect().await.unwrap();
    let client_b = b.connect().await.unwrap();
    client_a
        .batch_execute("CREATE TABLE harness_probe (id int); INSERT INTO harness_probe VALUES (1)")
        .await
        .unwrap();

    let in_a: i64 = client_a
        .query_one("SELECT count(*) FROM harness_probe", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(in_a, 1);
    let tables_in_b: i64 = client_b
        .query_one(
            "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(tables_in_b, 0, "a new database starts empty");
}

#[tokio::test]
async fn starts_a_dedicated_container() {
    // Covers the path `cargo test` takes without a shared server, even when `cargo xtask`
    // provides one.
    let version = test_support::version().unwrap();
    let server = TestServer::start(version).await.unwrap();
    let db = server.create_database().await.unwrap();
    let client = db.connect().await.unwrap();

    assert_eq!(
        server_major(&client).await.unwrap(),
        i64::from(test_support::version().unwrap())
    );
    assert_eq!(server.config().get_dbname(), Some("postgres"));
}

#[tokio::test]
async fn reports_an_unreachable_server() {
    // Port 1 is reserved and nothing listens on it, so the connection is refused at once.
    let server = TestServer::from_url("postgresql://postgres@127.0.0.1:1/postgres").unwrap();
    let err = server.create_database().await.err().unwrap();
    assert!(matches!(err, test_support::Error::Postgres(_)), "{err}");
}
