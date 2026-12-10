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
//!
//! # TLS
//!
//! The shared server has no TLS. Tests of TLS start a server of their own with
//! [`TestServer::start_tls`]: it has TLS, a certificate authority made up for the test, and
//! roles that only connect with TLS, only without it, or only with a client certificate.
//! [`TlsRelay`] puts a man in the middle in front of such a server.
//!
//! # Cancel requests
//!
//! [`HoldingRelay`] sits in front of the shared server and can hold back what a session sends,
//! so a test can deliver a cancel request before the statement it is meant for.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rcgen::{
    BasicConstraints, CertificateParams, CertificateRevocationListParams, DnType, IsCa, Issuer,
    KeyIdMethod, KeyPair, KeyUsagePurpose, RevocationReason, RevokedCertParams, SerialNumber,
};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use sextant_core::connection::{SslMode, TlsSettings};
use sextant_core::secret::Secret;
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::testcontainers::core::{CmdWaitFor, ExecCommand};
use testcontainers_modules::testcontainers::runners::AsyncRunner;
use testcontainers_modules::testcontainers::{
    ContainerAsync, ContainerRequest, CopyTargetOptions, ImageExt, TestcontainersError,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_postgres::config::Host;
use tokio_postgres::{Client, Config, NoTls};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::ConnectParams;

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

/// On a TLS test server: a role that may only connect with TLS. Its password is
/// [`TLS_USER_PASSWORD`].
pub const TLS_ONLY_USER: &str = "sextant_tls_only";
/// On a TLS test server: a role that may only connect without TLS. Its password is
/// [`TLS_USER_PASSWORD`].
pub const PLAIN_ONLY_USER: &str = "sextant_plain_only";
/// On a TLS test server: a role that logs in with the client certificate
/// ([`TestCertificates::client_cert`]) instead of a password.
pub const CERT_USER: &str = "sextant_cert";
/// The password of [`TLS_ONLY_USER`] and [`PLAIN_ONLY_USER`]. Synthetic test credentials.
pub const TLS_USER_PASSWORD: &str = "sextant-test-tls";
/// The host name the TLS test server's certificate is issued for.
pub const TLS_SERVER_NAME: &str = "localhost";

/// Where the TLS files go inside the container.
const TLS_DIR: &str = "/sextant-tls";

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
    /// The test certificates could not be made or written.
    #[error("cannot create the TLS test certificates: {0}")]
    Certificates(String),
    /// The [`TlsRelay`] could not be started.
    #[error("cannot start the TLS relay: {0}")]
    Relay(String),
    /// A tool in the server's container, such as `pg_dump`, failed. Holds what it wrote to
    /// standard error.
    #[error("{0}")]
    Tool(String),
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
        Self::start_container(image(major)).await
    }

    /// Starts PostgreSQL `major` with TLS in a new container. See [`TlsTestServer`].
    pub async fn start_tls(major: u32) -> Result<TlsTestServer, Error> {
        Self::start_tls_with(major, "").await
    }

    /// Starts PostgreSQL `major` with TLS, like [`TestServer::start_tls`], but the server offers
    /// only the hybrid post-quantum key exchange X25519MLKEM768: a TLS session starts only if
    /// the client negotiates it.
    ///
    /// Needs PostgreSQL [`POST_QUANTUM_MIN_VERSION`] or later, whose `ssl_groups` setting can
    /// name the group, and an image built with OpenSSL 3.5 or later. Older versions refuse the
    /// setting and the server does not start.
    pub async fn start_tls_post_quantum_only(major: u32) -> Result<TlsTestServer, Error> {
        Self::start_tls_with(major, POST_QUANTUM_ONLY_CONF).await
    }

    /// Starts PostgreSQL `major` with TLS, like [`TestServer::start_tls`], but with a TLS
    /// handshake Sextant can't complete: the server accepts `SSLRequest`, then speaks only
    /// TLS 1.2 with a CBC cipher suite, which rustls doesn't implement. Works with every
    /// supported version.
    pub async fn start_tls_without_common_cipher(major: u32) -> Result<TlsTestServer, Error> {
        Self::start_tls_with(major, NO_COMMON_CIPHER_CONF).await
    }

    /// Starts PostgreSQL `major` with TLS and `extra_conf` appended to `postgresql.conf`.
    async fn start_tls_with(major: u32, extra_conf: &str) -> Result<TlsTestServer, Error> {
        let certificates = TestCertificates::create()?;
        let mut request = image(major);
        for (name, contents) in [
            ("server.crt", certificates.server_cert_pem.as_bytes()),
            ("server.key", certificates.server_key_pem.as_bytes()),
            ("ca.crt", certificates.ca_pem.as_bytes()),
            ("pg_hba.conf", TLS_HBA.as_bytes()),
        ] {
            request = request.with_copy_to(format!("{TLS_DIR}/{name}"), contents.to_vec());
        }
        let request = request.with_copy_to(
            CopyTargetOptions::new("/docker-entrypoint-initdb.d/sextant_tls.sh").with_mode(0o755),
            tls_init_script(extra_conf).into_bytes(),
        );
        let server = Self::start_container(request).await?;
        Ok(TlsTestServer {
            server,
            certificates,
        })
    }

    async fn start_container(request: ContainerRequest<Postgres>) -> Result<Self, Error> {
        let container = request.start().await?;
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

    /// Runs `pg_dump` inside the server's container on `database`, with `args`, and returns what
    /// it printed. `pg_dump` has the server's version, so its output is what that version of
    /// `pg_dump` writes.
    ///
    /// Only for a server this harness started ([`TestServer::start`]): a server given by URL has
    /// no container to run it in, and the call fails with [`Error::Tool`].
    pub async fn pg_dump(&self, database: &str, args: &[&str]) -> Result<String, Error> {
        let container = self.container.as_ref().ok_or_else(|| {
            Error::Tool("pg_dump needs a server started by the test harness".into())
        })?;
        let mut command = vec!["pg_dump", "--username", USER, "--dbname", database];
        command.extend_from_slice(args);
        let mut run = container
            .exec(ExecCommand::new(command).with_cmd_ready_condition(CmdWaitFor::exit()))
            .await?;
        let stdout = run.stdout_to_vec().await?;
        let stderr = run.stderr_to_vec().await?;
        match run.exit_code().await? {
            Some(0) => Ok(String::from_utf8_lossy(&stdout).into_owned()),
            code => Err(Error::Tool(format!(
                "pg_dump exited with {code:?}: {}",
                String::from_utf8_lossy(&stderr)
            ))),
        }
    }

    /// Starts PostgreSQL `major` in a new container that logs every statement it runs
    /// (`log_statement = 'all'`). Read the log with [`TestServer::logged_statements`]. The
    /// container is removed when the server is dropped.
    pub async fn start_logging_statements(major: u32) -> Result<Self, Error> {
        Self::start_container(image(major).with_cmd(STATEMENT_LOG_SETTINGS)).await
    }

    /// Every statement the server has logged until now, in order, on a server started with
    /// [`TestServer::start_logging_statements`].
    ///
    /// Runs a statement of its own on a new session, which marks the end, and reads the log up
    /// to it: whatever was logged before that statement ran is in the result.
    pub async fn logged_statements(&self) -> Result<Vec<LoggedStatement>, Error> {
        let container = self.container.as_ref().ok_or_else(|| {
            Error::Tool("the server's log needs a server started by the test harness".into())
        })?;
        let marker = format!("end of the log {}", unique_database_name());
        connect(&self.config)
            .await?
            .simple_query(&format!("SELECT '{marker}'"))
            .await?;
        let mut log = container.stderr(true);
        let mut statements: Vec<LoggedStatement> = Vec::new();
        let mut line = String::new();
        loop {
            line.clear();
            let read = log
                .read_line(&mut line)
                .await
                .map_err(|err| Error::Tool(format!("cannot read the server's log: {err}")))?;
            if read == 0 {
                return Err(Error::Tool("the server's log ended early".into()));
            }
            if line.contains(&marker) {
                return Ok(statements);
            }
            match parse_log_line(&line) {
                LogLine::Statement(statement) => statements.push(statement),
                LogLine::Continued(more) => {
                    if let Some(last) = statements.last_mut() {
                        last.sql.push('\n');
                        last.sql.push_str(more);
                    }
                }
                LogLine::Other => {}
            }
        }
    }

    /// Creates a new, empty database with a unique name. It lives as long as the server.
    pub async fn create_database(&self) -> Result<TestDatabase, Error> {
        create_database_on(&self.config).await
    }
}

fn image(major: u32) -> ContainerRequest<Postgres> {
    Postgres::default()
        .with_user(USER)
        .with_password(PASSWORD)
        .with_db_name(ADMIN_DATABASE)
        .with_tag(format!("{major}-alpine"))
}

/// The server settings of [`TestServer::start_logging_statements`]: the module's own (`fsync`
/// off), every statement logged, and each log line starting with the server process's ID.
const STATEMENT_LOG_SETTINGS: [&str; 6] = [
    "-c",
    "fsync=off",
    "-c",
    "log_statement=all",
    "-c",
    "log_line_prefix=%p|",
];

/// A statement the server logged. See [`TestServer::logged_statements`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggedStatement {
    /// The server process that ran it: the session's `pg_backend_pid()`.
    pub process_id: u32,
    /// The statement's text, as the session sent it.
    pub sql: String,
}

/// What a line of the server's log says.
#[derive(Debug, PartialEq, Eq)]
enum LogLine<'a> {
    /// A statement starts: sent with the simple query protocol, or executed through the extended
    /// protocol (the statement or portal name is left out).
    Statement(LoggedStatement),
    /// The next line of the statement before.
    Continued(&'a str),
    /// Anything else.
    Other,
}

/// Reads a line of the log of a server with [`STATEMENT_LOG_SETTINGS`].
fn parse_log_line(line: &str) -> LogLine<'_> {
    let line = line.strip_suffix('\n').unwrap_or(line);
    if let Some(more) = line.strip_prefix('\t') {
        return LogLine::Continued(more);
    }
    let Some((process_id, message)) = line.split_once('|') else {
        return LogLine::Other;
    };
    let Ok(process_id) = process_id.parse() else {
        return LogLine::Other;
    };
    let sql = if let Some(sql) = message.strip_prefix("LOG:  statement: ") {
        sql
    } else if let Some(execute) = message.strip_prefix("LOG:  execute ") {
        match execute.split_once(": ") {
            Some((_, sql)) => sql,
            None => return LogLine::Other,
        }
    } else {
        return LogLine::Other;
    };
    LogLine::Statement(LoggedStatement {
        process_id,
        sql: sql.to_owned(),
    })
}

/// Who may connect to the TLS test server, and how. The first matching line wins.
const TLS_HBA: &str = "\
local all all trust
hostssl all sextant_cert all cert
hostnossl all sextant_tls_only all reject
hostssl all sextant_plain_only all reject
host all all all scram-sha-256
";

/// The first PostgreSQL major version that can offer post-quantum key exchange: its
/// `ssl_groups` setting accepts any group OpenSSL knows, where the older `ssl_ecdh_curve` only
/// takes one elliptic curve.
pub const POST_QUANTUM_MIN_VERSION: u32 = 18;

/// The server settings of [`TestServer::start_tls_post_quantum_only`].
const POST_QUANTUM_ONLY_CONF: &str = "ssl_groups = 'X25519MLKEM768'\n";

/// The server settings of [`TestServer::start_tls_without_common_cipher`]: TLS 1.2 only, so
/// `ssl_ciphers` decides, and a single cipher suite that OpenSSL offers and rustls never does.
const NO_COMMON_CIPHER_CONF: &str = "\
ssl_min_protocol_version = 'TLSv1.2'
ssl_max_protocol_version = 'TLSv1.2'
ssl_ciphers = 'ECDHE-ECDSA-AES256-SHA'
";

/// Runs as the `postgres` user once the database cluster exists, before the server starts for
/// good: installs the certificates where the server accepts them (owned by `postgres`, mode
/// 0600), turns TLS on with `extra_conf` and creates the test roles.
fn tls_init_script(extra_conf: &str) -> String {
    format!(
        r#"set -e
for f in server.crt server.key ca.crt pg_hba.conf; do
  cp "{TLS_DIR}/$f" "$PGDATA/$f"
  chmod 600 "$PGDATA/$f"
done
cat >> "$PGDATA/postgresql.conf" <<'CONF'
ssl = on
ssl_cert_file = 'server.crt'
ssl_key_file = 'server.key'
ssl_ca_file = 'ca.crt'
{extra_conf}CONF
psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" <<'SQL'
CREATE ROLE {TLS_ONLY_USER} LOGIN PASSWORD '{TLS_USER_PASSWORD}';
CREATE ROLE {PLAIN_ONLY_USER} LOGIN PASSWORD '{TLS_USER_PASSWORD}';
CREATE ROLE {CERT_USER} LOGIN;
SQL
"#
    )
}

/// A PostgreSQL server with TLS, for testing TLS. Created by [`TestServer::start_tls`].
///
/// - The server certificate is issued for [`TLS_SERVER_NAME`] by a test certificate authority
///   ([`TestCertificates::ca_cert`]).
/// - [`TLS_ONLY_USER`] may only connect with TLS, [`PLAIN_ONLY_USER`] only without it.
/// - [`CERT_USER`] logs in with the client certificate ([`TestCertificates::client_cert`]).
/// - Everyone else, including the superuser, connects either way with a password.
pub struct TlsTestServer {
    server: TestServer,
    certificates: TestCertificates,
}

impl TlsTestServer {
    /// The server, to create databases on.
    pub fn server(&self) -> &TestServer {
        &self.server
    }

    /// The certificate files for connecting to it.
    pub fn certificates(&self) -> &TestCertificates {
        &self.certificates
    }
}

/// A man in the middle for a [`TlsTestServer`]: it answers TLS connections with a certificate
/// of its own (self-signed, for [`TLS_SERVER_NAME`]) and relays everything to the server over
/// a TLS session of its own.
///
/// A client that does not check the server's certificate can't tell the difference, unless it
/// binds its login to the TLS session: the server then sees a channel binding for the relay's
/// certificate instead of its own, and refuses the login. Stops when dropped.
pub struct TlsRelay {
    port: u16,
    task: JoinHandle<()>,
}

/// PostgreSQL's SSLRequest message: length 8, code 80877103.
const SSL_REQUEST: [u8; 8] = [0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f];

impl TlsRelay {
    /// Starts relaying to `server` on a port of its own, on the current Tokio runtime.
    pub async fn start(server: &TlsTestServer) -> Result<Self, Error> {
        let config = server.server().config();
        let host = match config.get_hosts().first() {
            Some(Host::Tcp(host)) => host.clone(),
            _ => return Err(Error::Relay("the server has no TCP host".to_owned())),
        };
        let upstream = (
            host,
            config
                .get_ports()
                .first()
                .copied()
                .unwrap_or(CONTAINER_PORT),
        );

        // The client side of the relay checks nothing, like `sslmode=require`.
        let settings = TlsSettings {
            mode: SslMode::Require,
            ..TlsSettings::default()
        };
        let attempts = crate::tls::plan(&settings, TLS_SERVER_NAME, None)
            .map_err(|err| Error::Relay(err.to_string()))?;
        let client_config = attempts
            .first()
            .and_then(crate::tls::Attempt::client_config)
            .ok_or_else(|| Error::Relay("no TLS setup to relay with".to_owned()))?
            .clone();

        let fail = |err: rcgen::Error| Error::Certificates(err.to_string());
        let relay_key = KeyPair::generate().map_err(fail)?;
        let relay_cert = CertificateParams::new(vec![TLS_SERVER_NAME.to_owned()])
            .map_err(fail)?
            .self_signed(&relay_key)
            .map_err(fail)?;
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(relay_key.serialize_der()));
        let server_config =
            rustls::ServerConfig::builder_with_provider(client_config.crypto_provider().clone())
                .with_safe_default_protocol_versions()
                .and_then(|builder| {
                    builder
                        .with_no_client_auth()
                        .with_single_cert(vec![relay_cert.der().clone()], key)
                })
                .map_err(|err| Error::Relay(err.to_string()))?;

        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|err| Error::Relay(err.to_string()))?;
        let port = listener
            .local_addr()
            .map_err(|err| Error::Relay(err.to_string()))?
            .port();
        let acceptor = TlsAcceptor::from(Arc::new(server_config));
        let connector = TlsConnector::from(client_config);
        let task = tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let relay = relay(
                    client,
                    upstream.clone(),
                    acceptor.clone(),
                    connector.clone(),
                );
                // A failed relay only fails the connection it carried, which the test sees.
                tokio::spawn(async move { drop(relay.await) });
            }
        });
        Ok(Self { port, task })
    }

    /// Parameters for `db` through the relay, with `sslmode=require`: the relay's certificate
    /// is not checked.
    pub fn connect_params(&self, db: &TestDatabase) -> ConnectParams {
        let mut params = db.connect_params();
        params.host = "127.0.0.1".to_owned();
        params.port = self.port;
        params.tls.mode = SslMode::Require;
        params
    }
}

impl Drop for TlsRelay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Relays one connection: TLS with the client, TLS with the server, and the bytes in between.
async fn relay(
    mut client: TcpStream,
    upstream: (String, u16),
    acceptor: TlsAcceptor,
    connector: TlsConnector,
) -> io::Result<()> {
    let mut request = [0; 8];
    client.read_exact(&mut request).await?;
    if request != SSL_REQUEST {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not an SSLRequest",
        ));
    }
    client.write_all(b"S").await?;
    let mut client = acceptor.accept(client).await?;

    let mut server = TcpStream::connect(upstream).await?;
    server.write_all(&SSL_REQUEST).await?;
    let mut answer = [0; 1];
    server.read_exact(&mut answer).await?;
    if &answer != b"S" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the server refused TLS",
        ));
    }
    let name = ServerName::try_from(TLS_SERVER_NAME)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    let mut server = connector.connect(name, server).await?;

    tokio::io::copy_bidirectional(&mut client, &mut server).await?;
    Ok(())
}

/// A plain TCP relay in front of a [`TestDatabase`] that can hold back what the client sends on
/// its sessions, or the cancel requests it sends. For testing a cancel request that reaches the
/// server before the statement it is meant for, or after that statement has ended. Stops when
/// dropped.
///
/// Connect with [`HoldingRelay::connect_params`] (without TLS, so the relay can tell cancel
/// requests from sessions). For an early cancel request, [`hold`](HoldingRelay::hold) the
/// sessions, start a statement, and [`release`](HoldingRelay::release) them once the cancel
/// request was delivered. For a late one, [`hold_cancel_requests`](HoldingRelay::hold_cancel_requests),
/// cancel a statement, let it end, and
/// [`release_cancel_requests`](HoldingRelay::release_cancel_requests).
pub struct HoldingRelay {
    port: u16,
    holding: Arc<watch::Sender<bool>>,
    /// How many bytes from clients are being held back.
    held: watch::Receiver<usize>,
    holding_cancels: Arc<watch::Sender<bool>>,
    /// How many cancel requests are being held back.
    cancels_held: watch::Receiver<usize>,
    /// How many cancel requests the server has answered (by closing their connection).
    cancels: watch::Receiver<usize>,
    task: JoinHandle<()>,
}

/// The code of PostgreSQL's CancelRequest message, after its length.
const CANCEL_REQUEST_CODE: [u8; 4] = [0x04, 0xd2, 0x16, 0x2e];

impl HoldingRelay {
    /// Starts relaying to the server of `db` on a port of its own, on the current Tokio runtime.
    pub async fn start(db: &TestDatabase) -> Result<Self, Error> {
        let config = db.config();
        let host = match config.get_hosts().first() {
            Some(Host::Tcp(host)) => host.clone(),
            _ => return Err(Error::Relay("the server has no TCP host".to_owned())),
        };
        let port = config
            .get_ports()
            .first()
            .copied()
            .unwrap_or(CONTAINER_PORT);
        let upstream = (host, port);
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|err| Error::Relay(err.to_string()))?;
        let port = listener
            .local_addr()
            .map_err(|err| Error::Relay(err.to_string()))?
            .port();
        let holding = Arc::new(watch::Sender::new(false));
        let held = Arc::new(watch::Sender::new(0));
        let holding_cancels = Arc::new(watch::Sender::new(false));
        let cancels_held = Arc::new(watch::Sender::new(0));
        let cancels = Arc::new(watch::Sender::new(0));
        let relay = Relaying {
            upstream,
            holding: holding.clone(),
            held: held.clone(),
            holding_cancels: holding_cancels.clone(),
            cancels_held: cancels_held.clone(),
            cancels: cancels.clone(),
        };
        let task = tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let relay = relay.clone();
                // A failed relay only fails the connection it carried, which the test sees.
                tokio::spawn(async move { drop(relay.connection(client).await) });
            }
        });
        Ok(Self {
            port,
            holding,
            held: held.subscribe(),
            holding_cancels,
            cancels_held: cancels_held.subscribe(),
            cancels: cancels.subscribe(),
            task,
        })
    }

    /// Parameters for the relay's database through the relay, without TLS.
    pub fn connect_params(&self, db: &TestDatabase) -> ConnectParams {
        let mut params = db.connect_params();
        params.host = "127.0.0.1".to_owned();
        params.port = self.port;
        params.tls.mode = SslMode::Disable;
        params
    }

    /// Holds back everything clients send on their sessions from now on.
    pub fn hold(&self) {
        self.holding.send_replace(true);
    }

    /// Passes on what was held back, and everything after it.
    pub fn release(&self) {
        self.holding.send_replace(false);
    }

    /// Resolves once the relay holds back something a client sent.
    pub async fn holds_something(&self) {
        let mut held = self.held.clone();
        let _ = held.wait_for(|bytes| *bytes > 0).await;
    }

    /// Holds back the cancel requests clients send from now on: the server gets none of them,
    /// and their connections stay open, until [`release_cancel_requests`].
    ///
    /// [`release_cancel_requests`]: HoldingRelay::release_cancel_requests
    pub fn hold_cancel_requests(&self) {
        self.holding_cancels.send_replace(true);
    }

    /// Passes on the cancel requests that were held back, and every one after them.
    pub fn release_cancel_requests(&self) {
        self.holding_cancels.send_replace(false);
    }

    /// Resolves once the relay holds back `count` cancel requests.
    pub async fn holds_cancel_requests(&self, count: usize) {
        let mut held = self.cancels_held.clone();
        let _ = held.wait_for(|held| *held >= count).await;
    }

    /// Resolves once the server has answered `count` cancel requests through the relay. The
    /// server closes a cancel request's connection once it has signalled the server process.
    pub async fn cancel_requests_delivered(&self, count: usize) {
        let mut cancels = self.cancels.clone();
        let _ = cancels.wait_for(|delivered| *delivered >= count).await;
    }
}

impl Drop for HoldingRelay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// What a [`HoldingRelay`] shares with the connections it relays.
#[derive(Clone)]
struct Relaying {
    upstream: (String, u16),
    holding: Arc<watch::Sender<bool>>,
    held: Arc<watch::Sender<usize>>,
    holding_cancels: Arc<watch::Sender<bool>>,
    cancels_held: Arc<watch::Sender<usize>>,
    cancels: Arc<watch::Sender<usize>>,
}

impl Relaying {
    /// Relays one connection: a cancel request once the relay no longer holds cancel requests,
    /// a session with what the client sends held back while the relay holds.
    async fn connection(self, mut client: TcpStream) -> io::Result<()> {
        // Every message a client starts with is a length and a code.
        let mut start = [0; 8];
        client.read_exact(&mut start).await?;
        if start[4..] == CANCEL_REQUEST_CODE {
            return self.cancel_request(client, start).await;
        }
        let mut server = TcpStream::connect(self.upstream.clone()).await?;
        server.write_all(&start).await?;
        let (mut client_read, mut client_write) = client.into_split();
        let (mut server_read, mut server_write) = server.into_split();
        let upstream = async {
            let mut buffer = vec![0; 8192];
            loop {
                let read = client_read.read(&mut buffer).await?;
                if read == 0 {
                    return server_write.shutdown().await;
                }
                let mut holding = self.holding.subscribe();
                if *holding.borrow_and_update() {
                    self.held.send_modify(|bytes| *bytes += read);
                    let released = holding.wait_for(|holding| !holding).await.is_ok();
                    self.held.send_modify(|bytes| *bytes -= read);
                    if !released {
                        return Ok(());
                    }
                }
                server_write.write_all(&buffer[..read]).await?;
            }
        };
        let downstream = async {
            tokio::io::copy(&mut server_read, &mut client_write).await?;
            client_write.shutdown().await
        };
        tokio::try_join!(upstream, downstream).map(|_| ())
    }

    /// Relays a cancel request that starts with `start`, once the relay no longer holds cancel
    /// requests back. The server only learns of the request then.
    async fn cancel_request(self, mut client: TcpStream, start: [u8; 8]) -> io::Result<()> {
        let mut holding = self.holding_cancels.subscribe();
        if *holding.borrow_and_update() {
            self.cancels_held.send_modify(|held| *held += 1);
            let released = holding.wait_for(|holding| !holding).await.is_ok();
            self.cancels_held.send_modify(|held| *held -= 1);
            if !released {
                return Ok(());
            }
        }
        let mut server = TcpStream::connect(self.upstream.clone()).await?;
        server.write_all(&start).await?;
        tokio::io::copy_bidirectional(&mut client, &mut server).await?;
        self.cancels.send_modify(|delivered| *delivered += 1);
        Ok(())
    }
}

/// Certificate files made up for a TLS test server, in a temporary directory that is removed
/// when they are dropped.
pub struct TestCertificates {
    dir: tempfile::TempDir,
    ca_pem: String,
    server_cert_pem: String,
    server_key_pem: String,
}

/// The serial number of the TLS test server's certificate, which
/// [`TestCertificates::revoking_crl`] revokes.
const SERVER_SERIAL: u8 = 0x51;

impl TestCertificates {
    /// Makes up a certificate authority, a server certificate for [`TLS_SERVER_NAME`], a client
    /// certificate for [`CERT_USER`] and a revocation list, and writes them to a new temporary
    /// directory.
    pub fn create() -> Result<Self, Error> {
        let fail = |err: rcgen::Error| Error::Certificates(err.to_string());
        let dir = tempfile::tempdir().map_err(|err| Error::Certificates(err.to_string()))?;

        let (ca_pem, ca) = certificate_authority("Sextant test CA").map_err(fail)?;
        let (other_ca_pem, _) = certificate_authority("Sextant unrelated CA").map_err(fail)?;

        let server_key = KeyPair::generate().map_err(fail)?;
        let mut server = CertificateParams::new(vec![TLS_SERVER_NAME.to_owned()]).map_err(fail)?;
        server.serial_number = Some(SerialNumber::from(vec![SERVER_SERIAL]));
        server
            .distinguished_name
            .push(DnType::CommonName, TLS_SERVER_NAME);
        let server_cert = server.signed_by(&server_key, &ca).map_err(fail)?;

        let client_key = KeyPair::generate().map_err(fail)?;
        let mut client = CertificateParams::new(Vec::<String>::new()).map_err(fail)?;
        client
            .distinguished_name
            .push(DnType::CommonName, CERT_USER);
        let client_cert = client.signed_by(&client_key, &ca).map_err(fail)?;

        let crl = CertificateRevocationListParams {
            this_update: rcgen::date_time_ymd(2024, 1, 1),
            next_update: rcgen::date_time_ymd(2124, 1, 1),
            crl_number: SerialNumber::from(vec![0x01]),
            issuing_distribution_point: None,
            revoked_certs: vec![RevokedCertParams {
                serial_number: SerialNumber::from(vec![SERVER_SERIAL]),
                revocation_time: rcgen::date_time_ymd(2024, 1, 1),
                reason_code: Some(RevocationReason::KeyCompromise),
                invalidity_date: None,
            }],
            key_identifier_method: KeyIdMethod::Sha256,
        }
        .signed_by(&ca)
        .map_err(fail)?;

        let certificates = Self {
            dir,
            ca_pem,
            server_cert_pem: server_cert.pem(),
            server_key_pem: server_key.serialize_pem(),
        };
        for (name, contents) in [
            ("ca.crt", certificates.ca_pem.clone()),
            ("other-ca.crt", other_ca_pem),
            ("server.crt", certificates.server_cert_pem.clone()),
            ("client.crt", client_cert.pem()),
            ("client.key", client_key.serialize_pem()),
            ("revoked-server.crl", crl.pem().map_err(fail)?),
        ] {
            std::fs::write(certificates.dir.path().join(name), contents)
                .map_err(|err| Error::Certificates(err.to_string()))?;
        }
        Ok(certificates)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// The certificate authority that issued the server and client certificates.
    pub fn ca_cert(&self) -> PathBuf {
        self.path("ca.crt")
    }

    /// A certificate authority that issued neither certificate.
    pub fn other_ca_cert(&self) -> PathBuf {
        self.path("other-ca.crt")
    }

    /// The TLS test server's certificate, for [`TLS_SERVER_NAME`], issued by
    /// [`TestCertificates::ca_cert`].
    pub fn server_cert(&self) -> PathBuf {
        self.path("server.crt")
    }

    /// The client certificate of [`CERT_USER`].
    pub fn client_cert(&self) -> PathBuf {
        self.path("client.crt")
    }

    /// The private key of [`TestCertificates::client_cert`].
    pub fn client_key(&self) -> PathBuf {
        self.path("client.key")
    }

    /// A certificate revocation list, signed by [`TestCertificates::ca_cert`], that revokes the
    /// server's certificate.
    pub fn revoking_crl(&self) -> PathBuf {
        self.path("revoked-server.crl")
    }

    /// The directory holding the files, for tests that add files of their own.
    pub fn dir(&self) -> &Path {
        self.dir.path()
    }
}

/// A self-signed certificate authority: its PEM certificate, and the issuer to sign with.
fn certificate_authority(name: &str) -> Result<(String, Issuer<'static, KeyPair>), rcgen::Error> {
    let key = KeyPair::generate()?;
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.distinguished_name.push(DnType::CommonName, name);
    params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    let cert = params.self_signed(&key)?;
    Ok((cert.pem(), Issuer::new(params, key)))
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

    /// [`ConnectParams`] for this database as the server's superuser, with its password.
    pub fn connect_params(&self) -> ConnectParams {
        connect_params(&self.config)
    }

    /// Opens a connection to this database. Its I/O runs as a task on the current Tokio runtime.
    pub async fn connect(&self) -> Result<Client, Error> {
        connect(&self.config).await
    }

    /// Creates another fresh database on this database's server, for a test that needs two
    /// databases on one server. It lives as long as the server: keep `self` alive while it is
    /// used.
    pub async fn create_another(&self) -> Result<TestDatabase, Error> {
        create_database_on(&self.config).await
    }
}

/// Creates a new, empty database with a unique name on the server `config` connects to.
async fn create_database_on(config: &Config) -> Result<TestDatabase, Error> {
    let name = unique_database_name();
    let admin = connect(config).await?;
    // The name is generated from digits and underscores, so it needs no quoting.
    admin
        .batch_execute(&format!("CREATE DATABASE {name}"))
        .await?;
    let mut config = config.clone();
    config.dbname(&name);
    Ok(TestDatabase {
        config,
        name,
        _server: None,
    })
}

async fn connect(config: &Config) -> Result<Client, Error> {
    let (client, connection) = config.connect(NoTls).await?;
    // Errors on the connection also fail the client's next call, so the test sees them there.
    tokio::spawn(connection);
    Ok(client)
}

/// [`ConnectParams`] matching a configuration of the harness.
fn connect_params(config: &Config) -> ConnectParams {
    let host = match config.get_hosts().first() {
        Some(Host::Tcp(host)) => host.clone(),
        #[cfg(unix)]
        Some(Host::Unix(path)) => path.display().to_string(),
        None => TLS_SERVER_NAME.to_owned(),
    };
    let mut params = ConnectParams::new(
        host,
        config
            .get_ports()
            .first()
            .copied()
            .unwrap_or(CONTAINER_PORT),
        config.get_dbname().unwrap_or(ADMIN_DATABASE),
        config.get_user().unwrap_or(USER),
    );
    params.password = config
        .get_password()
        .map(|password| Secret::new(String::from_utf8_lossy(password)));
    // Never the developer's own certificate files.
    params.default_cert_dir = None;
    params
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
    fn log_lines_give_the_statements_and_who_ran_them() {
        let statement = |process_id, sql: &str| {
            LogLine::Statement(LoggedStatement {
                process_id,
                sql: sql.to_owned(),
            })
        };
        assert_eq!(
            parse_log_line("42|LOG:  statement: SELECT 1\n"),
            statement(42, "SELECT 1")
        );
        assert_eq!(
            parse_log_line("7|LOG:  execute s3: SELECT $1: x"),
            statement(7, "SELECT $1: x")
        );
        assert_eq!(
            parse_log_line("7|LOG:  execute <unnamed>: COMMIT"),
            statement(7, "COMMIT")
        );
        assert_eq!(parse_log_line("\tFROM t\n"), LogLine::Continued("FROM t"));
        for other in [
            "7|DETAIL:  parameters: $1 = '1'",
            "7|LOG:  execute without a colon",
            "7|LOG:  database system is ready to accept connections",
            "x|LOG:  statement: SELECT 1",
            "initdb: done",
        ] {
            assert_eq!(parse_log_line(other), LogLine::Other, "{other}");
        }
    }

    #[test]
    fn extra_settings_go_into_the_tls_servers_configuration() {
        let plain = tls_init_script("");
        assert!(plain.contains("ssl_ca_file = 'ca.crt'\nCONF\n"), "{plain}");
        assert!(!plain.contains("ssl_groups"));

        let post_quantum = tls_init_script(POST_QUANTUM_ONLY_CONF);
        assert!(
            post_quantum.contains("ssl_ca_file = 'ca.crt'\nssl_groups = 'X25519MLKEM768'\nCONF\n"),
            "{post_quantum}"
        );

        let no_common_cipher = tls_init_script(NO_COMMON_CIPHER_CONF);
        assert!(
            no_common_cipher.contains(
                "ssl_ca_file = 'ca.crt'\nssl_min_protocol_version = 'TLSv1.2'\n\
                 ssl_max_protocol_version = 'TLSv1.2'\nssl_ciphers = 'ECDHE-ECDSA-AES256-SHA'\n\
                 CONF\n"
            ),
            "{no_common_cipher}"
        );
    }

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
