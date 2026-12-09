//! Connection parameters: what one connection attempt needs, and the logging of the attempt.
//!
//! [`ConnectParams`] is built from a saved [`ConnectionProfile`] and the password, which lives
//! apart from the profile (ADR 0008). The libpq options a profile may carry are checked here,
//! once, so a connection attempt never fails on a setting that could have been reported up
//! front. Every connection attempt runs inside the span from [`connection_attempt`], so its log
//! lines can be told apart, and nothing it logs can contain the password.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use sextant_core::APP_NAME;
use sextant_core::connection::{ConnectionProfile, DEFAULT_PORT, TlsSettings};
use sextant_core::secret::Secret;

/// How long a connection attempt may take, unless the profile sets `connect_timeout`.
///
/// libpq waits forever by default. A desktop client should say that a server does not answer
/// rather than spin indefinitely, and ten seconds is long enough for a slow VPN.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// The shortest `connect_timeout` libpq accepts; shorter values are raised to it.
const MIN_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// libpq options a profile may carry in [`ConnectionProfile::options`], and that Sextant
/// understands. Any other option is refused with [`ConfigError::UnsupportedOption`] rather than
/// silently ignored, so a setting the user relies on never goes missing unnoticed.
pub const SUPPORTED_OPTIONS: [&str; 11] = [
    "application_name",
    "fallback_application_name",
    "connect_timeout",
    "options",
    "keepalives",
    "keepalives_idle",
    "keepalives_interval",
    "keepalives_count",
    "target_session_attrs",
    "gssencmode",
    "channel_binding",
];

/// A profile setting that can't be used to connect.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ConfigError {
    /// An option Sextant does not support (see [`SUPPORTED_OPTIONS`]).
    #[error("the connection option `{0}` is not supported")]
    UnsupportedOption(String),
    /// An option with a value it can't take.
    #[error("`{value}` is not a valid value for the connection option `{option}`")]
    InvalidValue {
        /// The option's name.
        option: String,
        /// The value that was given.
        value: String,
    },
    /// No user name was given, and the operating system user name is unknown.
    #[error("no user name to log in with")]
    NoUser,
}

/// Which server a connection must end up on, when a host name resolves to several servers
/// (libpq's `target_session_attrs`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TargetSession {
    /// Any server. libpq's default.
    #[default]
    Any,
    /// A server that accepts writes: the primary.
    ReadWrite,
    /// A server in read-only mode, such as a standby.
    ReadOnly,
}

/// Whether a SCRAM password login is bound to the TLS session it runs on (libpq's
/// `channel_binding`), so a man in the middle can't relay it to the server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChannelBinding {
    /// Never bind the login to the session.
    Disable,
    /// Bind the login when the session is encrypted and the server offers it
    /// (`SCRAM-SHA-256-PLUS`). libpq's default.
    #[default]
    Prefer,
    /// Only log in with channel binding: a connection without TLS, or a server that logs in
    /// without `SCRAM-SHA-256-PLUS`, fails with
    /// [`ConnectError::ChannelBinding`](crate::ConnectError::ChannelBinding).
    Require,
}

/// TCP keepalive settings, which let the operating system notice a server that disappeared
/// without closing the connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keepalives {
    /// Whether keepalives are sent at all (libpq's `keepalives`).
    pub enabled: bool,
    /// Idle time before the first probe (`keepalives_idle`).
    pub idle: Duration,
    /// Time between probes (`keepalives_interval`).
    pub interval: Duration,
    /// Unanswered probes before the connection counts as dead (`keepalives_count`).
    pub retries: u32,
}

impl Default for Keepalives {
    /// On, and a lost server is noticed about a minute and a half after the connection went
    /// idle: much sooner than the operating system's defaults of two hours or more.
    fn default() -> Self {
        Self {
            enabled: true,
            idle: Duration::from_secs(60),
            interval: Duration::from_secs(10),
            retries: 3,
        }
    }
}

/// Where to connect and as whom: one fully resolved connection attempt.
///
/// Its `Debug` output hides the password (see [`Secret`]), so the whole value can be logged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectParams {
    /// Server host name or IP address, or a Unix socket directory (a path starting with `/`).
    pub host: String,
    /// Server port.
    pub port: u16,
    /// Database to connect to. Empty means the server's default: the same as the user name.
    pub database: String,
    /// Role to log in as. Empty means the operating system user name, as in libpq.
    pub user: String,
    /// The password, when the server asks for one.
    pub password: Option<Secret>,
    /// The `sslmode` and certificate files.
    pub tls: TlsSettings,
    /// Where libpq's default certificate files are looked for when [`ConnectParams::tls`]
    /// names none: `root.crt`, `root.crl`, `postgresql.crt` and `postgresql.key`. `None` uses no
    /// default files.
    pub default_cert_dir: Option<PathBuf>,
    /// How long a connection attempt may take. `None` waits as long as the operating system
    /// lets it.
    pub connect_timeout: Option<Duration>,
    /// The `application_name` the server shows for the connection. `None` means
    /// [`APP_NAME`].
    pub application_name: Option<String>,
    /// Command-line options for the server process, such as `-c search_path=app`
    /// (libpq's `options`).
    pub server_options: Option<String>,
    /// TCP keepalive settings.
    pub keepalives: Keepalives,
    /// Which kind of server the connection must end up on.
    pub target_session: TargetSession,
    /// Whether the password login is bound to the TLS session.
    pub channel_binding: ChannelBinding,
    /// Whether the user's session starts with `default_transaction_read_only` on, so the server
    /// refuses writes. The metadata session always does.
    pub read_only: bool,
}

impl ConnectParams {
    /// Parameters for `user` on `database` at `host:port`, with no password and defaults for
    /// everything else: `sslmode=prefer`, libpq's default certificate directory
    /// (`~/.postgresql`), [`DEFAULT_CONNECT_TIMEOUT`], keepalives on.
    pub fn new(
        host: impl Into<String>,
        port: u16,
        database: impl Into<String>,
        user: impl Into<String>,
    ) -> Self {
        Self {
            host: host.into(),
            port,
            database: database.into(),
            user: user.into(),
            password: None,
            tls: TlsSettings::default(),
            default_cert_dir: std::env::home_dir().map(|home| home.join(".postgresql")),
            connect_timeout: Some(DEFAULT_CONNECT_TIMEOUT),
            application_name: None,
            server_options: None,
            keepalives: Keepalives::default(),
            target_session: TargetSession::Any,
            channel_binding: ChannelBinding::Prefer,
            read_only: false,
        }
    }

    /// The parameters for connecting with a saved profile and its password.
    ///
    /// Checks the profile's extra libpq options: an option Sextant doesn't support, or a value
    /// an option can't take, is an error.
    pub fn from_profile(
        profile: &ConnectionProfile,
        password: Option<Secret>,
    ) -> Result<Self, ConfigError> {
        let port = if profile.port == 0 {
            DEFAULT_PORT
        } else {
            profile.port
        };
        let mut params = Self::new(&profile.host, port, &profile.database, &profile.user);
        params.password = password;
        params.tls = profile.tls.clone();
        params.read_only = profile.read_only;
        apply_options(&mut params, &profile.options)?;
        Ok(params)
    }

    /// The role to log in as: [`ConnectParams::user`], or when that is empty the operating
    /// system user name, read through `var` from `USER` or `LOGNAME` like libpq does.
    pub(crate) fn resolved_user(
        &self,
        var: impl Fn(&str) -> Option<String>,
    ) -> Result<String, ConfigError> {
        if !self.user.is_empty() {
            return Ok(self.user.clone());
        }
        ["USER", "LOGNAME", "USERNAME"]
            .into_iter()
            .filter_map(var)
            .find(|name| !name.trim().is_empty())
            .ok_or(ConfigError::NoUser)
    }

    /// The application name the server shows for the user's session.
    pub(crate) fn effective_application_name(&self) -> &str {
        self.application_name.as_deref().unwrap_or(APP_NAME)
    }
}

/// Applies a profile's extra libpq options to `params`.
fn apply_options(
    params: &mut ConnectParams,
    options: &BTreeMap<String, String>,
) -> Result<(), ConfigError> {
    let mut fallback_name = None;
    for (name, value) in options {
        let invalid = || ConfigError::InvalidValue {
            option: name.clone(),
            value: value.clone(),
        };
        match name.as_str() {
            "application_name" => params.application_name = Some(value.clone()),
            "fallback_application_name" => fallback_name = Some(value.clone()),
            "connect_timeout" => {
                params.connect_timeout = parse_connect_timeout(value).ok_or_else(invalid)?
            }
            "options" => {
                params.server_options = Some(value.clone()).filter(|v| !v.trim().is_empty())
            }
            "keepalives" => {
                params.keepalives.enabled = match value.trim() {
                    "1" => true,
                    "0" => false,
                    _ => return Err(invalid()),
                };
            }
            "keepalives_idle" => {
                params.keepalives.idle = parse_seconds(value).ok_or_else(invalid)?
            }
            "keepalives_interval" => {
                params.keepalives.interval = parse_seconds(value).ok_or_else(invalid)?;
            }
            "keepalives_count" => {
                params.keepalives.retries = value.trim().parse().map_err(|_| invalid())?;
            }
            "target_session_attrs" => {
                params.target_session = match value.trim() {
                    "any" => TargetSession::Any,
                    "read-write" => TargetSession::ReadWrite,
                    "read-only" => TargetSession::ReadOnly,
                    _ => return Err(invalid()),
                };
            }
            // Sextant never uses GSSAPI encryption, which is what libpq does for these values
            // when no Kerberos credentials are around. `require` could never be met.
            "gssencmode" => {
                if !matches!(value.trim(), "disable" | "allow" | "prefer") {
                    return Err(invalid());
                }
            }
            "channel_binding" => {
                params.channel_binding = match value.trim() {
                    "disable" => ChannelBinding::Disable,
                    "prefer" => ChannelBinding::Prefer,
                    "require" => ChannelBinding::Require,
                    _ => return Err(invalid()),
                };
            }
            _ => return Err(ConfigError::UnsupportedOption(name.clone())),
        }
    }
    if params.application_name.is_none() {
        params.application_name = fallback_name;
    }
    Ok(())
}

/// libpq's `connect_timeout`: whole seconds; zero or negative waits forever; values from 1 are
/// raised to two seconds.
fn parse_connect_timeout(value: &str) -> Option<Option<Duration>> {
    let seconds: i64 = value.trim().parse().ok()?;
    let seconds = u64::try_from(seconds).ok().filter(|&s| s > 0);
    Some(seconds.map(|s| Duration::from_secs(s).max(MIN_CONNECT_TIMEOUT)))
}

/// A whole, non-negative number of seconds.
fn parse_seconds(value: &str) -> Option<Duration> {
    value.trim().parse().ok().map(Duration::from_secs)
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
        let mut params = ConnectParams::new("db.test", 5432, "shop", "app");
        params.password = Some(Secret::new("correct-horse-battery-staple"));
        params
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

    fn profile(options: &[(&str, &str)]) -> ConnectionProfile {
        let mut profile = ConnectionProfile::new("Shop", "db.test");
        profile.database = "shop".into();
        profile.user = "app".into();
        profile.options = options
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        profile
    }

    fn from_options(options: &[(&str, &str)]) -> Result<ConnectParams, ConfigError> {
        ConnectParams::from_profile(&profile(options), None)
    }

    #[test]
    fn from_profile_copies_the_profile_and_password() {
        let mut profile = profile(&[]);
        profile.port = 6543;
        profile.tls.mode = sextant_core::connection::SslMode::VerifyFull;
        profile.tls.root_cert = Some("/certs/ca.pem".into());
        let params = ConnectParams::from_profile(&profile, Some(Secret::new("pw"))).unwrap();
        assert_eq!(params.host, "db.test");
        assert_eq!(params.port, 6543);
        assert_eq!(params.database, "shop");
        assert_eq!(params.user, "app");
        assert_eq!(params.password, Some(Secret::new("pw")));
        assert_eq!(params.tls, profile.tls);
        assert_eq!(params.connect_timeout, Some(DEFAULT_CONNECT_TIMEOUT));
        assert_eq!(params.keepalives, Keepalives::default());
        assert_eq!(params.target_session, TargetSession::Any);
        assert_eq!(params.effective_application_name(), APP_NAME);
        assert!(!params.read_only);

        profile.port = 0;
        profile.read_only = true;
        let params = ConnectParams::from_profile(&profile, None).unwrap();
        assert_eq!(params.port, DEFAULT_PORT);
        assert!(params.read_only);
        assert_eq!(params.password, None);
    }

    #[test]
    fn supported_options_are_applied() {
        let params = from_options(&[
            ("application_name", "nightly report"),
            ("connect_timeout", "30"),
            ("options", "-c search_path=app"),
            ("keepalives", "0"),
            ("keepalives_idle", "5"),
            ("keepalives_interval", "2"),
            ("keepalives_count", "7"),
            ("target_session_attrs", "read-write"),
            ("gssencmode", "disable"),
            ("channel_binding", "prefer"),
        ])
        .unwrap();
        assert_eq!(params.effective_application_name(), "nightly report");
        assert_eq!(params.connect_timeout, Some(Duration::from_secs(30)));
        assert_eq!(params.server_options.as_deref(), Some("-c search_path=app"));
        assert_eq!(
            params.keepalives,
            Keepalives {
                enabled: false,
                idle: Duration::from_secs(5),
                interval: Duration::from_secs(2),
                retries: 7,
            }
        );
        assert_eq!(params.target_session, TargetSession::ReadWrite);
        assert_eq!(params.channel_binding, ChannelBinding::Prefer);

        let params =
            from_options(&[("target_session_attrs", "read-only"), ("keepalives", "1")]).unwrap();
        assert_eq!(params.target_session, TargetSession::ReadOnly);
        assert!(params.keepalives.enabled);
        let params = from_options(&[("target_session_attrs", "any"), ("options", "  ")]).unwrap();
        assert_eq!(params.target_session, TargetSession::Any);
        assert_eq!(params.server_options, None);
    }

    #[test]
    fn channel_binding_takes_libpqs_values() {
        assert_eq!(
            from_options(&[]).unwrap().channel_binding,
            ChannelBinding::Prefer
        );
        for (value, expected) in [
            ("disable", ChannelBinding::Disable),
            ("prefer", ChannelBinding::Prefer),
            (" require ", ChannelBinding::Require),
        ] {
            let params = from_options(&[("channel_binding", value)]).unwrap();
            assert_eq!(params.channel_binding, expected, "{value}");
        }
    }

    #[test]
    fn fallback_application_name_applies_only_without_one() {
        let params = from_options(&[("fallback_application_name", "psql")]).unwrap();
        assert_eq!(params.effective_application_name(), "psql");
        let params = from_options(&[
            ("fallback_application_name", "psql"),
            ("application_name", "mine"),
        ])
        .unwrap();
        assert_eq!(params.effective_application_name(), "mine");
    }

    #[test]
    fn connect_timeout_follows_libpq() {
        for (value, expected) in [
            ("0", None),
            ("-3", None),
            ("1", Some(MIN_CONNECT_TIMEOUT)),
            ("2", Some(Duration::from_secs(2))),
            (" 45 ", Some(Duration::from_secs(45))),
        ] {
            let params = from_options(&[("connect_timeout", value)]).unwrap();
            assert_eq!(params.connect_timeout, expected, "{value}");
        }
    }

    #[test]
    fn invalid_values_are_refused_with_the_option_named() {
        for (option, value) in [
            ("connect_timeout", "soon"),
            ("keepalives", "yes"),
            ("keepalives_idle", "-1"),
            ("keepalives_interval", "1.5"),
            ("keepalives_count", "many"),
            ("target_session_attrs", "primary"),
            ("gssencmode", "require"),
            ("channel_binding", "always"),
        ] {
            let err = from_options(&[(option, value)]).unwrap_err();
            assert_eq!(
                err,
                ConfigError::InvalidValue {
                    option: option.to_owned(),
                    value: value.to_owned(),
                }
            );
            assert!(err.to_string().contains(option), "{err}");
        }
    }

    #[test]
    fn unsupported_options_are_refused() {
        for option in ["sslnegotiation", "service", "replication", "krbsrvname"] {
            let err = from_options(&[(option, "x")]).unwrap_err();
            assert_eq!(err, ConfigError::UnsupportedOption(option.to_owned()));
            assert!(err.to_string().contains(option));
        }
    }

    #[test]
    fn an_empty_user_means_the_operating_system_user() {
        let mut params = ConnectParams::new("db.test", 5432, "", "");
        let env = |vars: &'static [(&'static str, &'static str)]| {
            move |key: &str| {
                vars.iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        assert_eq!(
            params.resolved_user(env(&[("USER", "alice")])).unwrap(),
            "alice"
        );
        assert_eq!(
            params
                .resolved_user(env(&[("USER", " "), ("LOGNAME", "bob")]))
                .unwrap(),
            "bob"
        );
        assert_eq!(params.resolved_user(env(&[])), Err(ConfigError::NoUser));
        params.user = "carol".into();
        assert_eq!(
            params.resolved_user(env(&[("USER", "alice")])).unwrap(),
            "carol"
        );
    }

    proptest::proptest! {
        #[test]
        fn any_whole_number_is_a_connect_timeout(seconds in proptest::num::i64::ANY) {
            let params = from_options(&[("connect_timeout", &seconds.to_string())]).unwrap();
            match params.connect_timeout {
                None => proptest::prop_assert!(seconds <= 0),
                Some(timeout) => {
                    proptest::prop_assert!(seconds > 0);
                    proptest::prop_assert!(timeout >= MIN_CONNECT_TIMEOUT);
                    proptest::prop_assert!(timeout.as_secs() >= seconds.unsigned_abs().min(2));
                }
            }
        }

        #[test]
        fn unknown_options_are_always_refused(name in "[a-z_]{1,24}", value in ".*") {
            proptest::prop_assume!(!SUPPORTED_OPTIONS.contains(&name.as_str()));
            let err = from_options(&[(&name, &value)]).unwrap_err();
            proptest::prop_assert_eq!(err, ConfigError::UnsupportedOption(name));
        }
    }
}
