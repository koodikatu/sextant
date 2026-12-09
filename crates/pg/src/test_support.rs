//! Helpers for PostgreSQL integration tests: a real server in a container, and a fresh database
//! for every test.
//!
//! Available with the `test-support` feature, which belongs in `[dev-dependencies]` only:
//!
//! ```toml
//! [dev-dependencies]
//! sextant-pg = { workspace = true, features = ["test-support"] }
//! ```
//!
//! Name integration test files `tests/pg_*.rs`, so that `cargo xtask test --pg-only` runs them
//! and `--no-pg` skips them. A test asks for its own database:
//!
//! ```no_run
//! # async fn example() -> Result<(), sextant_pg::test_support::Error> {
//! use sextant_pg::test_support::TestDatabase;
//!
//! let db = TestDatabase::create().await?;
//! let client = db.connect().await?;
//! client.batch_execute("CREATE TABLE t (id int)").await?;
//! # Ok(())
//! # }
//! ```
//!
//! # Which server
//!
//! - `cargo xtask test` and `cargo xtask coverage` start one container for the whole run and pass
//!   it to the tests in [`SERVER_URL_VAR`]. Every test gets a fresh database on that server, so
//!   tests stay isolated without paying for a container each. The databases go away with the
//!   container at the end of the run.
//! - Run any other way (`cargo test`, `cargo nextest`, an IDE), [`TestDatabase::create`] starts a
//!   container of its own and removes it when the database is dropped. Slower, but it needs no
//!   setup.
//!
//! The server's major version comes from [`VERSION_VAR`] and defaults to the newest version in
//! `.github/postgres-versions.json`. See `CONTRIBUTING.md` for Docker and Podman setup.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::testcontainers::runners::AsyncRunner;
use testcontainers_modules::testcontainers::{ContainerAsync, ImageExt, TestcontainersError};
use tokio_postgres::{Client, Config, NoTls};

/// Environment variable with the PostgreSQL major version to test against, for example `17`.
/// CI sets it for each job of the version matrix.
pub const VERSION_VAR: &str = "SEXTANT_TEST_PG_VERSION";

/// Environment variable with the connection URL of a running server to create test databases on.
/// `cargo xtask` sets it to the container it starts for the run.
pub const SERVER_URL_VAR: &str = "SEXTANT_TEST_PG_URL";

/// The supported PostgreSQL major versions, as CI's version matrix reads them.
const SUPPORTED_VERSIONS: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../.github/postgres-versions.json"
));

/// The superuser of the containers this module starts. Synthetic test credentials.
const USER: &str = "postgres";
const PASSWORD: &str = "sextant-test";
/// The database every server has, used to create the test databases.
const ADMIN_DATABASE: &str = "postgres";
/// The port PostgreSQL listens on inside its container.
const CONTAINER_PORT: u16 = 5432;

/// Why the test harness could not provide a database.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// [`VERSION_VAR`] is set to something that is not a major version number.
    #[error("invalid {VERSION_VAR} `{0}`: expected a PostgreSQL major version such as `17`")]
    InvalidVersion(String),
    /// The list of supported versions could not be read.
    #[error("cannot read the supported PostgreSQL versions: {0}")]
    SupportedVersions(String),
    /// [`SERVER_URL_VAR`] is not a valid connection string.
    #[error("invalid {SERVER_URL_VAR}: {0}")]
    InvalidServerUrl(#[source] tokio_postgres::Error),
    /// The container runtime could not start the server.
    #[error(
        "cannot start a PostgreSQL container (is Docker or Podman running? See CONTRIBUTING.md): {0}"
    )]
    Container(#[from] TestcontainersError),
    /// The server rejected a connection or a statement.
    #[error(transparent)]
    Postgres(#[from] tokio_postgres::Error),
}

/// The PostgreSQL major version to test against: [`VERSION_VAR`] if it is set and not empty,
/// otherwise the newest supported version.
pub fn version() -> Result<u32, Error> {
    select_version(
        std::env::var(VERSION_VAR).ok().as_deref(),
        SUPPORTED_VERSIONS,
    )
}

/// Picks the version: `requested` if it is set and not blank, otherwise the highest version in
/// `supported_json`, a JSON array of major versions such as `["16", "17"]`.
pub fn select_version(requested: Option<&str>, supported_json: &str) -> Result<u32, Error> {
    match requested.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => parse_major(v).ok_or_else(|| Error::InvalidVersion(v.to_owned())),
        None => newest_version(supported_json),
    }
}

fn newest_version(supported_json: &str) -> Result<u32, Error> {
    let entries: Vec<String> = serde_json::from_str(supported_json)
        .map_err(|err| Error::SupportedVersions(err.to_string()))?;
    let mut newest = None;
    for entry in &entries {
        let major = parse_major(entry)
            .ok_or_else(|| Error::SupportedVersions(format!("`{entry}` is not a major version")))?;
        newest = newest.max(Some(major));
    }
    newest.ok_or_else(|| Error::SupportedVersions("the list is empty".to_owned()))
}

fn parse_major(version: &str) -> Option<u32> {
    let all_digits = !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit());
    version
        .parse()
        .ok()
        .filter(|&major| all_digits && major > 0)
}

/// A PostgreSQL server that tests create their databases on.
pub struct TestServer {
    config: Config,
    /// Present when this server owns its container, which is removed when the server is dropped.
    container: Option<ContainerAsync<Postgres>>,
}

impl TestServer {
    /// The server for this test run: the one in [`SERVER_URL_VAR`] if it is set, otherwise a new
    /// container running [`version`].
    pub async fn from_env() -> Result<Self, Error> {
        match std::env::var(SERVER_URL_VAR) {
            Ok(url) if !url.trim().is_empty() => Self::from_url(&url),
            _ => Self::start(version()?).await,
        }
    }

    /// A server that is already running, given by a connection URL or key-value string. The
    /// user must be allowed to create databases.
    pub fn from_url(url: &str) -> Result<Self, Error> {
        let config = url.parse().map_err(Error::InvalidServerUrl)?;
        Ok(Self {
            config,
            container: None,
        })
    }

    /// Starts PostgreSQL `major` in a new container and waits until it accepts connections. The
    /// container is removed when the server is dropped.
    pub async fn start(major: u32) -> Result<Self, Error> {
        let container = Postgres::default()
            .with_user(USER)
            .with_password(PASSWORD)
            .with_db_name(ADMIN_DATABASE)
            .with_tag(format!("{major}-alpine"))
            .start()
            .await?;
        let host = container.get_host().await?;
        let port = container.get_host_port_ipv4(CONTAINER_PORT).await?;
        let mut config = Config::new();
        config
            .host(host.to_string())
            .port(port)
            .user(USER)
            .password(PASSWORD)
            .dbname(ADMIN_DATABASE);
        Ok(Self {
            config,
            container: Some(container),
        })
    }

    /// Connection parameters for the server's administrative database.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Creates a new, empty database with a unique name. It lives as long as the server.
    pub async fn create_database(&self) -> Result<TestDatabase, Error> {
        let name = unique_database_name();
        let admin = connect(&self.config).await?;
        // The name is generated from digits and underscores, so it needs no quoting.
        admin
            .batch_execute(&format!("CREATE DATABASE {name}"))
            .await?;
        let mut config = self.config.clone();
        config.dbname(&name);
        Ok(TestDatabase {
            config,
            name,
            _server: None,
        })
    }
}

/// A fresh, empty database for one test.
pub struct TestDatabase {
    config: Config,
    name: String,
    /// The server, when this database owns it (and with it, its container).
    _server: Option<TestServer>,
}

impl TestDatabase {
    /// Creates a database for one test on the run's server (see [`TestServer::from_env`]).
    pub async fn create() -> Result<Self, Error> {
        let server = TestServer::from_env().await?;
        let mut database = server.create_database().await?;
        if server.container.is_some() {
            database._server = Some(server);
        }
        Ok(database)
    }

    /// Connection parameters for this database.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// The database's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Opens a connection to this database. Its I/O runs as a task on the current Tokio runtime.
    pub async fn connect(&self) -> Result<Client, Error> {
        connect(&self.config).await
    }
}

async fn connect(config: &Config) -> Result<Client, Error> {
    let (client, connection) = config.connect(NoTls).await?;
    // Errors on the connection also fail the client's next call, so the test sees them there.
    tokio::spawn(connection);
    Ok(client)
}

/// A database name no other test uses, even in another process of the same run.
fn unique_database_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("sextant_test_{}_{nanos}_{n}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUPPORTED: &str = r#"["15", "16", "17", "18", "19"]"#;

    #[test]
    fn requested_version_wins() {
        assert_eq!(select_version(Some("16"), SUPPORTED).unwrap(), 16);
        assert_eq!(select_version(Some(" 15\n"), SUPPORTED).unwrap(), 15);
    }

    #[test]
    fn requested_version_need_not_be_in_the_list() {
        // Lets a contributor try an upcoming release before it joins the matrix.
        assert_eq!(select_version(Some("20"), SUPPORTED).unwrap(), 20);
    }

    #[test]
    fn falls_back_to_the_newest_supported_version() {
        assert_eq!(select_version(None, SUPPORTED).unwrap(), 19);
        assert_eq!(select_version(Some(""), SUPPORTED).unwrap(), 19);
        assert_eq!(select_version(Some("  "), SUPPORTED).unwrap(), 19);
    }

    #[test]
    fn newest_is_compared_numerically() {
        assert_eq!(select_version(None, r#"["9", "17", "16"]"#).unwrap(), 17);
    }

    #[test]
    fn rejects_a_version_that_is_not_a_major_number() {
        for bad in ["abc", "17.2", "-1", "+17", "0", "17-alpine"] {
            let err = select_version(Some(bad), SUPPORTED).unwrap_err();
            assert!(
                matches!(&err, Error::InvalidVersion(v) if v == bad),
                "{bad}: {err}"
            );
            assert!(err.to_string().contains(VERSION_VAR));
        }
    }

    #[test]
    fn rejects_a_broken_supported_list() {
        for (json, reason) in [
            ("not json", "expected"),
            ("[]", "empty"),
            (r#"["17", "latest"]"#, "`latest`"),
        ] {
            let err = select_version(None, json).unwrap_err();
            assert!(matches!(err, Error::SupportedVersions(_)), "{json}: {err}");
            assert!(err.to_string().contains(reason), "{json}: {err}");
        }
    }

    #[test]
    fn the_supported_list_in_the_repository_is_valid() {
        let newest = select_version(None, SUPPORTED_VERSIONS).unwrap();
        assert!(newest >= 15, "newest supported version is {newest}");
    }

    #[test]
    fn version_reads_the_environment() {
        // Only reads the environment: CI's matrix and `cargo xtask` set the variable, local
        // runs often don't, and both cases are checked against what `version` returns.
        let expected = match std::env::var(VERSION_VAR) {
            Ok(v) if !v.trim().is_empty() => v.trim().parse().unwrap(),
            _ => select_version(None, SUPPORTED_VERSIONS).unwrap(),
        };
        assert_eq!(version().unwrap(), expected);
    }

    #[test]
    fn server_from_url_keeps_the_connection_parameters() {
        let server =
            TestServer::from_url("postgresql://alice:secret@127.0.0.1:5433/admin").unwrap();
        let config = server.config();
        assert_eq!(config.get_user(), Some("alice"));
        assert_eq!(config.get_password(), Some(&b"secret"[..]));
        assert_eq!(config.get_ports(), &[5433]);
        assert_eq!(config.get_dbname(), Some("admin"));
        assert!(server.container.is_none());
    }

    #[test]
    fn server_from_url_rejects_garbage() {
        let err = TestServer::from_url("host").err().unwrap();
        assert!(matches!(err, Error::InvalidServerUrl(_)));
        assert!(err.to_string().contains(SERVER_URL_VAR));
    }

    #[test]
    fn database_names_are_unique_identifiers() {
        let a = unique_database_name();
        let b = unique_database_name();
        assert_ne!(a, b);
        for name in [&a, &b] {
            assert!(
                name.len() <= 63,
                "{name} exceeds PostgreSQL's identifier limit"
            );
            assert!(
                name.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_'),
                "{name} would need quoting"
            );
        }
    }
}
