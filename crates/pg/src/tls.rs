//! TLS for PostgreSQL connections, with libpq's `sslmode` semantics, on rustls.
//!
//! | `sslmode` | Attempts, in order | Server certificate | With `sslrootcert=system` |
//! |---|---|---|---|
//! | `disable` | without TLS | – | refused |
//! | `allow` | without TLS; with TLS if the server refuses that | checked as `verify-ca` when a root certificate is available, but never refused (see below) | refused |
//! | `prefer` | TLS if the server offers it; without TLS if the TLS handshake fails or the server refuses the TLS session | checked as `verify-ca` when a root certificate is available, but never refused (see below) | refused |
//! | `require` | TLS | not checked, unless a root certificate is available (then as `verify-ca`) | refused |
//! | `verify-ca` | TLS | signed by a trusted authority | refused |
//! | `verify-full` | TLS | signed by a trusted authority and issued for the host name | the system's authorities |
//!
//! Certificate files follow libpq too. The root certificate defaults to
//! `~/.postgresql/root.crt`, the revocation list to `~/.postgresql/root.crl`, and the client
//! certificate and key to `~/.postgresql/postgresql.crt` and `postgresql.key` (see
//! [`ConnectParams::default_cert_dir`](crate::ConnectParams::default_cert_dir)); each default
//! is used when the file exists. A file named explicitly must exist. Unix-socket connections
//! never use TLS, as in libpq.
//!
//! A root certificate of `system` trusts the operating system's certificate authorities. As in
//! libpq 16 and later, it may only be used with `verify-full`: every other `sslmode`, from
//! `disable` to `verify-ca`, is refused before connecting ([`TlsError::WeakSslMode`]). Those
//! authorities sign certificates for any public host name, so a check that doesn't compare the
//! host name proves next to nothing. ADR 0009 records why Sextant refuses rather than accepts
//! it. (Profiles always store an `sslmode`; importing a connection string with
//! `sslrootcert=system` and no `sslmode` gives `verify-full`, libpq's default for it.)
//!
//! With `allow` and `prefer`, a root certificate (named, or the default file) makes
//! Sextant check the server's certificate like `verify-ca`, as libpq does, and a session whose
//! certificate passes reports [`Verification::Ca`]. Where libpq then refuses a certificate the
//! root certificate doesn't trust (`prefer` goes on without TLS, `allow` fails), Sextant keeps
//! the TLS session and reports [`Verification::None`], exactly as without a root certificate:
//! a root certificate never makes these modes less encrypted or less available. ADR 0009
//! records why.
//!
//! On a TLS session, SCRAM password logins are bound to the session (`SCRAM-SHA-256-PLUS` with
//! `tls-server-end-point` channel binding, see [`ChannelBindingProblem`]), so a man in the middle
//! can't relay them to the server, even when the server's certificate is not checked.

mod binding;

use std::fs;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::pem::{self, PemObject};
use rustls::pki_types::{
    CertificateDer, CertificateRevocationListDer, PrivateKeyDer, ServerName, UnixTime,
};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
};
use sextant_core::connection::{SslMode, TlsSettings};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_postgres::config::SslMode as PgSslMode;
use tokio_postgres::tls::{ChannelBinding, TlsConnect};

use crate::socket::Socket;
use crate::wire::Observer;

pub use sextant_core::connection::SYSTEM_ROOT_CERT;

/// Whether a session is encrypted, and how much of the server's identity was checked. The UI
/// shows it next to the connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Encryption {
    /// No TLS: everything, including the password exchange, travels in plain text.
    None,
    /// TLS. The traffic is encrypted; [`Verification`] says whether it is known to reach the
    /// intended server.
    Tls(Verification),
}

impl Encryption {
    /// Whether the session is encrypted.
    pub fn is_encrypted(self) -> bool {
        matches!(self, Self::Tls(_))
    }
}

/// How much of the server's certificate was checked on a TLS session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Verification {
    /// Not checked: encrypted, but anyone in the middle could pose as the server. `sslmode`
    /// `allow`, `prefer` or `require` without a root certificate, or `allow` or `prefer` with a
    /// root certificate that doesn't trust the server's certificate.
    None,
    /// Signed by a trusted certificate authority (`verify-ca`), whatever host it was issued
    /// for.
    Ca,
    /// Signed by a trusted certificate authority and issued for the host connected to
    /// (`verify-full`).
    Full,
}

/// Which certificate file a [`TlsError`] is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CertFile {
    /// The certificate authorities to trust (`sslrootcert`).
    RootCertificate,
    /// The certificate revocation list (`sslcrl`).
    RevocationList,
    /// The client certificate (`sslcert`).
    ClientCertificate,
    /// The client certificate's private key (`sslkey`).
    ClientKey,
}

impl std::fmt::Display for CertFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::RootCertificate => "root certificate",
            Self::RevocationList => "certificate revocation list",
            Self::ClientCertificate => "client certificate",
            Self::ClientKey => "client key",
        })
    }
}

/// Why the server's certificate was not accepted.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CertificateProblem {
    /// Not signed by an authority in the root certificate.
    UnknownIssuer,
    /// Issued for a different host name.
    NameMismatch,
    /// Expired.
    Expired,
    /// Not valid yet.
    NotYetValid,
    /// Revoked by the certificate revocation list.
    Revoked,
    /// Something else, as reported by the TLS library.
    Other(String),
}

impl std::fmt::Display for CertificateProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownIssuer => f.write_str("it is not signed by a trusted authority"),
            Self::NameMismatch => f.write_str("it was issued for a different host name"),
            Self::Expired => f.write_str("it has expired"),
            Self::NotYetValid => f.write_str("it is not valid yet"),
            Self::Revoked => f.write_str("it has been revoked"),
            Self::Other(reason) => f.write_str(reason),
        }
    }
}

/// Why `channel_binding=require` could not be met.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ChannelBindingProblem {
    /// The session is not encrypted, and channel binding needs TLS.
    NotEncrypted,
    /// The server's certificate is signed with an algorithm that defines no hash for channel
    /// binding, such as Ed25519.
    UnsupportedCertificate,
    /// The server logged in without `SCRAM-SHA-256-PLUS`: it asked for no password, or for a
    /// password in another way than SCRAM.
    NotOfferedByServer,
}

impl std::fmt::Display for ChannelBindingProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotEncrypted => "the connection is not encrypted",
            Self::UnsupportedCertificate => {
                "the server's certificate is signed with an algorithm that has no channel binding"
            }
            Self::NotOfferedByServer => "the server did not log in with SCRAM-SHA-256-PLUS",
        })
    }
}

/// A TLS problem: settings that can't be used, or a TLS session that could not be set up.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TlsError {
    /// The `sslmode` requires TLS, and the server does not offer it.
    #[error("the server does not support TLS, which the sslmode requires")]
    NotSupportedByServer,
    /// The `sslmode` checks the server certificate, and there is no root certificate to check
    /// it with.
    #[error(
        "no root certificate to check the server with: set one, or `{SYSTEM_ROOT_CERT}` to trust \
         the system's certificate authorities"
    )]
    NoRootCertificate,
    /// A certificate file could not be read.
    #[error("cannot read the {file} {}: {source}", .path.display())]
    ReadFile {
        /// Which file.
        file: CertFile,
        /// Where it is.
        path: PathBuf,
        /// What went wrong.
        #[source]
        source: io::Error,
    },
    /// A certificate file holds nothing usable.
    #[error("the {file} {} is not usable: {reason}", .path.display())]
    InvalidFile {
        /// Which file.
        file: CertFile,
        /// Where it is.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
    /// The host name can't be used to check a certificate.
    #[error("`{0}` is not a valid host name for TLS")]
    InvalidServerName(String),
    /// The server's certificate was rejected.
    #[error("the server's certificate was rejected: {0}")]
    ServerCertificate(CertificateProblem),
    /// The root certificate is [`SYSTEM_ROOT_CERT`], and the `sslmode` is weaker than
    /// `verify-full`. The system's authorities sign certificates for any public host name, so
    /// only checking the host name proves anything; libpq 16 and later refuse this too.
    #[error(
        "sslmode `{0}` can't be used with sslrootcert={SYSTEM_ROOT_CERT}: use `verify-full`, as the \
         system's certificate authorities vouch for any public host name"
    )]
    WeakSslMode(SslMode),
    /// The TLS handshake failed for another reason.
    #[error("the TLS handshake failed: {0}")]
    Handshake(String),
}

/// One way of trying to connect: with or without TLS, and how TLS is set up.
#[derive(Clone)]
pub(crate) struct Attempt {
    /// What tokio-postgres negotiates.
    pub(crate) mode: PgSslMode,
    /// The TLS setup. `None` only for attempts without TLS.
    config: Option<Arc<ClientConfig>>,
    /// How much a TLS session made by this attempt checks the server: the certificate is
    /// refused unless it passes this.
    pub(crate) verification: Verification,
    /// A check of the server's certificate that is made after the handshake but never refuses
    /// it (`allow` and `prefer` with a root certificate): a session whose certificate passes
    /// is verified like `verify-ca`.
    opportunistic: Option<Arc<dyn ServerCertVerifier>>,
}

impl Attempt {
    fn plain() -> Self {
        Self {
            mode: PgSslMode::Disable,
            config: None,
            verification: Verification::None,
            opportunistic: None,
        }
    }

    fn tls(mode: PgSslMode, config: Arc<ClientConfig>, verification: Verification) -> Self {
        Self {
            mode,
            config: Some(config),
            verification,
            opportunistic: None,
        }
    }

    /// Whether this attempt can only end up with TLS, or only without it. `None` when the
    /// server decides (`prefer`).
    pub(crate) fn forces_tls(&self) -> Option<bool> {
        match self.mode {
            PgSslMode::Disable => Some(false),
            PgSslMode::Require => Some(true),
            _ => None,
        }
    }

    /// A connector for one connection made by this attempt.
    pub(crate) fn connector(&self) -> Connector {
        Connector {
            config: self.config.clone(),
            verification: self.verification,
            opportunistic: self.opportunistic.clone(),
            used: Arc::new(AtomicBool::new(false)),
            verified: Arc::new(AtomicBool::new(false)),
            bindable: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The TLS setup, for test servers that relay connections.
    #[cfg(feature = "test-support")]
    pub(crate) fn client_config(&self) -> Option<&Arc<ClientConfig>> {
        self.config.as_ref()
    }
}

/// The attempts that make up one connection under `settings` to `host`, in order. Reads the
/// certificate files.
///
/// `defaults` is the directory of libpq's default certificate files.
///
/// A root certificate of [`SYSTEM_ROOT_CERT`] with any `sslmode` but `verify-full` is refused
/// before anything else, even for a Unix socket, as libpq refuses it when it reads the settings.
pub(crate) fn plan(
    settings: &TlsSettings,
    host: &str,
    defaults: Option<&Path>,
) -> Result<Vec<Attempt>, TlsError> {
    if settings.uses_system_roots() && settings.mode != SslMode::VerifyFull {
        return Err(TlsError::WeakSslMode(settings.mode));
    }
    if settings.mode == SslMode::Disable || host.starts_with('/') {
        return Ok(vec![Attempt::plain()]);
    }
    let provider = Arc::new(crypto_provider());
    let identity = client_identity(settings, defaults)?;
    let unverified = || {
        let verifier = Arc::new(AnyCertificate(provider.signature_verification_algorithms));
        client_config(&provider, verifier, identity.as_ref())
    };
    let checked = |roots: RootCertStore, verification: Verification| {
        let verifier = server_verifier(&provider, roots, settings, defaults, verification)?;
        client_config(&provider, verifier, identity.as_ref())
    };
    // `allow` and `prefer`: checked when a root certificate is available, never refused.
    let opportunistic = |mode: PgSslMode| -> Result<Attempt, TlsError> {
        let mut attempt = Attempt::tls(mode, unverified()?, Verification::None);
        if let Some(roots) = root_certificates(settings, defaults, false)? {
            let check = server_verifier(&provider, roots, settings, defaults, Verification::Ca)?;
            attempt.opportunistic = Some(check);
        }
        Ok(attempt)
    };
    Ok(match settings.mode {
        SslMode::Disable => vec![Attempt::plain()],
        SslMode::Allow => vec![Attempt::plain(), opportunistic(PgSslMode::Require)?],
        SslMode::Prefer => vec![opportunistic(PgSslMode::Prefer)?, Attempt::plain()],
        SslMode::Require => match root_certificates(settings, defaults, false)? {
            Some(roots) => vec![Attempt::tls(
                PgSslMode::Require,
                checked(roots, Verification::Ca)?,
                Verification::Ca,
            )],
            None => vec![Attempt::tls(
                PgSslMode::Require,
                unverified()?,
                Verification::None,
            )],
        },
        SslMode::VerifyCa | SslMode::VerifyFull => {
            let verification = if settings.mode == SslMode::VerifyFull {
                Verification::Full
            } else {
                Verification::Ca
            };
            let roots =
                root_certificates(settings, defaults, true)?.ok_or(TlsError::NoRootCertificate)?;
            vec![Attempt::tls(
                PgSslMode::Require,
                checked(roots, verification)?,
                verification,
            )]
        }
    })
}

/// The cryptography behind TLS: aws-lc-rs (ADR 0012).
///
/// Its default key exchange groups put the hybrid post-quantum X25519MLKEM768 first, so a
/// server that offers it (PostgreSQL 18 or later with OpenSSL 3.5 or later, and the group in
/// `ssl_groups`) gets a session that recorded traffic can't be decrypted from later, even with
/// a quantum computer. Other servers get X25519 or an elliptic curve, as before.
fn crypto_provider() -> CryptoProvider {
    rustls::crypto::aws_lc_rs::default_provider()
}

/// The certificate authorities to check the server with: the configured root certificate, the
/// system's authorities, or libpq's default file if it exists. `None` when there is none and
/// `required` is false.
fn root_certificates(
    settings: &TlsSettings,
    defaults: Option<&Path>,
    required: bool,
) -> Result<Option<RootCertStore>, TlsError> {
    let path = match &settings.root_cert {
        Some(_) if settings.uses_system_roots() => return system_roots().map(Some),
        Some(path) => path.clone(),
        None => match defaults.map(|dir| dir.join("root.crt")) {
            Some(path) if path.is_file() => path,
            _ if required => return Err(TlsError::NoRootCertificate),
            _ => return Ok(None),
        },
    };
    let file = CertFile::RootCertificate;
    let certs = read_certificates(file, &path)?;
    let mut roots = RootCertStore::empty();
    let (added, _ignored) = roots.add_parsable_certificates(certs);
    if added == 0 {
        return Err(invalid(file, &path, "it holds no usable certificate"));
    }
    Ok(Some(roots))
}

fn system_roots() -> Result<RootCertStore, TlsError> {
    let found = rustls_native_certs::load_native_certs();
    let mut roots = RootCertStore::empty();
    let (added, _ignored) = roots.add_parsable_certificates(found.certs);
    if added == 0 {
        return Err(TlsError::NoRootCertificate);
    }
    Ok(roots)
}

/// The verifier for a checked TLS session, with the revocation list if there is one.
fn server_verifier(
    provider: &Arc<CryptoProvider>,
    roots: RootCertStore,
    settings: &TlsSettings,
    defaults: Option<&Path>,
    verification: Verification,
) -> Result<Arc<dyn ServerCertVerifier>, TlsError> {
    let crl_path = match &settings.crl {
        Some(path) => Some(path.clone()),
        None => defaults
            .map(|dir| dir.join("root.crl"))
            .filter(|path| path.is_file()),
    };
    let mut builder =
        WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone());
    if let Some(path) = &crl_path {
        let file = CertFile::RevocationList;
        let crls = CertificateRevocationListDer::pem_file_iter(path)
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .map_err(|err| pem_error(file, path, err))?;
        if crls.is_empty() {
            return Err(invalid(file, path, "it holds no revocation list"));
        }
        builder = builder.with_crls(crls);
    }
    let verifier = builder.build().map_err(|err| match &crl_path {
        Some(path) => invalid(CertFile::RevocationList, path, err),
        None => TlsError::Handshake(err.to_string()),
    })?;
    Ok(match verification {
        Verification::Full => verifier,
        Verification::Ca | Verification::None => Arc::new(IgnoreHostName(verifier)),
    })
}

/// A client certificate chain and its key.
struct ClientIdentity {
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
    key_path: PathBuf,
}

/// The client certificate and key: the configured files, or libpq's defaults if the
/// certificate exists. `None` when there is no client certificate.
fn client_identity(
    settings: &TlsSettings,
    defaults: Option<&Path>,
) -> Result<Option<ClientIdentity>, TlsError> {
    let cert_path = match &settings.client_cert {
        Some(path) => path.clone(),
        None => match defaults.map(|dir| dir.join("postgresql.crt")) {
            Some(path) if path.is_file() => path,
            _ => return Ok(None),
        },
    };
    let chain = read_certificates(CertFile::ClientCertificate, &cert_path)?;
    let key_path = match &settings.client_key {
        Some(path) => path.clone(),
        None => match defaults {
            Some(dir) => dir.join("postgresql.key"),
            None => cert_path.with_extension("key"),
        },
    };
    let key = PrivateKeyDer::from_pem_file(&key_path)
        .map_err(|err| pem_error(CertFile::ClientKey, &key_path, err))?;
    Ok(Some(ClientIdentity {
        chain,
        key,
        key_path,
    }))
}

fn client_config(
    provider: &Arc<CryptoProvider>,
    verifier: Arc<dyn ServerCertVerifier>,
    identity: Option<&ClientIdentity>,
) -> Result<Arc<ClientConfig>, TlsError> {
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|err| TlsError::Handshake(err.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier);
    let config = match identity {
        Some(identity) => builder
            .with_client_auth_cert(identity.chain.clone(), identity.key.clone_key())
            .map_err(|err| invalid(CertFile::ClientKey, &identity.key_path, err))?,
        None => builder.with_no_client_auth(),
    };
    Ok(Arc::new(config))
}

/// Every certificate in a PEM file. At least one, or an error.
fn read_certificates(
    file: CertFile,
    path: &Path,
) -> Result<Vec<CertificateDer<'static>>, TlsError> {
    // Read first, so a missing file is reported as such rather than as a PEM problem.
    let bytes = fs::read(path).map_err(|source| TlsError::ReadFile {
        file,
        path: path.to_owned(),
        source,
    })?;
    let certs = CertificateDer::pem_slice_iter(&bytes)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| pem_error(file, path, err))?;
    if certs.is_empty() {
        return Err(invalid(file, path, "it holds no certificate"));
    }
    Ok(certs)
}

fn pem_error(file: CertFile, path: &Path, err: pem::Error) -> TlsError {
    match err {
        pem::Error::Io(source) => TlsError::ReadFile {
            file,
            path: path.to_owned(),
            source,
        },
        pem::Error::NoItemsFound => invalid(file, path, "it holds nothing usable in PEM format"),
        other => invalid(file, path, other),
    }
}

fn invalid(file: CertFile, path: &Path, reason: impl ToString) -> TlsError {
    TlsError::InvalidFile {
        file,
        path: path.to_owned(),
        reason: reason.to_string(),
    }
}

/// What a failed TLS handshake means for the user.
pub(crate) fn handshake_error(err: &io::Error) -> TlsError {
    match err
        .get_ref()
        .and_then(|e| e.downcast_ref::<rustls::Error>())
    {
        Some(rustls::Error::InvalidCertificate(problem)) => {
            TlsError::ServerCertificate(certificate_problem(problem))
        }
        Some(other) => TlsError::Handshake(other.to_string()),
        None => TlsError::Handshake(err.to_string()),
    }
}

fn certificate_problem(err: &CertificateError) -> CertificateProblem {
    match err {
        CertificateError::UnknownIssuer => CertificateProblem::UnknownIssuer,
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            CertificateProblem::NameMismatch
        }
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
            CertificateProblem::Expired
        }
        CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
            CertificateProblem::NotYetValid
        }
        CertificateError::Revoked => CertificateProblem::Revoked,
        other => CertificateProblem::Other(other.to_string()),
    }
}

/// Accepts any server certificate, but still checks that the server holds its key. For the
/// `sslmode`s that don't verify the server.
#[derive(Debug)]
struct AnyCertificate(WebPkiSupportedAlgorithms);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_schemes()
    }
}

/// Checks the certificate chain, but not the host name: `verify-ca`.
#[derive(Debug)]
struct IgnoreHostName(Arc<WebPkiServerVerifier>);

impl ServerCertVerifier for IgnoreHostName {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        // The chain, validity and revocation are checked before the name, so a name mismatch
        // is only reported for a certificate that passed everything else.
        match self
            .0
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
        {
            Err(rustls::Error::InvalidCertificate(
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
            )) => Ok(ServerCertVerified::assertion()),
            other => other,
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}

/// Sets up TLS for tokio-postgres, and remembers whether it did, how much of the server it
/// checked, and whether the session can be bound to a SCRAM login.
#[derive(Clone)]
pub(crate) struct Connector {
    config: Option<Arc<ClientConfig>>,
    verification: Verification,
    opportunistic: Option<Arc<dyn ServerCertVerifier>>,
    used: Arc<AtomicBool>,
    /// Whether the certificate passed the opportunistic check.
    verified: Arc<AtomicBool>,
    bindable: Arc<AtomicBool>,
}

impl Connector {
    /// Whether a TLS session was set up through this connector.
    pub(crate) fn was_used(&self) -> bool {
        self.used.load(Ordering::Acquire)
    }

    /// The encryption of the session made through this connector: none if it made no TLS
    /// session, otherwise TLS with the verification that session actually got.
    pub(crate) fn encryption(&self) -> Encryption {
        if !self.was_used() {
            Encryption::None
        } else if self.verified.load(Ordering::Acquire) {
            Encryption::Tls(Verification::Ca)
        } else {
            Encryption::Tls(self.verification)
        }
    }

    /// Why a login through this connector was not bound to its TLS session, when the server
    /// accepted the login without channel binding.
    pub(crate) fn binding_problem(&self) -> ChannelBindingProblem {
        if !self.was_used() {
            ChannelBindingProblem::NotEncrypted
        } else if !self.bindable.load(Ordering::Acquire) {
            ChannelBindingProblem::UnsupportedCertificate
        } else {
            ChannelBindingProblem::NotOfferedByServer
        }
    }
}

impl Connector {
    /// A handshake with the server `domain`. Problems with the name are only reported once a
    /// handshake actually starts: a connection that never uses TLS doesn't care.
    pub(crate) fn handshake(&self, domain: &str) -> Handshake {
        Handshake {
            config: self.config.clone(),
            name: ServerName::try_from(domain.to_owned()).map_err(|_| domain.to_owned()),
            opportunistic: self.opportunistic.clone(),
            used: self.used.clone(),
            verified: self.verified.clone(),
            bindable: self.bindable.clone(),
        }
    }
}

/// One TLS handshake with one server.
pub(crate) struct Handshake {
    config: Option<Arc<ClientConfig>>,
    name: Result<ServerName<'static>, String>,
    opportunistic: Option<Arc<dyn ServerCertVerifier>>,
    used: Arc<AtomicBool>,
    verified: Arc<AtomicBool>,
    bindable: Arc<AtomicBool>,
}

impl TlsConnect<Socket> for Handshake {
    type Stream = TlsStream;
    type Error = HandshakeError;
    type Future = Pin<Box<dyn Future<Output = Result<TlsStream, HandshakeError>> + Send>>;

    fn connect(self, mut stream: Socket) -> Self::Future {
        Box::pin(async move {
            // From here on the socket carries encrypted bytes; the messages are read above TLS.
            let observer = stream.take_observer().map(|observer| observer.restart());
            let name = self
                .name
                .map_err(|name| HandshakeError(TlsErrorSource::InvalidName(name)))?;
            let config = self
                .config
                .ok_or(HandshakeError(TlsErrorSource::NotConfigured))?;
            let stream = tokio_rustls::TlsConnector::from(config)
                .connect(name.clone(), stream)
                .await
                .map_err(|err| HandshakeError(TlsErrorSource::Io(err)))?;
            let chain = stream.get_ref().1.peer_certificates().unwrap_or_default();
            if let Some(check) = &self.opportunistic {
                let passed = passes(check.as_ref(), chain, &name, UnixTime::now());
                self.verified.store(passed, Ordering::Release);
            }
            let binding = chain
                .first()
                .and_then(|certificate| binding::tls_server_end_point(certificate));
            self.bindable.store(binding.is_some(), Ordering::Release);
            self.used.store(true, Ordering::Release);
            Ok(TlsStream {
                stream: Box::new(stream),
                binding,
                observer,
            })
        })
    }
}

/// Whether the certificate `chain` the server presented, its own certificate first, passes
/// `check` for `name` at `now`.
fn passes(
    check: &dyn ServerCertVerifier,
    chain: &[CertificateDer<'_>],
    name: &ServerName<'_>,
    now: UnixTime,
) -> bool {
    match chain.split_first() {
        Some((end_entity, intermediates)) => check
            .verify_server_cert(end_entity, intermediates, name, &[], now)
            .is_ok(),
        None => false,
    }
}

/// A failed TLS handshake, as tokio-postgres reports it back to us.
#[derive(Debug)]
pub(crate) struct HandshakeError(TlsErrorSource);

#[derive(Debug)]
enum TlsErrorSource {
    InvalidName(String),
    NotConfigured,
    Io(io::Error),
}

impl HandshakeError {
    /// What the failure means for the user.
    pub(crate) fn to_tls_error(&self) -> TlsError {
        match &self.0 {
            TlsErrorSource::InvalidName(name) => TlsError::InvalidServerName(name.clone()),
            TlsErrorSource::NotConfigured => {
                TlsError::Handshake("TLS was not set up for this attempt".to_owned())
            }
            TlsErrorSource::Io(err) => handshake_error(err),
        }
    }
}

impl std::fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.to_tls_error().fmt(f)
    }
}

impl std::error::Error for HandshakeError {}

/// An established TLS session.
pub(crate) struct TlsStream {
    stream: Box<tokio_rustls::client::TlsStream<Socket>>,
    /// The `tls-server-end-point` channel binding: a hash of the server's certificate. `None`
    /// when its signature algorithm defines none.
    binding: Option<Vec<u8>>,
    /// Reads along with the server's messages (ADR 0018).
    observer: Option<Observer>,
}

impl AsyncRead for TlsStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let this = &mut *self;
        let polled = Pin::new(&mut *this.stream).poll_read(cx, buf);
        if let (Poll::Ready(Ok(())), Some(observer)) = (&polled, &mut this.observer) {
            observer.read(&buf.filled()[before..]);
        }
        polled
    }
}

impl AsyncWrite for TlsStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        let polled = Pin::new(&mut *this.stream).poll_write(cx, buf);
        if let (Poll::Ready(Ok(written)), Some(observer)) = (&polled, &mut this.observer) {
            observer.wrote(&buf[..*written]);
        }
        polled
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.stream).poll_shutdown(cx)
    }
}

impl tokio_postgres::tls::TlsStream for TlsStream {
    fn channel_binding(&self) -> ChannelBinding {
        match &self.binding {
            Some(hash) => ChannelBinding::tls_server_end_point(hash.clone()),
            None => ChannelBinding::none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{TLS_SERVER_NAME, TestCertificates};
    use rustls::NamedGroup;

    fn settings(mode: SslMode) -> TlsSettings {
        TlsSettings {
            mode,
            ..TlsSettings::default()
        }
    }

    /// `(tokio-postgres mode, verification, has TLS setup)` for each attempt.
    fn shape(attempts: &[Attempt]) -> Vec<(PgSslMode, Verification, bool)> {
        attempts
            .iter()
            .map(|a| (a.mode, a.verification, a.config.is_some()))
            .collect()
    }

    /// Whether each attempt checks the certificate without refusing it.
    fn opportunistic(attempts: &[Attempt]) -> Vec<bool> {
        attempts.iter().map(|a| a.opportunistic.is_some()).collect()
    }

    fn plan_err(settings: &TlsSettings, defaults: Option<&Path>) -> TlsError {
        match plan(settings, "db.test", defaults) {
            Ok(attempts) => panic!("expected an error, got {:?}", shape(&attempts)),
            Err(err) => err,
        }
    }

    #[test]
    fn each_sslmode_plans_libpq_attempts() {
        use PgSslMode::{Disable, Prefer, Require};
        let certs = TestCertificates::create().unwrap();
        let none = Verification::None;
        let cases = [
            (SslMode::Disable, vec![(Disable, none, false)]),
            (
                SslMode::Allow,
                vec![(Disable, none, false), (Require, none, true)],
            ),
            (
                SslMode::Prefer,
                vec![(Prefer, none, true), (Disable, none, false)],
            ),
            (SslMode::Require, vec![(Require, none, true)]),
        ];
        for (mode, expected) in cases {
            let attempts = plan(&settings(mode), "db.test", None).unwrap();
            assert_eq!(shape(&attempts), expected, "{mode}");
            // Without a root certificate, nothing is checked.
            assert!(!opportunistic(&attempts).contains(&true), "{mode}");
        }
        for (mode, verification) in [
            (SslMode::Require, Verification::Ca),
            (SslMode::VerifyCa, Verification::Ca),
            (SslMode::VerifyFull, Verification::Full),
        ] {
            let mut settings = settings(mode);
            settings.root_cert = Some(certs.ca_cert());
            let attempts = plan(&settings, "db.test", None).unwrap();
            assert_eq!(
                shape(&attempts),
                vec![(Require, verification, true)],
                "{mode}"
            );
        }
    }

    #[test]
    fn allow_and_prefer_check_the_server_when_a_root_certificate_is_available() {
        use PgSslMode::{Disable, Prefer, Require};
        let certs = TestCertificates::create().unwrap();
        let none = Verification::None;
        let defaults = tempfile::tempdir().unwrap();
        fs::copy(certs.ca_cert(), defaults.path().join("root.crt")).unwrap();

        for (mode, expected, checked) in [
            (
                SslMode::Allow,
                vec![(Disable, none, false), (Require, none, true)],
                vec![false, true],
            ),
            (
                SslMode::Prefer,
                vec![(Prefer, none, true), (Disable, none, false)],
                vec![true, false],
            ),
        ] {
            // A named root certificate, and libpq's default file.
            let mut named = settings(mode);
            named.root_cert = Some(certs.ca_cert());
            for (settings, dir) in [(named, None), (settings(mode), Some(defaults.path()))] {
                let attempts = plan(&settings, "db.test", dir).unwrap();
                // The attempts are the same as without a root certificate: the check never
                // refuses a certificate, so it never adds or removes a fallback.
                assert_eq!(shape(&attempts), expected, "{mode}");
                assert_eq!(opportunistic(&attempts), checked, "{mode}");
            }
        }

        // `require` and the verifying modes refuse what they check: no opportunistic check.
        for mode in [SslMode::Require, SslMode::VerifyCa, SslMode::VerifyFull] {
            let mut settings = settings(mode);
            settings.root_cert = Some(certs.ca_cert());
            let attempts = plan(&settings, "db.test", None).unwrap();
            assert_eq!(opportunistic(&attempts), [false], "{mode}");
        }
    }

    #[test]
    fn allow_and_prefer_read_the_root_certificate_like_require() {
        let certs = TestCertificates::create().unwrap();
        let missing = certs.dir().join("missing.pem");
        for mode in [SslMode::Allow, SslMode::Prefer] {
            // A root certificate named explicitly must exist, as for every mode.
            let mut named = settings(mode);
            named.root_cert = Some(missing.clone());
            let err = plan_err(&named, None);
            assert!(
                matches!(&err, TlsError::ReadFile { file: CertFile::RootCertificate, path, .. }
                    if path == &missing),
                "{mode}: {err}"
            );
            // A root certificate that holds nothing usable is an error too.
            named.root_cert = Some(certs.client_key());
            let err = plan_err(&named, None);
            assert!(
                matches!(
                    err,
                    TlsError::InvalidFile {
                        file: CertFile::RootCertificate,
                        ..
                    }
                ),
                "{mode}: {err}"
            );
            // So is an unusable revocation list next to the root certificate.
            let mut with_crl = settings(mode);
            with_crl.root_cert = Some(certs.ca_cert());
            with_crl.crl = Some(certs.ca_cert());
            let err = plan_err(&with_crl, None);
            assert!(
                matches!(
                    err,
                    TlsError::InvalidFile {
                        file: CertFile::RevocationList,
                        ..
                    }
                ),
                "{mode}: {err}"
            );
        }
    }

    /// The opportunistic check of `prefer` with `root` as the root certificate.
    fn opportunistic_check(root: PathBuf, crl: Option<PathBuf>) -> Arc<dyn ServerCertVerifier> {
        let mut settings = settings(SslMode::Prefer);
        settings.root_cert = Some(root);
        settings.crl = crl;
        let attempts = plan(&settings, TLS_SERVER_NAME, None).unwrap();
        attempts[0].opportunistic.clone().unwrap()
    }

    #[test]
    fn the_opportunistic_check_is_verify_ca() {
        let certs = TestCertificates::create().unwrap();
        let chain = read_certificates(CertFile::RootCertificate, &certs.server_cert()).unwrap();
        let now = UnixTime::now();
        let name = |host: &str| ServerName::try_from(host.to_owned()).unwrap();

        let trusted = opportunistic_check(certs.ca_cert(), None);
        assert!(passes(
            trusted.as_ref(),
            &chain,
            &name(TLS_SERVER_NAME),
            now
        ));
        // The host name is not checked, as in `verify-ca`.
        assert!(passes(trusted.as_ref(), &chain, &name("127.0.0.1"), now));
        assert!(passes(trusted.as_ref(), &chain, &name("other.test"), now));
        // A server that presents no certificate passes nothing.
        assert!(!passes(trusted.as_ref(), &[], &name(TLS_SERVER_NAME), now));

        // Not signed by the root certificate.
        let untrusted = opportunistic_check(certs.other_ca_cert(), None);
        assert!(!passes(
            untrusted.as_ref(),
            &chain,
            &name(TLS_SERVER_NAME),
            now
        ));
        // Revoked by the revocation list.
        let revoked = opportunistic_check(certs.ca_cert(), Some(certs.revoking_crl()));
        assert!(!passes(
            revoked.as_ref(),
            &chain,
            &name(TLS_SERVER_NAME),
            now
        ));
    }

    #[test]
    fn a_session_reports_the_verification_it_got() {
        let certs = TestCertificates::create().unwrap();
        let mut settings = settings(SslMode::Prefer);
        settings.root_cert = Some(certs.ca_cert());
        let attempts = plan(&settings, "db.test", None).unwrap();

        // Without TLS: not encrypted, whatever the attempt planned.
        for attempt in &attempts {
            assert_eq!(attempt.connector().encryption(), Encryption::None);
        }
        // TLS whose certificate failed the check: encrypted, not verified.
        let connector = attempts[0].connector();
        connector.used.store(true, Ordering::Release);
        assert_eq!(connector.encryption(), Encryption::Tls(Verification::None));
        // TLS whose certificate passed it: verified like `verify-ca`.
        connector.verified.store(true, Ordering::Release);
        assert_eq!(connector.encryption(), Encryption::Tls(Verification::Ca));
        // Each connection keeps its own result: the next one starts unverified.
        let next = attempts[0].connector();
        next.used.store(true, Ordering::Release);
        assert_eq!(next.encryption(), Encryption::Tls(Verification::None));

        // A refusing mode reports what it checked.
        let mut settings = settings.clone();
        settings.mode = SslMode::VerifyFull;
        let connector = plan(&settings, "db.test", None).unwrap()[0].connector();
        connector.used.store(true, Ordering::Release);
        assert_eq!(connector.encryption(), Encryption::Tls(Verification::Full));
    }

    #[test]
    fn every_tls_attempt_prefers_post_quantum_key_exchange() {
        let certs = TestCertificates::create().unwrap();
        for mode in [
            SslMode::Allow,
            SslMode::Prefer,
            SslMode::Require,
            SslMode::VerifyCa,
            SslMode::VerifyFull,
        ] {
            let mut settings = settings(mode);
            settings.root_cert = Some(certs.ca_cert());
            let attempts = plan(&settings, "db.test", None).unwrap();
            let configs: Vec<_> = attempts.iter().filter_map(|a| a.config.as_ref()).collect();
            assert_eq!(configs.len(), 1, "{mode}");
            for config in configs {
                let groups: Vec<_> = config
                    .crypto_provider()
                    .kx_groups
                    .iter()
                    .map(|group| group.name())
                    .collect();
                // The hybrid group first, then classical ones for servers without it.
                assert_eq!(groups.first(), Some(&NamedGroup::X25519MLKEM768), "{mode}");
                for classical in [NamedGroup::X25519, NamedGroup::secp256r1] {
                    assert!(groups.contains(&classical), "{mode}: {groups:?}");
                }
            }
        }
    }

    #[test]
    fn unix_sockets_never_use_tls() {
        let attempts = plan(&settings(SslMode::VerifyFull), "/run/postgresql", None).unwrap();
        assert_eq!(
            shape(&attempts),
            vec![(PgSslMode::Disable, Verification::None, false)]
        );
    }

    #[test]
    fn attempts_say_whether_they_force_tls() {
        let attempts = plan(&settings(SslMode::Allow), "db.test", None).unwrap();
        assert_eq!(attempts[0].forces_tls(), Some(false));
        assert_eq!(attempts[1].forces_tls(), Some(true));
        let attempts = plan(&settings(SslMode::Prefer), "db.test", None).unwrap();
        assert_eq!(attempts[0].forces_tls(), None);
        assert!(!attempts[0].connector().was_used());
    }

    #[test]
    fn checking_modes_need_a_root_certificate() {
        let empty = tempfile::tempdir().unwrap();
        for mode in [SslMode::VerifyCa, SslMode::VerifyFull] {
            for defaults in [None, Some(empty.path())] {
                let err = plan_err(&settings(mode), defaults);
                assert!(matches!(err, TlsError::NoRootCertificate), "{mode}: {err}");
                assert!(err.to_string().contains(SYSTEM_ROOT_CERT), "{err}");
            }
        }
    }

    #[test]
    fn default_files_are_used_when_they_exist() {
        let certs = TestCertificates::create().unwrap();
        let defaults = tempfile::tempdir().unwrap();
        let dir = defaults.path();
        fs::copy(certs.ca_cert(), dir.join("root.crt")).unwrap();

        // A default root certificate makes `require` check the server, as in libpq.
        let attempts = plan(&settings(SslMode::Require), "db.test", Some(dir)).unwrap();
        assert_eq!(attempts[0].verification, Verification::Ca);
        let attempts = plan(&settings(SslMode::VerifyFull), "db.test", Some(dir)).unwrap();
        assert_eq!(attempts[0].verification, Verification::Full);

        // A default client certificate needs its default key.
        fs::copy(certs.client_cert(), dir.join("postgresql.crt")).unwrap();
        let err = plan_err(&settings(SslMode::Require), Some(dir));
        assert!(
            matches!(&err, TlsError::ReadFile { file: CertFile::ClientKey, path, .. }
                if path == &dir.join("postgresql.key")),
            "{err}"
        );
        fs::copy(certs.client_key(), dir.join("postgresql.key")).unwrap();
        plan(&settings(SslMode::Require), "db.test", Some(dir)).unwrap();

        // A default revocation list is read too, and must be valid.
        fs::write(dir.join("root.crl"), "not a revocation list").unwrap();
        let err = plan_err(&settings(SslMode::VerifyCa), Some(dir));
        assert!(
            matches!(
                err,
                TlsError::InvalidFile {
                    file: CertFile::RevocationList,
                    ..
                }
            ),
            "{err}"
        );
        fs::copy(certs.revoking_crl(), dir.join("root.crl")).unwrap();
        plan(&settings(SslMode::VerifyCa), "db.test", Some(dir)).unwrap();
    }

    #[test]
    fn named_files_must_exist_and_be_usable() {
        let certs = TestCertificates::create().unwrap();
        let missing = certs.dir().join("missing.pem");
        let garbage = certs.dir().join("garbage.pem");
        fs::write(&garbage, "-----BEGIN CERTIFICATE-----\nnot base64!\n").unwrap();
        let only_key = certs.client_key();

        let with = |configure: &dyn Fn(&mut TlsSettings)| {
            let mut settings = settings(SslMode::VerifyFull);
            settings.root_cert = Some(certs.ca_cert());
            configure(&mut settings);
            plan_err(&settings, None)
        };
        type Configure<'a> = &'a dyn Fn(&mut TlsSettings);
        let cases: [(Configure<'_>, CertFile, bool); 7] = [
            (
                &|s| s.root_cert = Some(missing.clone()),
                CertFile::RootCertificate,
                true,
            ),
            (
                &|s| s.root_cert = Some(garbage.clone()),
                CertFile::RootCertificate,
                false,
            ),
            (
                &|s| s.root_cert = Some(only_key.clone()),
                CertFile::RootCertificate,
                false,
            ),
            (
                &|s| s.crl = Some(missing.clone()),
                CertFile::RevocationList,
                true,
            ),
            (
                &|s| s.crl = Some(certs.ca_cert()),
                CertFile::RevocationList,
                false,
            ),
            (
                &|s| s.client_cert = Some(missing.clone()),
                CertFile::ClientCertificate,
                true,
            ),
            (
                &|s| {
                    s.client_cert = Some(certs.client_cert());
                    s.client_key = Some(certs.ca_cert());
                },
                CertFile::ClientKey,
                false,
            ),
        ];
        for (i, (configure, expected, unreadable)) in cases.into_iter().enumerate() {
            let err = with(configure);
            let (file, read) = match &err {
                TlsError::ReadFile { file, .. } => (*file, true),
                TlsError::InvalidFile { file, .. } => (*file, false),
                other => panic!("case {i}: {other}"),
            };
            assert_eq!((file, read), (expected, unreadable), "case {i}: {err}");
            assert!(err.to_string().contains(&expected.to_string()), "{err}");
        }
    }

    #[test]
    fn a_client_key_that_does_not_match_the_certificate_is_refused() {
        let certs = TestCertificates::create().unwrap();
        let other = TestCertificates::create().unwrap();
        let mut settings = settings(SslMode::Require);
        settings.client_cert = Some(certs.client_cert());
        settings.client_key = Some(other.client_key());
        let err = plan_err(&settings, None);
        assert!(
            matches!(&err, TlsError::InvalidFile { file: CertFile::ClientKey, path, .. }
                if path == &other.client_key()),
            "{err}"
        );
    }

    #[test]
    fn system_means_the_systems_authorities_not_a_file() {
        let mut settings = settings(SslMode::VerifyFull);
        settings.root_cert = Some(PathBuf::from(SYSTEM_ROOT_CERT));
        match plan(&settings, "db.test", None) {
            Ok(attempts) => assert_eq!(attempts[0].verification, Verification::Full),
            // A machine without any system certificates.
            Err(err) => assert!(matches!(err, TlsError::NoRootCertificate), "{err}"),
        }
    }

    #[test]
    fn system_roots_refuse_every_sslmode_but_verify_full_as_libpq_does() {
        for mode in SslMode::ALL {
            let mut settings = settings(mode);
            settings.root_cert = Some(PathBuf::from(SYSTEM_ROOT_CERT));
            // libpq checks the settings before it connects, so Unix sockets, which never use
            // TLS, are no exception.
            for host in ["db.test", "/run/postgresql"] {
                let result = plan(&settings, host, None);
                if mode == SslMode::VerifyFull {
                    match result {
                        Ok(attempts) if host.starts_with('/') => {
                            assert_eq!(
                                shape(&attempts),
                                [(PgSslMode::Disable, Verification::None, false)]
                            );
                        }
                        Ok(attempts) => assert_eq!(
                            shape(&attempts),
                            [(PgSslMode::Require, Verification::Full, true)]
                        ),
                        // A machine without any system certificates.
                        Err(err) => assert!(matches!(err, TlsError::NoRootCertificate), "{err}"),
                    }
                    continue;
                }
                match result {
                    Err(TlsError::WeakSslMode(weak)) => assert_eq!(weak, mode, "{host}"),
                    Err(err) => panic!("{mode} {host}: unexpected error {err}"),
                    Ok(attempts) => panic!("{mode} {host}: planned {:?}", shape(&attempts)),
                }
            }
        }
        let message = TlsError::WeakSslMode(SslMode::VerifyCa).to_string();
        assert!(message.contains("`verify-ca`"), "{message}");
        assert!(message.contains("`verify-full`"), "{message}");
        assert!(message.contains(SYSTEM_ROOT_CERT), "{message}");
    }

    #[test]
    fn only_the_exact_value_system_means_the_systems_authorities() {
        // `System` or `./system` name a file, as in libpq, so the sslmode is not restricted.
        for name in ["System", "./system"] {
            let mut settings = settings(SslMode::Require);
            settings.root_cert = Some(PathBuf::from(name));
            let err = plan_err(&settings, None);
            assert!(
                matches!(
                    err,
                    TlsError::ReadFile {
                        file: CertFile::RootCertificate,
                        ..
                    }
                ),
                "{name}: {err}"
            );
        }
    }

    #[test]
    fn handshake_failures_say_what_was_wrong_with_the_certificate() {
        let cases = [
            (
                CertificateError::UnknownIssuer,
                CertificateProblem::UnknownIssuer,
            ),
            (
                CertificateError::NotValidForName,
                CertificateProblem::NameMismatch,
            ),
            (CertificateError::Expired, CertificateProblem::Expired),
            (
                CertificateError::NotValidYet,
                CertificateProblem::NotYetValid,
            ),
            (CertificateError::Revoked, CertificateProblem::Revoked),
        ];
        for (cause, expected) in cases {
            let io = io::Error::new(
                io::ErrorKind::InvalidData,
                rustls::Error::InvalidCertificate(cause),
            );
            match handshake_error(&io) {
                TlsError::ServerCertificate(problem) => {
                    assert!(!problem.to_string().is_empty());
                    assert_eq!(problem, expected);
                }
                other => panic!("{other}"),
            }
        }
        let other = io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(CertificateError::BadSignature),
        );
        assert!(matches!(
            handshake_error(&other),
            TlsError::ServerCertificate(CertificateProblem::Other(_))
        ));
        let alert = io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::AlertReceived(rustls::AlertDescription::HandshakeFailure),
        );
        assert!(matches!(handshake_error(&alert), TlsError::Handshake(_)));
        let reset = io::Error::from(io::ErrorKind::ConnectionReset);
        assert!(matches!(handshake_error(&reset), TlsError::Handshake(_)));
    }

    #[test]
    fn handshake_errors_before_the_handshake() {
        let invalid = HandshakeError(TlsErrorSource::InvalidName("bad name".into()));
        assert!(matches!(
            invalid.to_tls_error(),
            TlsError::InvalidServerName(name) if name == "bad name"
        ));
        assert!(invalid.to_string().contains("bad name"));
        let unconfigured = HandshakeError(TlsErrorSource::NotConfigured);
        assert!(matches!(
            unconfigured.to_tls_error(),
            TlsError::Handshake(_)
        ));
    }

    #[test]
    fn a_failed_binding_is_explained_by_the_session() {
        let attempts = plan(&settings(SslMode::Require), "db.test", None).unwrap();
        let connector = attempts[0].connector();
        assert_eq!(
            connector.binding_problem(),
            ChannelBindingProblem::NotEncrypted
        );
        connector.used.store(true, Ordering::Release);
        assert_eq!(
            connector.binding_problem(),
            ChannelBindingProblem::UnsupportedCertificate
        );
        connector.bindable.store(true, Ordering::Release);
        assert_eq!(
            connector.binding_problem(),
            ChannelBindingProblem::NotOfferedByServer
        );
        for problem in [
            ChannelBindingProblem::NotEncrypted,
            ChannelBindingProblem::UnsupportedCertificate,
            ChannelBindingProblem::NotOfferedByServer,
        ] {
            assert!(!problem.to_string().is_empty());
        }
    }

    #[test]
    fn encryption_orders_from_weakest_to_strongest() {
        let levels = [
            Encryption::None,
            Encryption::Tls(Verification::None),
            Encryption::Tls(Verification::Ca),
            Encryption::Tls(Verification::Full),
        ];
        assert!(levels.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(!Encryption::None.is_encrypted());
        assert!(levels[1..].iter().all(|e| e.is_encrypted()));
    }
}
