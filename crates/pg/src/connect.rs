//! Connection parameters and the logging of connection attempts.
//!
//! The connection layer itself (TLS, sessions, cancellation) builds on this module. Every
//! connection attempt runs inside the span from [`connection_attempt`], so its log lines can be
//! told apart, and nothing it logs can contain the password.

use sextant_core::secret::Secret;

/// Where to connect and as whom: one fully resolved connection attempt.
///
/// Its `Debug` output hides the password (see [`Secret`]), so the whole value can be logged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectParams {
    /// Server host name or IP address, or a Unix socket directory.
    pub host: String,
    /// Server port.
    pub port: u16,
    /// Database to connect to.
    pub database: String,
    /// Role to log in as.
    pub user: String,
    /// The password, when the server asks for one.
    pub password: Option<Secret>,
}

/// Starts the log span of one connection attempt and records that it started.
///
/// At `info`, the log only says that a connection is being opened. The host, database and user
/// are recorded at `debug`, since bug reports are shared publicly. The password never is.
/// Enter the returned span for the duration of the attempt.
pub fn connection_attempt(params: &ConnectParams) -> tracing::Span {
    let span = tracing::info_span!("connect", port = params.port);
    span.in_scope(|| {
        tracing::info!(password = params.password.is_some(), "opening a connection");
        tracing::debug!(?params, "connection parameters");
    });
    span
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::sync::{Arc, Mutex, PoisonError};
    use tracing::level_filters::LevelFilter;

    /// Collects everything a test subscriber writes.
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

    fn capture(level: LevelFilter, f: impl FnOnce()) -> String {
        let captured = Captured::default();
        let writer = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(level)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, f);
        captured.text()
    }

    fn params() -> ConnectParams {
        ConnectParams {
            host: "db.test".into(),
            port: 5432,
            database: "shop".into(),
            user: "app".into(),
            password: Some(Secret::new("correct-horse-battery-staple")),
        }
    }

    #[test]
    fn connection_attempt_never_logs_the_password() {
        let log = capture(LevelFilter::TRACE, || {
            let span = connection_attempt(&params());
            let _entered = span.enter();
            tracing::error!(?span, "attempt failed");
        });
        assert!(log.contains("opening a connection"), "{log}");
        assert!(log.contains("password=true"), "{log}");
        assert!(log.contains(r#"host: "db.test""#), "{log}");
        assert!(log.contains("Secret(***)"), "{log}");
        assert!(!log.contains("correct-horse-battery-staple"), "{log}");
    }

    #[test]
    fn info_level_omits_host_database_and_user() {
        let log = capture(LevelFilter::INFO, || {
            let _span = connection_attempt(&params());
        });
        assert!(log.contains("connect{port=5432}"), "{log}");
        assert!(log.contains("opening a connection"), "{log}");
        for detail in ["db.test", "shop", "app", "correct-horse-battery-staple"] {
            assert!(!log.contains(detail), "`{detail}` in {log}");
        }
    }

    #[test]
    fn attempt_without_password_says_so() {
        let mut params = params();
        params.password = None;
        let log = capture(LevelFilter::INFO, || {
            let _span = connection_attempt(&params);
        });
        assert!(log.contains("password=false"), "{log}");
    }
}
