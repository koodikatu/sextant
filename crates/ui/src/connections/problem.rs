//! Why a connection attempt failed, said in plain words: what went wrong, what to fix, and what
//! the server said.

use gpui_kit::{App, SharedString};
use sextant_core::connection::ConnectionProfile;
use sextant_pg::{ConnectError, ConnectProblem, ServerError};

use crate::t;

/// A failed connection attempt, kept for showing to the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionFailure {
    problem: ConnectProblem,
    server: Option<Box<ServerError>>,
    /// The error as the connection layer describes it, for problems the server didn't report.
    detail: Option<String>,
}

impl ConnectionFailure {
    /// The failure for a connection error.
    pub fn from_error(err: &ConnectError) -> Self {
        let server = err.server_error().cloned().map(Box::new);
        let detail = match err.problem() {
            ConnectProblem::InvalidSettings
            | ConnectProblem::TlsCertificate
            | ConnectProblem::TlsFile
            | ConnectProblem::TlsHandshake
            | ConnectProblem::ChannelBinding
            | ConnectProblem::Unreachable
            | ConnectProblem::Protocol => Some(err.to_string()),
            _ => None,
        };
        Self {
            problem: err.problem(),
            server,
            detail,
        }
    }

    /// The failure when the connection layer could not be started at all.
    pub fn no_runtime(detail: String) -> Self {
        Self {
            problem: ConnectProblem::RuntimeStopped,
            server: None,
            detail: Some(detail),
        }
    }

    /// What went wrong.
    pub fn problem(&self) -> ConnectProblem {
        self.problem
    }

    /// The server's error, when the server reported one.
    pub fn server(&self) -> Option<&ServerError> {
        self.server.as_deref()
    }

    /// The error as the connection layer describes it, when the server didn't report it.
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    /// Whether the attempt was canceled rather than failed.
    pub fn is_canceled(&self) -> bool {
        self.problem == ConnectProblem::Canceled
    }

    /// What went wrong, in one short sentence.
    pub fn title(&self, profile: &ConnectionProfile, cx: &App) -> SharedString {
        let host = profile.host.as_str();
        let port = profile.port.to_string();
        let database = database_name(profile);
        match self.problem {
            ConnectProblem::InvalidSettings => t!(cx, "connection-problem-invalid-settings"),
            ConnectProblem::PasswordRequired => t!(cx, "connection-problem-password-required"),
            ConnectProblem::WrongPassword => t!(cx, "connection-problem-wrong-password"),
            ConnectProblem::LoginRejected => t!(cx, "connection-problem-login-rejected"),
            ConnectProblem::UnknownHost => t!(cx, "connection-problem-unknown-host", host = host),
            ConnectProblem::ConnectionRefused => t!(
                cx,
                "connection-problem-connection-refused",
                host = host,
                port = port
            ),
            ConnectProblem::Unreachable => t!(cx, "connection-problem-unreachable", host = host),
            ConnectProblem::Timeout => t!(cx, "connection-problem-timeout"),
            ConnectProblem::TlsNotSupported => t!(cx, "connection-problem-tls-not-supported"),
            ConnectProblem::TlsCertificate => t!(cx, "connection-problem-tls-certificate"),
            ConnectProblem::TlsFile => t!(cx, "connection-problem-tls-file"),
            ConnectProblem::TlsHandshake => t!(cx, "connection-problem-tls-handshake"),
            ConnectProblem::ChannelBinding => t!(cx, "connection-problem-channel-binding"),
            ConnectProblem::UnknownDatabase => t!(
                cx,
                "connection-problem-unknown-database",
                database = database
            ),
            ConnectProblem::TooManyConnections => {
                t!(cx, "connection-problem-too-many-connections")
            }
            ConnectProblem::ServerUnavailable => t!(cx, "connection-problem-server-unavailable"),
            ConnectProblem::ServerRefused => t!(cx, "connection-problem-server-refused"),
            ConnectProblem::Protocol => t!(cx, "connection-problem-protocol"),
            ConnectProblem::Canceled => t!(cx, "connection-problem-canceled"),
            _ => t!(cx, "connection-problem-runtime-stopped"),
        }
    }

    /// What to do about it. `None` for a canceled attempt.
    pub fn fix(&self, profile: &ConnectionProfile, cx: &App) -> Option<SharedString> {
        let host = profile.host.as_str();
        let port = profile.port.to_string();
        let user = user_name(profile);
        let database = database_name(profile);
        let sslmode = profile.tls.mode.as_str();
        let fix = match self.problem {
            ConnectProblem::InvalidSettings => t!(cx, "connection-fix-invalid-settings"),
            ConnectProblem::PasswordRequired => {
                t!(cx, "connection-fix-password-required", user = user)
            }
            ConnectProblem::WrongPassword => t!(cx, "connection-fix-wrong-password", user = user),
            ConnectProblem::LoginRejected => t!(
                cx,
                "connection-fix-login-rejected",
                user = user,
                database = database
            ),
            ConnectProblem::UnknownHost => t!(cx, "connection-fix-unknown-host"),
            ConnectProblem::ConnectionRefused => t!(cx, "connection-fix-connection-refused"),
            ConnectProblem::Unreachable => t!(cx, "connection-fix-unreachable"),
            ConnectProblem::Timeout => t!(cx, "connection-fix-timeout", host = host, port = port),
            ConnectProblem::TlsNotSupported => {
                t!(cx, "connection-fix-tls-not-supported", sslmode = sslmode)
            }
            ConnectProblem::TlsCertificate => t!(cx, "connection-fix-tls-certificate"),
            ConnectProblem::TlsFile => t!(cx, "connection-fix-tls-file"),
            ConnectProblem::TlsHandshake => t!(cx, "connection-fix-tls-handshake"),
            ConnectProblem::ChannelBinding => t!(cx, "connection-fix-channel-binding"),
            ConnectProblem::UnknownDatabase => t!(cx, "connection-fix-unknown-database"),
            ConnectProblem::TooManyConnections => t!(cx, "connection-fix-too-many-connections"),
            ConnectProblem::ServerUnavailable => t!(cx, "connection-fix-server-unavailable"),
            ConnectProblem::ServerRefused => t!(cx, "connection-fix-server-refused"),
            ConnectProblem::Protocol => t!(cx, "connection-fix-protocol", host = host, port = port),
            ConnectProblem::Canceled => return None,
            _ => t!(cx, "connection-fix-runtime-stopped"),
        };
        Some(fix)
    }

    /// The lines that report what the server or the connection layer said: the server's
    /// message, detail and hint, or the error's own description.
    pub fn details(&self, cx: &App) -> Vec<SharedString> {
        let mut lines = Vec::new();
        if let Some(server) = &self.server {
            lines.push(t!(
                cx,
                "connection-server-message",
                message = server.message.as_str()
            ));
            if let Some(detail) = &server.detail {
                lines.push(t!(cx, "connection-server-detail", detail = detail.as_str()));
            }
            if let Some(hint) = &server.hint {
                lines.push(t!(cx, "connection-server-hint", hint = hint.as_str()));
            }
        }
        if let Some(detail) = &self.detail {
            lines.push(t!(cx, "connection-error-detail", detail = detail.as_str()));
        }
        lines
    }
}

/// The user name the server sees: the profile's, or the operating system's when it is empty.
fn user_name(profile: &ConnectionProfile) -> String {
    if profile.user.is_empty() {
        ["USER", "LOGNAME", "USERNAME"]
            .into_iter()
            .find_map(|key| std::env::var(key).ok())
            .unwrap_or_default()
    } else {
        profile.user.clone()
    }
}

/// The database the server connects to: the profile's, or the user's name when it is empty.
fn database_name(profile: &ConnectionProfile) -> String {
    if profile.database.is_empty() {
        user_name(profile)
    } else {
        profile.database.clone()
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::*;

    #[test]
    fn a_weak_sslmode_with_system_roots_shows_how_to_fix_it() {
        use sextant_core::connection::SslMode;
        use sextant_pg::TlsError;
        let failure = ConnectionFailure::from_error(&ConnectError::Tls(TlsError::WeakSslMode(
            SslMode::Prefer,
        )));
        assert_eq!(failure.problem, ConnectProblem::InvalidSettings);
        let detail = failure.detail.unwrap_or_default();
        assert!(detail.contains("`prefer`"), "{detail}");
        assert!(detail.contains("`verify-full`"), "{detail}");
    }

    #[gpui_kit::test]
    fn every_problem_has_its_own_title_and_says_what_to_do(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let problems = [
            ConnectProblem::InvalidSettings,
            ConnectProblem::PasswordRequired,
            ConnectProblem::WrongPassword,
            ConnectProblem::LoginRejected,
            ConnectProblem::UnknownHost,
            ConnectProblem::ConnectionRefused,
            ConnectProblem::Unreachable,
            ConnectProblem::Timeout,
            ConnectProblem::TlsNotSupported,
            ConnectProblem::TlsCertificate,
            ConnectProblem::TlsFile,
            ConnectProblem::TlsHandshake,
            ConnectProblem::ChannelBinding,
            ConnectProblem::UnknownDatabase,
            ConnectProblem::TooManyConnections,
            ConnectProblem::ServerUnavailable,
            ConnectProblem::ServerRefused,
            ConnectProblem::Protocol,
            ConnectProblem::Canceled,
            ConnectProblem::RuntimeStopped,
        ];
        let profile = ConnectionProfile::new("Shop", "db.example.test");
        cx.update(|cx| {
            let mut titles = Vec::new();
            for problem in problems {
                let failure = ConnectionFailure {
                    problem,
                    server: None,
                    detail: None,
                };
                let title = failure.title(&profile, cx);
                assert!(!title.is_empty(), "{problem:?}");
                assert!(!titles.contains(&title), "{problem:?} repeats {title}");
                titles.push(title);
                match failure.fix(&profile, cx) {
                    Some(fix) => assert!(!fix.is_empty(), "{problem:?}"),
                    None => assert_eq!(problem, ConnectProblem::Canceled),
                }
            }
        });
    }
}
