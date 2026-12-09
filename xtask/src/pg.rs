//! The PostgreSQL server shared by every integration test of one run.
//!
//! Nextest runs each test in its own process, so a server started inside a test binary would be
//! one container per test. Instead xtask starts one container for the whole run and hands it to
//! the tests through environment variables; each test then creates its own database on it
//! (`sextant_pg::test_support`). The container is removed when the run ends, and on Ctrl-C.

use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::testcontainers::runners::SyncRunner;
use testcontainers_modules::testcontainers::{Container, ImageExt};

/// Keep in sync with `sextant_pg::test_support`.
const VERSION_VAR: &str = "SEXTANT_TEST_PG_VERSION";
const SERVER_URL_VAR: &str = "SEXTANT_TEST_PG_URL";
const USER: &str = "postgres";
const PASSWORD: &str = "sextant-test";
const DATABASE: &str = "postgres";
const CONTAINER_PORT: u16 = 5432;

/// A running server. Dropping it removes the container.
pub struct Server {
    _container: Container<Postgres>,
    major: u32,
    url: String,
}

impl Server {
    /// Starts the PostgreSQL version selected by `SEXTANT_TEST_PG_VERSION`, or the newest one in
    /// `.github/postgres-versions.json`, and waits until it accepts connections.
    pub fn start(root: &Path) -> Result<Self> {
        let major = version(root)?;
        println!("\nStarting PostgreSQL {major} for the integration tests...");
        let container = Postgres::default()
            .with_user(USER)
            .with_password(PASSWORD)
            .with_db_name(DATABASE)
            .with_tag(format!("{major}-alpine"))
            .start()
            .context(
                "could not start a PostgreSQL container. Is Docker or Podman running? \
                 See CONTRIBUTING.md, \"PostgreSQL integration tests\"",
            )?;
        let host = container.get_host()?;
        let port = container.get_host_port_ipv4(CONTAINER_PORT)?;
        let url = format!("postgresql://{USER}:{PASSWORD}@{host}:{port}/{DATABASE}");
        println!("PostgreSQL {major} is ready on {host}:{port}.");
        Ok(Self {
            _container: container,
            major,
            url,
        })
    }

    /// Points the tests run by `cmd` at this server.
    pub fn configure(&self, cmd: &mut Command) {
        cmd.env(VERSION_VAR, self.major.to_string())
            .env(SERVER_URL_VAR, &self.url);
    }
}

fn version(root: &Path) -> Result<u32> {
    if let Ok(requested) = std::env::var(VERSION_VAR) {
        let requested = requested.trim();
        if !requested.is_empty() {
            return parse_major(requested).with_context(|| {
                format!(
                    "invalid {VERSION_VAR} `{requested}`: expected a major version such as `17`"
                )
            });
        }
    }
    let path = root.join(".github/postgres-versions.json");
    let versions: Vec<String> = serde_json::from_str(
        &fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?,
    )
    .with_context(|| format!("parsing {}", path.display()))?;
    let mut newest = None;
    for v in &versions {
        let major = parse_major(v)
            .with_context(|| format!("{}: `{v}` is not a major version", path.display()))?;
        newest = newest.max(Some(major));
    }
    newest.with_context(|| format!("{} lists no versions", path.display()))
}

fn parse_major(version: &str) -> Option<u32> {
    let all_digits = !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit());
    version
        .parse()
        .ok()
        .filter(|&major| all_digits && major > 0)
}
