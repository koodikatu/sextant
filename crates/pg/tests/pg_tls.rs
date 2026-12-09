//! TLS against a real server with TLS, for every supported major version: every `sslmode`,
//! certificate checks, client certificates, SCRAM channel binding, and cancelling over TLS.
//!
//! Each test starts its own TLS-enabled container (`TestServer::start_tls`), so the tests are
//! few and each covers a group of cases on one server.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use sextant_core::connection::SslMode;
use sextant_core::secret::Secret;
use sextant_pg::test_support::{
    self, CERT_USER, PLAIN_ONLY_USER, TLS_ONLY_USER, TLS_SERVER_NAME, TLS_USER_PASSWORD,
    TestDatabase, TestServer, TlsRelay, TlsTestServer,
};
use sextant_pg::tls::CertificateProblem;
use sextant_pg::{
    ChannelBinding, ChannelBindingProblem, ConnectError, ConnectParams, Connection, Encryption,
    QueryError, Runtime, Session, TlsError, Verification,
};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

async fn start() -> TestResult<(TlsTestServer, TestDatabase)> {
    let server = TestServer::start_tls(test_support::version()?).await?;
    let db = server.server().create_database().await?;
    Ok((server, db))
}

/// Parameters for the test database as `user`, with `mode` and the test CA as root
/// certificate for the modes that check the server.
fn params(
    server: &TlsTestServer,
    db: &TestDatabase,
    user: Option<&str>,
    mode: SslMode,
) -> ConnectParams {
    let mut params = db.connect_params();
    params.host = TLS_SERVER_NAME.to_owned();
    if let Some(user) = user {
        params.user = user.to_owned();
        params.password = Some(Secret::new(TLS_USER_PASSWORD));
    }
    params.tls.mode = mode;
    if matches!(mode, SslMode::VerifyCa | SslMode::VerifyFull) {
        params.tls.root_cert = Some(server.certificates().ca_cert());
    }
    params
}

async fn value(session: &Session, sql: &str) -> TestResult<String> {
    let rows = session.query_text(sql).await?;
    let value = rows.first().and_then(|row| row.first()).cloned().flatten();
    Ok(value.ok_or("no value")?)
}

/// Whether the server says the session is encrypted.
async fn server_sees_tls(session: &Session) -> TestResult<bool> {
    let ssl = value(
        session,
        "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()",
    )
    .await?;
    Ok(ssl == "t")
}

/// The encryption of both sessions, as the client and as the server see it.
async fn encryption_seen(connection: &Connection) -> TestResult<Vec<(Encryption, bool)>> {
    let mut seen = vec![(
        connection.encryption(),
        connection.encryption().is_encrypted(),
    )];
    for session in [connection.user(), connection.metadata()] {
        seen.push((session.encryption(), server_sees_tls(session).await?));
    }
    Ok(seen)
}

/// What [`encryption_seen`] returns when everything agrees on `expected`.
fn everywhere(expected: Encryption) -> Vec<(Encryption, bool)> {
    vec![(expected, expected.is_encrypted()); 3]
}

/// Changes made to connection parameters for one case of a test.
type Configure<'a> = &'a dyn Fn(&mut ConnectParams);

fn root_cert(params: &mut ConnectParams, path: PathBuf) {
    params.tls.root_cert = Some(path);
}

#[tokio::test]
async fn every_sslmode_against_a_server_with_tls() {
    let (server, db) = start().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let tls = |verification| Encryption::Tls(verification);

    for (mode, expected) in [
        (SslMode::Disable, Encryption::None),
        (SslMode::Allow, Encryption::None),
        (SslMode::Prefer, tls(Verification::None)),
        (SslMode::Require, tls(Verification::None)),
        (SslMode::VerifyCa, tls(Verification::Ca)),
        (SslMode::VerifyFull, tls(Verification::Full)),
    ] {
        let connection = runtime
            .connect(params(&server, &db, None, mode))
            .await
            .unwrap_or_else(|err| panic!("{mode}: {err:?}"));
        assert_eq!(
            encryption_seen(&connection).await.unwrap(),
            everywhere(expected),
            "{mode}"
        );
    }

    // `require` with a root certificate checks the server like `verify-ca`, as in libpq.
    let mut checked = params(&server, &db, None, SslMode::Require);
    root_cert(&mut checked, server.certificates().ca_cert());
    let connection = runtime.connect(checked).await.unwrap();
    assert_eq!(
        encryption_seen(&connection).await.unwrap(),
        everywhere(tls(Verification::Ca)),
        "require + root"
    );

    // `allow` falls back to TLS when the server refuses the plain-text session...
    let connection = runtime
        .connect(params(&server, &db, Some(TLS_ONLY_USER), SslMode::Allow))
        .await
        .unwrap();
    assert_eq!(
        encryption_seen(&connection).await.unwrap(),
        everywhere(tls(Verification::None)),
        "allow, TLS only"
    );
    assert_eq!(
        value(connection.user(), "SELECT current_user")
            .await
            .unwrap(),
        TLS_ONLY_USER
    );
    // ...and `prefer` falls back to plain text when the server refuses the TLS session.
    let connection = runtime
        .connect(params(&server, &db, Some(PLAIN_ONLY_USER), SslMode::Prefer))
        .await
        .unwrap();
    assert_eq!(
        encryption_seen(&connection).await.unwrap(),
        everywhere(Encryption::None),
        "prefer, plain only"
    );

    // Without a fallback, the server's refusal is an authentication error.
    for (user, mode) in [
        (TLS_ONLY_USER, SslMode::Disable),
        (PLAIN_ONLY_USER, SslMode::Require),
    ] {
        let err = runtime
            .connect(params(&server, &db, Some(user), mode))
            .await
            .unwrap_err();
        assert!(
            matches!(&err, ConnectError::Auth(e) if e.code == "28000"),
            "{user} {mode}: {err:?}"
        );
    }
}

/// A server that offers only the hybrid post-quantum key exchange X25519MLKEM768 refuses any
/// client that doesn't negotiate it, so every session starting proves Sextant negotiated it.
/// Only PostgreSQL 18 and later can offer the group (`ssl_groups`).
#[tokio::test]
async fn post_quantum_key_exchange_with_a_server_that_offers_only_that() {
    let major = test_support::version().unwrap();
    if major < test_support::POST_QUANTUM_MIN_VERSION {
        return;
    }
    let server = TestServer::start_tls_post_quantum_only(major)
        .await
        .unwrap();
    let db = server.server().create_database().await.unwrap();
    let runtime = Runtime::new().unwrap();

    for (mode, verification) in [
        (SslMode::Prefer, Verification::None),
        (SslMode::Require, Verification::None),
        (SslMode::VerifyFull, Verification::Full),
    ] {
        let connection = runtime
            .connect(params(&server, &db, None, mode))
            .await
            .unwrap_or_else(|err| panic!("{mode}: {err:?}"));
        assert_eq!(
            encryption_seen(&connection).await.unwrap(),
            everywhere(Encryption::Tls(verification)),
            "{mode}"
        );
    }
}

/// A server that accepts TLS but whose handshake Sextant can't complete: `prefer` goes on
/// without TLS, as libpq does, and says so. The modes that insist on TLS fail.
#[tokio::test]
async fn prefer_goes_without_tls_when_the_tls_handshake_fails() {
    let server = TestServer::start_tls_without_common_cipher(test_support::version().unwrap())
        .await
        .unwrap();
    let db = server.server().create_database().await.unwrap();
    let runtime = Runtime::new().unwrap();

    let connection = runtime
        .connect(params(&server, &db, None, SslMode::Prefer))
        .await
        .unwrap();
    assert_eq!(
        encryption_seen(&connection).await.unwrap(),
        everywhere(Encryption::None)
    );

    // The handshake really fails: without a fallback, that is the error.
    for mode in [SslMode::Require, SslMode::VerifyCa, SslMode::VerifyFull] {
        let err = runtime
            .connect(params(&server, &db, None, mode))
            .await
            .unwrap_err();
        assert!(
            matches!(err, ConnectError::Tls(TlsError::Handshake(_))),
            "{mode}: {err:?}"
        );
    }

    // A role that may only connect with TLS can't log in at all. `prefer` reports the refusal
    // of its last attempt, the one without TLS; `allow` the handshake of its last, with TLS.
    for (mode, refused) in [(SslMode::Prefer, true), (SslMode::Allow, false)] {
        let err = runtime
            .connect(params(&server, &db, Some(TLS_ONLY_USER), mode))
            .await
            .unwrap_err();
        let expected = match &err {
            ConnectError::Auth(e) => refused && e.code == "28000",
            ConnectError::Tls(TlsError::Handshake(_)) => !refused,
            _ => false,
        };
        assert!(expected, "{mode}: {err:?}");
    }
}

#[tokio::test]
async fn the_server_certificate_is_checked() {
    let (server, db) = start().await.unwrap();
    let certificates = server.certificates();
    let runtime = Runtime::new().unwrap();
    let rejected = |err: ConnectError| match err {
        ConnectError::Tls(TlsError::ServerCertificate(problem)) => problem,
        other => panic!("{other:?}"),
    };

    // Signed by an authority the client doesn't trust.
    for mode in [SslMode::VerifyCa, SslMode::VerifyFull, SslMode::Require] {
        let mut params = params(&server, &db, None, mode);
        root_cert(&mut params, certificates.other_ca_cert());
        let err = runtime.connect(params).await.unwrap_err();
        assert_eq!(rejected(err), CertificateProblem::UnknownIssuer, "{mode}");
    }

    // `allow` and `prefer` check the server too when a root certificate is available, as
    // libpq does, but never refuse it: an untrusted certificate leaves the session encrypted
    // and unverified (libpq would go on without TLS, or fail), never in plain text. `allow`
    // uses TLS only with a role the server refuses without it.
    let defaults = certificates.dir().join("root-only");
    std::fs::create_dir(&defaults).unwrap();
    std::fs::copy(certificates.ca_cert(), defaults.join("root.crt")).unwrap();
    for (mode, user) in [
        (SslMode::Prefer, None),
        (SslMode::Allow, Some(TLS_ONLY_USER)),
    ] {
        let tls = |verification| everywhere(Encryption::Tls(verification));
        let base = params(&server, &db, user, mode);
        let cases: [(&str, Configure<'_>, _); 6] = [
            (
                "trusted",
                &|p| root_cert(p, certificates.ca_cert()),
                tls(Verification::Ca),
            ),
            (
                "default root.crt",
                &|p| p.default_cert_dir = Some(defaults.clone()),
                tls(Verification::Ca),
            ),
            (
                "by address",
                &|p| {
                    root_cert(p, certificates.ca_cert());
                    p.host = "127.0.0.1".to_owned();
                },
                tls(Verification::Ca),
            ),
            (
                "untrusted",
                &|p| root_cert(p, certificates.other_ca_cert()),
                tls(Verification::None),
            ),
            (
                "revoked",
                &|p| {
                    root_cert(p, certificates.ca_cert());
                    p.tls.crl = Some(certificates.revoking_crl());
                },
                tls(Verification::None),
            ),
            (
                "no root",
                &|p| p.default_cert_dir = None,
                tls(Verification::None),
            ),
        ];
        for (case, configure, expected) in cases {
            let mut params = base.clone();
            configure(&mut params);
            let connection = runtime
                .connect(params)
                .await
                .unwrap_or_else(|err| panic!("{mode} {case}: {err:?}"));
            assert_eq!(
                encryption_seen(&connection).await.unwrap(),
                expected,
                "{mode} {case}"
            );
        }
    }
    // A server that accepts the session without TLS: `allow` never gets to check anything.
    let mut plain = params(&server, &db, None, SslMode::Allow);
    root_cert(&mut plain, certificates.ca_cert());
    let connection = runtime.connect(plain).await.unwrap();
    assert_eq!(
        encryption_seen(&connection).await.unwrap(),
        everywhere(Encryption::None)
    );

    // Issued for another host name: only `verify-full` minds.
    let mut by_address = params(&server, &db, None, SslMode::VerifyFull);
    by_address.host = "127.0.0.1".to_owned();
    let err = runtime.connect(by_address.clone()).await.unwrap_err();
    assert_eq!(rejected(err), CertificateProblem::NameMismatch);
    by_address.tls.mode = SslMode::VerifyCa;
    let connection = runtime.connect(by_address).await.unwrap();
    assert_eq!(connection.encryption(), Encryption::Tls(Verification::Ca));

    // Revoked by the certificate revocation list.
    let mut revoked = params(&server, &db, None, SslMode::VerifyFull);
    revoked.tls.crl = Some(certificates.revoking_crl());
    let err = runtime.connect(revoked).await.unwrap_err();
    assert_eq!(rejected(err), CertificateProblem::Revoked);

    // Modes that don't check the server accept any certificate.
    let mut unchecked = params(&server, &db, None, SslMode::Require);
    unchecked.host = "127.0.0.1".to_owned();
    let connection = runtime.connect(unchecked).await.unwrap();
    assert_eq!(connection.encryption(), Encryption::Tls(Verification::None));

    // A checking mode without any root certificate refuses to connect.
    let err = runtime
        .connect({
            let mut params = params(&server, &db, None, SslMode::VerifyFull);
            params.tls.root_cert = None;
            params
        })
        .await
        .unwrap_err();
    assert!(
        matches!(err, ConnectError::Tls(TlsError::NoRootCertificate)),
        "{err:?}"
    );
}

#[tokio::test]
async fn client_certificates_log_in_and_cancel_works_over_tls() {
    let (server, db) = start().await.unwrap();
    let certificates = server.certificates();
    let runtime = Runtime::new().unwrap();

    let mut with_cert = params(&server, &db, Some(CERT_USER), SslMode::VerifyFull);
    with_cert.password = None;
    with_cert.tls.client_cert = Some(certificates.client_cert());
    with_cert.tls.client_key = Some(certificates.client_key());
    let connection = runtime.connect(with_cert.clone()).await.unwrap();
    assert_eq!(
        value(connection.user(), "SELECT current_user")
            .await
            .unwrap(),
        CERT_USER
    );
    assert_eq!(
        value(connection.metadata(), "SELECT current_user")
            .await
            .unwrap(),
        CERT_USER
    );

    // The certificate and key are also found in libpq's default place.
    let mut defaults = with_cert.clone();
    defaults.tls.client_cert = None;
    defaults.tls.client_key = None;
    defaults.tls.root_cert = None;
    let dir = certificates.dir().join("defaults");
    std::fs::create_dir(&dir).unwrap();
    std::fs::copy(certificates.client_cert(), dir.join("postgresql.crt")).unwrap();
    std::fs::copy(certificates.client_key(), dir.join("postgresql.key")).unwrap();
    std::fs::copy(certificates.ca_cert(), dir.join("root.crt")).unwrap();
    defaults.default_cert_dir = Some(dir);
    let connection = runtime.connect(defaults).await.unwrap();
    assert_eq!(connection.encryption(), Encryption::Tls(Verification::Full));
    assert_eq!(
        value(connection.user(), "SELECT current_user")
            .await
            .unwrap(),
        CERT_USER
    );

    // Without the certificate, the server refuses the login.
    let mut without = with_cert.clone();
    without.tls.client_cert = None;
    without.tls.client_key = None;
    let err = runtime.connect(without).await.unwrap_err();
    assert!(
        matches!(&err, ConnectError::Auth(e) if e.code == "28000"),
        "{err:?}"
    );

    // Cancelling a statement on a TLS session sends the cancel request over TLS too.
    let connection = runtime
        .connect(params(&server, &db, None, SslMode::VerifyFull))
        .await
        .unwrap();
    let user = connection.user();
    let admin = db.connect().await.unwrap();
    let pid: i32 = value(user, "SELECT pg_backend_pid()")
        .await
        .unwrap()
        .parse()
        .unwrap();
    let sleeping = user.query_text("SELECT pg_sleep(60)");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let active: bool = admin
            .query_one(
                "SELECT count(*) > 0 FROM pg_stat_activity \
                 WHERE pid = $1 AND wait_event = 'PgSleep'",
                &[&pid],
            )
            .await
            .unwrap()
            .get(0);
        assert!(Instant::now() < deadline, "the statement never started");
        if active {
            break;
        }
        tokio::task::yield_now().await;
    }
    let started = Instant::now();
    sleeping.cancel();
    assert_eq!(sleeping.await, Err(QueryError::Canceled));
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(
        value(user, "SELECT 'still encrypted'").await.unwrap(),
        "still encrypted"
    );
    assert!(server_sees_tls(user).await.unwrap());
}

#[tokio::test]
async fn scram_logins_are_bound_to_the_tls_session() {
    let (server, db) = start().await.unwrap();
    let runtime = Runtime::new().unwrap();

    // `require` only connects when the server accepted SCRAM-SHA-256-PLUS and the binding:
    // tokio-postgres refuses any other login, and the server checks the binding against its
    // own certificate.
    for (user, mode) in [
        (None, SslMode::Require),
        (Some(TLS_ONLY_USER), SslMode::VerifyFull),
    ] {
        let mut bound = params(&server, &db, user, mode);
        bound.channel_binding = ChannelBinding::Require;
        let connection = runtime
            .connect(bound)
            .await
            .unwrap_or_else(|err| panic!("{user:?} {mode}: {err:?}"));
        assert!(connection.encryption().is_encrypted());
        assert!(server_sees_tls(connection.metadata()).await.unwrap());
    }

    // A man in the middle with a certificate of its own, which `sslmode=require` does not
    // check. The server sees a channel binding for the relay's certificate instead of its own,
    // so a bound login (the default, `prefer`) is refused: the server got SCRAM-SHA-256-PLUS
    // and checked it.
    let relay = TlsRelay::start(&server).await.unwrap();
    for user in [None, Some(TLS_ONLY_USER)] {
        let mut relayed = relay.connect_params(&db);
        if let Some(user) = user {
            relayed.user = user.to_owned();
            relayed.password = Some(Secret::new(TLS_USER_PASSWORD));
        }
        assert_eq!(relayed.channel_binding, ChannelBinding::Prefer);
        let err = runtime.connect(relayed.clone()).await.unwrap_err();
        assert!(
            matches!(&err, ConnectError::Server(e) | ConnectError::Auth(e)
                if e.message.contains("channel binding")),
            "{user:?}: {err:?}"
        );

        // Without channel binding, the relayed login goes through unnoticed.
        relayed.channel_binding = ChannelBinding::Disable;
        let connection = runtime.connect(relayed).await.unwrap();
        assert_eq!(connection.encryption(), Encryption::Tls(Verification::None));
    }

    // With `prefer` and the server's real root certificate, the relay's own certificate fails
    // the check: the session stays encrypted and says it is not verified, rather than going on
    // in plain text as libpq would.
    let mut relayed = relay.connect_params(&db);
    relayed.tls.mode = SslMode::Prefer;
    relayed.tls.root_cert = Some(server.certificates().ca_cert());
    relayed.channel_binding = ChannelBinding::Disable;
    let connection = runtime.connect(relayed).await.unwrap();
    assert_eq!(connection.encryption(), Encryption::Tls(Verification::None));
    assert_eq!(
        connection.user().encryption(),
        Encryption::Tls(Verification::None)
    );
    assert_eq!(
        connection.metadata().encryption(),
        Encryption::Tls(Verification::None)
    );

    // A login without a password can't be bound: `require` refuses it after the server
    // accepted it.
    let mut with_cert = params(&server, &db, Some(CERT_USER), SslMode::VerifyFull);
    with_cert.password = None;
    with_cert.tls.client_cert = Some(server.certificates().client_cert());
    with_cert.tls.client_key = Some(server.certificates().client_key());
    runtime.connect(with_cert.clone()).await.unwrap();
    with_cert.channel_binding = ChannelBinding::Require;
    let err = runtime.connect(with_cert).await.unwrap_err();
    assert!(
        matches!(
            err,
            ConnectError::ChannelBinding(ChannelBindingProblem::NotOfferedByServer)
        ),
        "{err:?}"
    );

    // `require` never falls back to a plain session: the TLS session the server refuses for
    // this role is the only attempt, so the refusal is what's reported.
    let mut plain_only = params(&server, &db, Some(PLAIN_ONLY_USER), SslMode::Allow);
    plain_only.channel_binding = ChannelBinding::Require;
    let err = runtime.connect(plain_only).await.unwrap_err();
    assert!(
        matches!(&err, ConnectError::Auth(e) if e.code == "28000"),
        "{err:?}"
    );
}
