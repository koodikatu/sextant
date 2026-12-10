//! Typed errors: why a connection could not be opened, why an operation failed, and why a
//! session was lost.
//!
//! The UI decides what to say from the variant, never from the text. `Display` is for logs and
//! developers. Server messages can contain names and data, so callers log the variant's
//! [`ConnectError::category`] rather than the message.

use std::io;
use std::time::Duration;

use tokio_postgres::error::{DbError, ErrorPosition, SqlState};

use crate::connect::ConfigError;
use crate::tls::{ChannelBindingProblem, HandshakeError, TlsError};

/// An error reported by the PostgreSQL server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerError {
    /// The SQLSTATE code, such as `28P01`.
    pub code: String,
    /// The severity, such as `ERROR` or `FATAL`, untranslated.
    pub severity: String,
    /// The primary message.
    pub message: String,
    /// Further detail, if the server gave any.
    pub detail: Option<String>,
    /// A hint on how to fix the problem, if the server gave one.
    pub hint: Option<String>,
    /// Where in the statement the error is: a character position counted from 1, in the text
    /// that was sent. [`Script::server_position`](crate::sql::Script::server_position) maps it
    /// to the script.
    pub position: Option<u32>,
    /// Where the error happened, such as the line of a PL/pgSQL function, innermost first.
    pub context: Option<String>,
}

impl ServerError {
    /// Whether the error is in SQLSTATE class 28, invalid authorization: a wrong password, or a
    /// connection that `pg_hba.conf` does not allow.
    pub fn is_authorization(&self) -> bool {
        self.code.starts_with("28")
    }
}

impl From<&DbError> for ServerError {
    fn from(err: &DbError) -> Self {
        Self {
            code: err.code().code().to_owned(),
            severity: err.severity().to_owned(),
            message: err.message().to_owned(),
            detail: err.detail().map(str::to_owned),
            hint: err.hint().map(str::to_owned),
            position: match err.position() {
                Some(ErrorPosition::Original(position)) => Some(*position),
                // A position in a query the server made up, such as a function body: not in
                // anything the user can see.
                Some(ErrorPosition::Internal { .. }) | None => None,
            },
            context: err.where_().map(str::to_owned),
        }
    }
}

impl std::fmt::Display for ServerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}: {}", self.severity, self.code, self.message)
    }
}

/// A message the server sent while a statement ran that is not an error: a `RAISE NOTICE`, a
/// warning, or information such as "table does not exist, skipping".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    /// The severity, such as `NOTICE`, `WARNING` or `INFO`, untranslated.
    pub severity: String,
    /// The SQLSTATE code, such as `01000` for a warning or `00000` for a plain notice.
    pub code: String,
    /// The primary message.
    pub message: String,
    /// Further detail, if the server gave any.
    pub detail: Option<String>,
    /// A hint, if the server gave one.
    pub hint: Option<String>,
}

impl From<&DbError> for Notice {
    fn from(notice: &DbError) -> Self {
        Self {
            severity: notice.severity().to_owned(),
            code: notice.code().code().to_owned(),
            message: notice.message().to_owned(),
            detail: notice.detail().map(str::to_owned),
            hint: notice.hint().map(str::to_owned),
        }
    }
}

/// Why a connection could not be opened.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ConnectError {
    /// The connection settings can't be used.
    #[error("invalid connection settings: {0}")]
    Config(#[from] ConfigError),
    /// The server asks for a password, and none was given. The UI asks for one and tries
    /// again.
    #[error("the server asks for a password")]
    PasswordRequired,
    /// The server refused the login: a wrong password, an unknown role, or a connection that
    /// `pg_hba.conf` does not allow.
    #[error("authentication failed: {0}")]
    Auth(Box<ServerError>),
    /// TLS could not be set up, or the server's certificate was rejected.
    #[error("TLS: {0}")]
    Tls(#[from] TlsError),
    /// `channel_binding=require`, and the login could not be bound to a TLS session.
    #[error("channel binding is required, but {0}")]
    ChannelBinding(ChannelBindingProblem),
    /// The server could not be reached: unknown host, refused connection, network down.
    #[error("cannot reach the server: {0}")]
    Network(#[source] io::Error),
    /// The server did not complete the connection in time.
    #[error("the server did not answer within {} seconds", .0.as_secs())]
    Timeout(Duration),
    /// The server refused the connection for another reason, such as an unknown database or
    /// too many connections.
    #[error("the server refused the connection: {0}")]
    Server(Box<ServerError>),
    /// The server sent something unexpected.
    #[error("unexpected response from the server: {0}")]
    Protocol(String),
    /// The attempt was canceled.
    #[error("the connection attempt was canceled")]
    Canceled,
    /// The [`Runtime`](crate::Runtime) was shut down before the attempt finished.
    #[error("the PostgreSQL runtime has stopped")]
    RuntimeStopped,
}

impl ConnectError {
    /// A short, stable name for the kind of error, safe to log: it never contains host, user,
    /// database or server text.
    pub fn category(&self) -> &'static str {
        match self {
            Self::Config(_) => "config",
            Self::PasswordRequired => "password-required",
            Self::Auth(_) => "auth",
            Self::Tls(_) => "tls",
            Self::ChannelBinding(_) => "channel-binding",
            Self::Network(_) => "network",
            Self::Timeout(_) => "timeout",
            Self::Server(_) => "server",
            Self::Protocol(_) => "protocol",
            Self::Canceled => "canceled",
            Self::RuntimeStopped => "runtime-stopped",
        }
    }

    /// Whether the server answered with an error after the connection was set up, so trying
    /// again with or without TLS may succeed (libpq's `allow` and `prefer`).
    pub(crate) fn is_server_refusal(&self) -> bool {
        matches!(self, Self::Auth(_) | Self::Server(_))
    }

    /// What a failed tokio-postgres connection attempt means.
    pub(crate) fn from_driver(err: tokio_postgres::Error) -> Self {
        if let Some(db) = err.as_db_error() {
            let server = Box::new(ServerError::from(db));
            return if server.is_authorization() {
                Self::Auth(server)
            } else {
                Self::Server(server)
            };
        }
        if let Some(handshake) = source_of::<HandshakeError>(&err) {
            return Self::Tls(handshake.to_tls_error());
        }
        // tokio-postgres reports these two only as text.
        let text = err.to_string();
        if source_text(&err).as_deref() == Some("server does not support TLS") {
            return Self::Tls(TlsError::NotSupportedByServer);
        }
        if source_text(&err).as_deref() == Some("password missing") {
            return Self::PasswordRequired;
        }
        // Only with `channel_binding=require`. The caller knows the TLS session, and with it the
        // reason.
        if source_text(&err).as_deref() == Some("server did not use channel binding") {
            return Self::ChannelBinding(ChannelBindingProblem::NotOfferedByServer);
        }
        match err
            .into_source()
            .map(|source| source.downcast::<io::Error>())
        {
            Some(Ok(io)) => Self::Network(*io),
            _ => Self::Protocol(text),
        }
    }
}

/// What the user has to fix after a failed connection attempt: a [`ConnectError`] sorted by
/// cause, so the UI can say in plain words what went wrong without reading error text or
/// SQLSTATE codes itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ConnectProblem {
    /// The connection settings can't be used, such as an unsupported option.
    InvalidSettings,
    /// The server asks for a password, and none was given.
    PasswordRequired,
    /// The password is wrong, or the role doesn't exist (SQLSTATE 28P01). The server doesn't
    /// say which, on purpose.
    WrongPassword,
    /// The server doesn't accept this login: no `pg_hba.conf` entry allows it, the role may not
    /// log in, or it doesn't exist (other SQLSTATE class 28 errors).
    LoginRejected,
    /// The host name could not be resolved to an address.
    UnknownHost,
    /// The host answered, but nothing accepts connections on the port (or no server socket
    /// exists in the socket directory).
    ConnectionRefused,
    /// The host can't be reached over the network, or the connection broke while opening.
    Unreachable,
    /// The server did not complete the connection in time.
    Timeout,
    /// The `sslmode` requires TLS, and the server doesn't offer it.
    TlsNotSupported,
    /// The server's certificate was rejected, or there is nothing to check it with.
    TlsCertificate,
    /// A certificate or key file named in the settings can't be used.
    TlsFile,
    /// The TLS handshake failed for another reason.
    TlsHandshake,
    /// The database doesn't exist (SQLSTATE 3D000).
    UnknownDatabase,
    /// The server has no free connection slots (SQLSTATE 53300).
    TooManyConnections,
    /// The server is starting up, shutting down or in recovery (SQLSTATE 57P03).
    ServerUnavailable,
    /// The server refused the connection for another reason.
    ServerRefused,
    /// The server sent something unexpected.
    Protocol,
    /// `channel_binding=require`, and the login could not be bound to the TLS session.
    ChannelBinding,
    /// The attempt was canceled.
    Canceled,
    /// The app is shutting down.
    RuntimeStopped,
}

impl ConnectError {
    /// What the user has to fix.
    pub fn problem(&self) -> ConnectProblem {
        match self {
            Self::Config(_) | Self::Tls(TlsError::WeakSslMode(_)) => {
                ConnectProblem::InvalidSettings
            }
            Self::PasswordRequired => ConnectProblem::PasswordRequired,
            Self::Auth(err) if err.code == "28P01" => ConnectProblem::WrongPassword,
            Self::Auth(_) => ConnectProblem::LoginRejected,
            Self::Tls(TlsError::NotSupportedByServer) => ConnectProblem::TlsNotSupported,
            Self::Tls(
                TlsError::NoRootCertificate
                | TlsError::ServerCertificate(_)
                | TlsError::InvalidServerName(_),
            ) => ConnectProblem::TlsCertificate,
            Self::Tls(TlsError::ReadFile { .. } | TlsError::InvalidFile { .. }) => {
                ConnectProblem::TlsFile
            }
            Self::Tls(TlsError::Handshake(_)) => ConnectProblem::TlsHandshake,
            Self::ChannelBinding(_) => ConnectProblem::ChannelBinding,
            Self::Network(err) => network_problem(err),
            Self::Timeout(_) => ConnectProblem::Timeout,
            Self::Server(err) => match err.code.as_str() {
                "3D000" => ConnectProblem::UnknownDatabase,
                "53300" => ConnectProblem::TooManyConnections,
                "57P03" => ConnectProblem::ServerUnavailable,
                code if code.starts_with("28") => ConnectProblem::LoginRejected,
                _ => ConnectProblem::ServerRefused,
            },
            Self::Protocol(_) => ConnectProblem::Protocol,
            Self::Canceled => ConnectProblem::Canceled,
            Self::RuntimeStopped => ConnectProblem::RuntimeStopped,
        }
    }

    /// The server's error, for the errors the server reported.
    pub fn server_error(&self) -> Option<&ServerError> {
        match self {
            Self::Auth(err) | Self::Server(err) => Some(err),
            _ => None,
        }
    }
}

/// The message the standard library gives a failed host name lookup (`getaddrinfo`). It has no
/// [`io::ErrorKind`] of its own, so the text is the only way to tell it apart.
const LOOKUP_FAILED: &str = "failed to lookup address information";

/// The message tokio-postgres gives a host name that resolved to no address.
const NO_ADDRESSES: &str = "could not resolve any addresses";

fn network_problem(err: &io::Error) -> ConnectProblem {
    match err.kind() {
        io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound => {
            ConnectProblem::ConnectionRefused
        }
        io::ErrorKind::TimedOut => ConnectProblem::Timeout,
        _ => {
            let text = err.to_string();
            if text.starts_with(LOOKUP_FAILED) || text == NO_ADDRESSES {
                ConnectProblem::UnknownHost
            } else {
                ConnectProblem::Unreachable
            }
        }
    }
}

/// Why an operation on a session failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum QueryError {
    /// The operation was canceled, with a cancel request to the server if it was running.
    #[error("canceled")]
    Canceled,
    /// The server reported an error. The session stays usable, unless the error ended it.
    #[error("{0}")]
    Server(Box<ServerError>),
    /// The session's connection is gone. See the session's [`Health`](crate::Health).
    #[error("the connection to the server was lost")]
    ConnectionLost,
    /// The server sent something unexpected.
    #[error("unexpected response from the server: {0}")]
    Protocol(String),
    /// The [`Runtime`](crate::Runtime) was shut down before the operation finished.
    #[error("the PostgreSQL runtime has stopped")]
    RuntimeStopped,
}

impl QueryError {
    /// What a failed operation means. `canceled` says whether the user canceled it, which
    /// turns the server's "canceling statement" error into [`QueryError::Canceled`]. A statement
    /// timeout reports the same SQLSTATE without a cancel, and stays a server error.
    pub(crate) fn from_driver(err: &tokio_postgres::Error, canceled: bool) -> Self {
        if let Some(db) = err.as_db_error() {
            if canceled && db.code() == &SqlState::QUERY_CANCELED {
                return Self::Canceled;
            }
            return Self::Server(Box::new(ServerError::from(db)));
        }
        if err.is_closed() || source_of::<io::Error>(err).is_some() {
            return Self::ConnectionLost;
        }
        Self::Protocol(err.to_string())
    }
}

/// Why a session's connection ended.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LostReason {
    /// The server ended the session with an error, for example because an administrator
    /// terminated it or the server shut down.
    Terminated(Box<ServerError>),
    /// The network connection failed.
    Network(String),
    /// The server closed the connection without saying why.
    Closed,
    /// The server sent something unexpected.
    Protocol(String),
    /// The [`Runtime`](crate::Runtime) was shut down.
    RuntimeStopped,
}

impl LostReason {
    /// What the end of a connection means.
    pub(crate) fn from_driver(err: &tokio_postgres::Error) -> Self {
        if let Some(db) = err.as_db_error() {
            return Self::Terminated(Box::new(ServerError::from(db)));
        }
        if let Some(io) = source_of::<io::Error>(err) {
            return Self::Network(io.to_string());
        }
        if err.is_closed() {
            return Self::Closed;
        }
        Self::Protocol(err.to_string())
    }
}

impl std::fmt::Display for LostReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Terminated(err) => write!(f, "the server ended the session: {err}"),
            Self::Network(err) => write!(f, "network error: {err}"),
            Self::Closed => f.write_str("the server closed the connection"),
            Self::Protocol(err) => write!(f, "unexpected response from the server: {err}"),
            Self::RuntimeStopped => f.write_str("the PostgreSQL runtime has stopped"),
        }
    }
}

fn source_of<E: std::error::Error + 'static>(err: &tokio_postgres::Error) -> Option<&E> {
    std::error::Error::source(err).and_then(|source| source.downcast_ref::<E>())
}

fn source_text(err: &tokio_postgres::Error) -> Option<String> {
    std::error::Error::source(err).map(ToString::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server_error(code: &str) -> Box<ServerError> {
        Box::new(ServerError {
            code: code.to_owned(),
            severity: "FATAL".to_owned(),
            message: "something happened".to_owned(),
            detail: None,
            hint: None,
            position: None,
            context: None,
        })
    }

    #[test]
    fn authorization_errors_are_class_28() {
        assert!(server_error("28P01").is_authorization());
        assert!(server_error("28000").is_authorization());
        assert!(!server_error("3D000").is_authorization());
        assert_eq!(
            server_error("57P01").to_string(),
            "FATAL 57P01: something happened"
        );
    }

    #[test]
    fn categories_never_contain_details() {
        let errors = [
            ConnectError::Config(ConfigError::NoUser),
            ConnectError::PasswordRequired,
            ConnectError::Auth(server_error("28P01")),
            ConnectError::Tls(TlsError::NotSupportedByServer),
            ConnectError::ChannelBinding(ChannelBindingProblem::NotEncrypted),
            ConnectError::Network(io::Error::from(io::ErrorKind::ConnectionRefused)),
            ConnectError::Timeout(Duration::from_secs(10)),
            ConnectError::Server(server_error("3D000")),
            ConnectError::Protocol("odd".into()),
            ConnectError::Canceled,
            ConnectError::RuntimeStopped,
        ];
        let categories: Vec<_> = errors.iter().map(ConnectError::category).collect();
        assert_eq!(
            categories,
            [
                "config",
                "password-required",
                "auth",
                "tls",
                "channel-binding",
                "network",
                "timeout",
                "server",
                "protocol",
                "canceled",
                "runtime-stopped",
            ]
        );
        for err in &errors {
            assert!(!err.to_string().is_empty());
        }
        assert!(errors[2].is_server_refusal());
        assert!(errors[7].is_server_refusal());
        assert!(!errors[4].is_server_refusal());
        assert!(!errors[5].is_server_refusal());
        assert_eq!(
            errors[4].to_string(),
            "channel binding is required, but the connection is not encrypted"
        );
        assert_eq!(
            errors[6].to_string(),
            "the server did not answer within 10 seconds"
        );
    }

    #[test]
    fn problems_say_what_to_fix() {
        use crate::tls::{CertFile, CertificateProblem};
        let network = |err: io::Error| ConnectError::Network(err).problem();
        let server = |code: &str| ConnectError::Server(server_error(code)).problem();
        let auth = |code: &str| ConnectError::Auth(server_error(code)).problem();
        let tls = |err: TlsError| ConnectError::Tls(err).problem();

        assert_eq!(
            ConnectError::Config(ConfigError::NoUser).problem(),
            ConnectProblem::InvalidSettings
        );
        assert_eq!(
            ConnectError::PasswordRequired.problem(),
            ConnectProblem::PasswordRequired
        );
        assert_eq!(auth("28P01"), ConnectProblem::WrongPassword);
        assert_eq!(
            ConnectError::ChannelBinding(ChannelBindingProblem::NotOfferedByServer).problem(),
            ConnectProblem::ChannelBinding
        );
        assert_eq!(auth("28000"), ConnectProblem::LoginRejected);
        assert_eq!(server("28000"), ConnectProblem::LoginRejected);
        assert_eq!(server("3D000"), ConnectProblem::UnknownDatabase);
        assert_eq!(server("53300"), ConnectProblem::TooManyConnections);
        assert_eq!(server("57P03"), ConnectProblem::ServerUnavailable);
        assert_eq!(server("XX000"), ConnectProblem::ServerRefused);

        assert_eq!(
            network(io::Error::from(io::ErrorKind::ConnectionRefused)),
            ConnectProblem::ConnectionRefused
        );
        assert_eq!(
            network(io::Error::from(io::ErrorKind::NotFound)),
            ConnectProblem::ConnectionRefused
        );
        assert_eq!(
            network(io::Error::from(io::ErrorKind::TimedOut)),
            ConnectProblem::Timeout
        );
        assert_eq!(
            network(io::Error::other(
                "failed to lookup address information: Name or service not known"
            )),
            ConnectProblem::UnknownHost
        );
        assert_eq!(
            network(io::Error::new(
                io::ErrorKind::InvalidInput,
                "could not resolve any addresses"
            )),
            ConnectProblem::UnknownHost
        );
        assert_eq!(
            network(io::Error::from(io::ErrorKind::HostUnreachable)),
            ConnectProblem::Unreachable
        );
        assert_eq!(
            ConnectError::Timeout(Duration::from_secs(1)).problem(),
            ConnectProblem::Timeout
        );

        assert_eq!(
            tls(TlsError::NotSupportedByServer),
            ConnectProblem::TlsNotSupported
        );
        assert_eq!(
            tls(TlsError::NoRootCertificate),
            ConnectProblem::TlsCertificate
        );
        assert_eq!(
            tls(TlsError::ServerCertificate(
                CertificateProblem::UnknownIssuer
            )),
            ConnectProblem::TlsCertificate
        );
        assert_eq!(
            tls(TlsError::InvalidServerName("a b".into())),
            ConnectProblem::TlsCertificate
        );
        assert_eq!(
            tls(TlsError::InvalidFile {
                file: CertFile::RootCertificate,
                path: "root.crt".into(),
                reason: "empty".into(),
            }),
            ConnectProblem::TlsFile
        );
        assert_eq!(
            tls(TlsError::ReadFile {
                file: CertFile::RootCertificate,
                path: "root.crt".into(),
                source: io::Error::from(io::ErrorKind::NotFound),
            }),
            ConnectProblem::TlsFile
        );
        assert_eq!(
            tls(TlsError::WeakSslMode(
                sextant_core::connection::SslMode::Require
            )),
            ConnectProblem::InvalidSettings
        );
        assert_eq!(
            tls(TlsError::Handshake("odd".into())),
            ConnectProblem::TlsHandshake
        );
        assert_eq!(
            ConnectError::Protocol("odd".into()).problem(),
            ConnectProblem::Protocol
        );
        assert_eq!(ConnectError::Canceled.problem(), ConnectProblem::Canceled);
        assert_eq!(
            ConnectError::RuntimeStopped.problem(),
            ConnectProblem::RuntimeStopped
        );
    }

    #[test]
    fn only_server_errors_carry_the_servers_message() {
        assert_eq!(
            ConnectError::Auth(server_error("28P01"))
                .server_error()
                .map(|e| e.code.as_str()),
            Some("28P01")
        );
        assert!(
            ConnectError::Server(server_error("3D000"))
                .server_error()
                .is_some()
        );
        assert!(ConnectError::PasswordRequired.server_error().is_none());
    }

    #[test]
    fn lost_reasons_explain_themselves() {
        for (reason, text) in [
            (
                LostReason::Terminated(server_error("57P01")),
                "the server ended the session: FATAL 57P01",
            ),
            (LostReason::Network("reset".into()), "network error: reset"),
            (LostReason::Closed, "closed the connection"),
            (LostReason::Protocol("odd".into()), "unexpected response"),
            (LostReason::RuntimeStopped, "runtime has stopped"),
        ] {
            assert!(reason.to_string().contains(text), "{reason}");
        }
    }

    #[test]
    fn query_errors_display() {
        assert_eq!(QueryError::Canceled.to_string(), "canceled");
        assert_eq!(
            QueryError::Server(server_error("42P01")).to_string(),
            "FATAL 42P01: something happened"
        );
        for err in [
            QueryError::ConnectionLost,
            QueryError::Protocol("odd".into()),
            QueryError::RuntimeStopped,
        ] {
            assert!(!err.to_string().is_empty());
        }
    }
}
