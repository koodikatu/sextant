//! Logging setup: where the log file lives, what is recorded, and what never is (ADR 0007).
//!
//! Library crates only use the `tracing` macros. This module installs the one subscriber that
//! writes them, plus everything gpui and other dependencies log through the `log` crate, to a
//! daily rotating file in the platform log directory. Writing happens on a background thread, so
//! logging never blocks the UI.

use std::any::Any;
use std::env;
use std::ffi::OsString;
use std::fs::DirBuilder;
use std::io;
use std::panic::Location;
use std::path::{Path, PathBuf};

use sextant_core::{APP_NAME, APP_VERSION};
use tracing::Subscriber;
use tracing::level_filters::LevelFilter;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::filter::{EnvFilter, FilterExt as _, Targets};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::writer::BoxMakeWriter;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{Layer, Registry};

/// The environment variable that overrides what is logged, in `tracing` filter syntax: a level
/// (`debug`) or per-target directives (`info,sextant_pg=trace`).
pub const FILTER_ENV: &str = "SEXTANT_LOG";

/// What is logged when [`FILTER_ENV`] is not set.
const DEFAULT_FILTER: &str = "info";

/// How many daily log files are kept. Older ones are deleted when the log rotates.
const MAX_LOG_FILES: usize = 7;

/// Dependencies that log SQL text or bound parameter values at `debug` and below. They are capped
/// at `info` whatever [`FILTER_ENV`] says, because query text and data must not be logged until
/// the user enables query logging (development rules §6).
const QUERY_LOGGING_TARGETS: [&str; 2] = ["tokio_postgres", "postgres_protocol"];

/// Keeps logging running. Hold it until the app exits: dropping it flushes the log file.
#[must_use = "dropping the guard stops writing the log file"]
pub struct Logging {
    _guard: Option<WorkerGuard>,
}

/// Installs the global subscriber and a panic hook that logs panics, then records the startup.
///
/// Problems with the log directory or with [`FILTER_ENV`] never stop the app: they fall back to
/// standard error or the default filter, and are logged as warnings.
pub fn init() -> Logging {
    let filter = env::var(FILTER_ENV).ok();
    let dir = log_dir(env::consts::OS, |key| env::var_os(key));
    let setup = Setup::new(filter.as_deref(), dir.as_deref());

    let installed = Registry::default()
        .with(layer(setup.writer, setup.filter))
        .try_init()
        .is_ok();
    if installed {
        log_panics();
    }
    log_startup(&setup.problems);
    Logging {
        _guard: setup.guard,
    }
}

/// The directory that holds the log files on `os` (a value of [`std::env::consts::OS`]), reading
/// environment variables through `var`.
///
/// macOS: `~/Library/Logs/Sextant`. Elsewhere, following the XDG base directory specification:
/// `$XDG_STATE_HOME/sextant`, or `~/.local/state/sextant` when that is unset or not absolute.
/// `None` when the home directory is unknown.
pub fn log_dir(os: &str, var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let absolute = |key: &str| {
        var(key)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    if os == "macos" {
        return absolute("HOME").map(|home| home.join("Library/Logs").join(APP_NAME));
    }
    absolute("XDG_STATE_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".local/state")))
        .map(|state| state.join(APP_NAME.to_lowercase()))
}

/// The pieces of the subscriber, resolved from the environment.
struct Setup {
    writer: BoxMakeWriter,
    /// Flushes the background writer of the log file when dropped.
    guard: Option<WorkerGuard>,
    filter: EnvFilter,
    /// Problems to report once logging works.
    problems: Vec<String>,
}

impl Setup {
    /// Resolves the filter from the value of [`FILTER_ENV`] and the writer from the log
    /// directory, falling back to defaults on errors.
    fn new(filter_spec: Option<&str>, dir: Option<&Path>) -> Self {
        let mut problems = Vec::new();
        let (filter, filter_problem) = env_filter(filter_spec);
        problems.extend(filter_problem);

        let appender = match dir {
            Some(dir) => file_appender(dir)
                .map_err(|err| format!("cannot write the log file in {}: {err}", dir.display())),
            None => Err(String::from(
                "cannot find the home directory for the log file",
            )),
        };
        let (writer, guard) = match appender {
            Ok(appender) => {
                let (writer, guard) = tracing_appender::non_blocking(appender);
                (BoxMakeWriter::new(writer), Some(guard))
            }
            Err(problem) => {
                problems.push(format!("{problem}; logging to standard error instead"));
                (BoxMakeWriter::new(io::stderr), None)
            }
        };
        Self {
            writer,
            guard,
            filter,
            problems,
        }
    }
}

/// Parses a [`FILTER_ENV`] value. An unset, empty or invalid value gives [`DEFAULT_FILTER`]; an
/// invalid one also gives the problem to report.
fn env_filter(spec: Option<&str>) -> (EnvFilter, Option<String>) {
    let default = || EnvFilter::new(DEFAULT_FILTER);
    match spec.map(str::trim).filter(|spec| !spec.is_empty()) {
        None => (default(), None),
        Some(spec) => match EnvFilter::builder().parse(spec) {
            Ok(filter) => (filter, None),
            Err(err) => (
                default(),
                Some(format!(
                    "ignoring {FILTER_ENV}={spec:?} ({err}); logging at {DEFAULT_FILTER}"
                )),
            ),
        },
    }
}

/// Opens the daily rotating log file in `dir`, creating the directory if needed. On Unix the
/// directory is private to the user.
fn file_appender(dir: &Path) -> Result<RollingFileAppender, String> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).map_err(|err| err.to_string())?;

    RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(APP_NAME.to_lowercase())
        .filename_suffix("log")
        .max_log_files(MAX_LOG_FILES)
        .build(dir)
        .map_err(|err| err.to_string())
}

/// The formatting layer: plain text without colors, filtered by `filter` and capped for the
/// dependencies that log queries.
fn layer<S, W>(writer: W, filter: EnvFilter) -> impl Layer<S>
where
    S: Subscriber + for<'span> LookupSpan<'span>,
    W: for<'w> MakeWriter<'w> + Send + Sync + 'static,
{
    let query_cap = QUERY_LOGGING_TARGETS.iter().fold(
        Targets::new().with_default(LevelFilter::TRACE),
        |targets, target| targets.with_target(*target, LevelFilter::INFO),
    );
    tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(writer)
        .with_filter(filter.and(query_cap))
}

/// Records which build is running, and the problems found while setting up logging.
fn log_startup(problems: &[String]) {
    tracing::info!(
        version = APP_VERSION,
        os = env::consts::OS,
        arch = env::consts::ARCH,
        "{APP_NAME} starting"
    );
    for problem in problems {
        tracing::warn!("{problem}");
    }
}

/// Logs every panic before the default hook reports it.
fn log_panics() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log_panic(info.location(), info.payload());
        previous(info);
    }));
}

fn log_panic(location: Option<&Location<'_>>, payload: &(dyn Any + Send)) {
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("(no message)");
    let location = location.map(ToString::to_string).unwrap_or_default();
    tracing::error!(target: "panic", %location, "panicked: {message}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::fs;
    use std::sync::{Arc, Mutex, PoisonError};

    use sextant_core::secret::{ConnectionString, Secret};
    use sextant_pg::connect::{ConnectParams, connection_attempt};

    /// Collects everything a test layer writes.
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl Captured {
        fn text(&self) -> String {
            let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            String::from_utf8_lossy(&bytes).into_owned()
        }
    }

    impl io::Write for Captured {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            bytes.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Runs `f` with the app's layer installed for this thread only, filtered by `spec`.
    fn capture(spec: Option<&str>, f: impl FnOnce()) -> String {
        let captured = Captured::default();
        let writer = captured.clone();
        let (filter, _) = env_filter(spec);
        let subscriber = Registry::default().with(layer(move || writer.clone(), filter));
        tracing::subscriber::with_default(subscriber, f);
        captured.text()
    }

    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), OsString::from(v)))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn macos_logs_go_to_library_logs() {
        let dir = log_dir("macos", vars(&[("HOME", "/Users/me")]));
        assert_eq!(dir, Some(PathBuf::from("/Users/me/Library/Logs/Sextant")));
        // XDG variables don't apply on macOS.
        let dir = log_dir(
            "macos",
            vars(&[("HOME", "/Users/me"), ("XDG_STATE_HOME", "/state")]),
        );
        assert_eq!(dir, Some(PathBuf::from("/Users/me/Library/Logs/Sextant")));
    }

    #[test]
    fn linux_logs_go_to_xdg_state_home() {
        let dir = log_dir(
            "linux",
            vars(&[("HOME", "/home/me"), ("XDG_STATE_HOME", "/var/state")]),
        );
        assert_eq!(dir, Some(PathBuf::from("/var/state/sextant")));
    }

    #[test]
    fn linux_falls_back_to_local_state_in_home() {
        let expected = Some(PathBuf::from("/home/me/.local/state/sextant"));
        assert_eq!(log_dir("linux", vars(&[("HOME", "/home/me")])), expected);
        // The XDG specification says relative paths are invalid and must be ignored.
        let relative = vars(&[("HOME", "/home/me"), ("XDG_STATE_HOME", "state")]);
        assert_eq!(log_dir("linux", relative), expected);
    }

    #[test]
    fn no_log_dir_without_an_absolute_home() {
        assert_eq!(log_dir("linux", vars(&[])), None);
        assert_eq!(log_dir("macos", vars(&[("HOME", "")])), None);
        assert_eq!(log_dir("linux", vars(&[("HOME", "relative")])), None);
    }

    #[test]
    fn default_level_is_info() {
        for spec in [None, Some(""), Some("  ")] {
            let (filter, problem) = env_filter(spec);
            assert_eq!(filter.to_string(), "info");
            assert_eq!(problem, None);
        }
        let log = capture(None, || {
            tracing::info!("shown");
            tracing::debug!("hidden");
        });
        assert!(log.contains("shown"), "{log}");
        assert!(!log.contains("hidden"), "{log}");
    }

    #[test]
    fn env_var_overrides_the_level() {
        let (_, problem) = env_filter(Some("debug,sextant_pg=trace"));
        assert_eq!(problem, None);
        let log = capture(Some("debug"), || tracing::debug!("detail"));
        assert!(log.contains("DEBUG"), "{log}");
        assert!(log.contains("detail"), "{log}");
        let log = capture(Some("warn"), || tracing::info!("chatter"));
        assert_eq!(log, "");
    }

    #[test]
    fn sextant_directive_covers_every_sextant_crate() {
        // The value CONTRIBUTING.md recommends for bug reports.
        let log = capture(Some("info,sextant=debug"), || {
            tracing::debug!(target: "sextant_ui::theme", "ui detail");
            tracing::debug!(target: "sextant_pg::connect", "pg detail");
            tracing::debug!(target: "wgpu_hal::vulkan", "gpu detail");
            tracing::info!(target: "wgpu_hal::vulkan", "gpu summary");
        });
        assert!(log.contains("ui detail"), "{log}");
        assert!(log.contains("pg detail"), "{log}");
        assert!(!log.contains("gpu detail"), "{log}");
        assert!(log.contains("gpu summary"), "{log}");
    }

    #[test]
    fn invalid_env_var_falls_back_to_info_and_says_why() {
        let (filter, problem) = env_filter(Some("loud=very"));
        assert_eq!(filter.to_string(), "info");
        let problem = problem.unwrap_or_default();
        assert!(
            problem.starts_with("ignoring SEXTANT_LOG=\"loud=very\""),
            "{problem}"
        );
    }

    #[test]
    fn query_logging_dependencies_are_capped_at_info() {
        let log = capture(Some("trace"), || {
            tracing::debug!(target: "tokio_postgres::query", "executing SELECT secret_column");
            tracing::trace!(target: "postgres_protocol::message", "bind values");
            tracing::info!(target: "tokio_postgres::connection", "connection closed");
            tracing::trace!(target: "sextant_ui", "our own trace");
        });
        assert!(!log.contains("secret_column"), "{log}");
        assert!(!log.contains("bind values"), "{log}");
        assert!(log.contains("connection closed"), "{log}");
        assert!(log.contains("our own trace"), "{log}");
    }

    #[test]
    fn connection_attempt_logs_no_password_at_any_level() {
        let password = "correct-horse-battery-staple";
        let params = ConnectParams {
            host: "db.test".into(),
            port: 5432,
            database: "shop".into(),
            user: "app".into(),
            password: Some(Secret::new(password)),
        };
        let uri = ConnectionString::new(format!("postgresql://app:{password}@db.test/shop"));
        let log = capture(Some("trace"), || {
            let span = connection_attempt(&params);
            let _entered = span.enter();
            tracing::error!(%uri, ?uri, ?params, "connection failed");
        });
        assert!(log.contains("opening a connection"), "{log}");
        assert!(log.contains("connection failed"), "{log}");
        assert!(log.contains("postgresql://app:***@db.test/shop"), "{log}");
        assert!(!log.contains(password), "{log}");
    }

    #[test]
    fn output_is_plain_text_with_level_and_target() {
        let log = capture(None, || tracing::warn!(target: "sextant_ui", "careful"));
        assert!(!log.contains('\u{1b}'), "colors in {log:?}");
        assert!(log.contains(" WARN sextant_ui: careful"), "{log}");
    }

    #[test]
    fn panics_are_logged_with_message_and_location() {
        let location = Location::caller();
        let log = capture(None, || {
            log_panic(Some(location), &"static message");
            log_panic(None, &String::from("owned message"));
            log_panic(None, &42_u8);
        });
        assert!(
            log.contains("ERROR panic: panicked: static message"),
            "{log}"
        );
        assert!(log.contains(&format!("location={location}")), "{log}");
        assert!(log.contains("panicked: owned message"), "{log}");
        assert!(log.contains("panicked: (no message)"), "{log}");
    }

    #[test]
    fn startup_records_version_and_problems() {
        let log = capture(None, || log_startup(&["something is off".into()]));
        assert!(log.contains("Sextant starting"), "{log}");
        assert!(log.contains(&format!("version=\"{APP_VERSION}\"")), "{log}");
        assert!(log.contains(" WARN "), "{log}");
        assert!(log.contains("something is off"), "{log}");
    }

    #[test]
    fn setup_writes_a_rotating_log_file_in_the_log_dir() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("state/sextant");
        let setup = Setup::new(None, Some(&dir));
        assert!(setup.problems.is_empty(), "{:?}", setup.problems);

        let subscriber = Registry::default().with(layer(setup.writer, setup.filter));
        tracing::subscriber::with_default(subscriber, || tracing::info!("into the file"));
        // Dropping the guard flushes the background writer.
        drop(setup.guard);

        let files: Vec<PathBuf> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1, "{files:?}");
        let name = files[0].file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("sextant.") && name.ends_with(".log"),
            "{name}"
        );
        let content = fs::read_to_string(&files[0]).unwrap();
        assert!(content.contains("into the file"), "{content}");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    #[test]
    fn setup_falls_back_to_stderr_when_the_log_dir_is_unusable() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("not-a-dir");
        fs::write(&file, "").unwrap();
        let setup = Setup::new(Some("debug"), Some(&file.join("sextant")));
        assert!(setup.guard.is_none());
        assert_eq!(setup.filter.to_string(), "debug");
        assert_eq!(setup.problems.len(), 1, "{:?}", setup.problems);
        assert!(
            setup.problems[0].contains("logging to standard error instead"),
            "{:?}",
            setup.problems
        );
    }

    #[test]
    fn setup_without_home_reports_both_problems() {
        let setup = Setup::new(Some("((("), None);
        assert!(setup.guard.is_none());
        assert_eq!(setup.problems.len(), 2, "{:?}", setup.problems);
        assert!(setup.problems[0].contains(FILTER_ENV));
        assert!(setup.problems[1].contains("home directory"));
    }
}
