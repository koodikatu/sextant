# ADR 0009: PostgreSQL connection layer: rustls, two sessions, cancellable operations

- Status: accepted; the crypto provider is amended by ADR 0012
- Date: 2026-12-09

## Context

ADR 0002 chose `tokio-postgres` on a Tokio runtime owned by `sextant-pg`. To connect from a
profile, that layer needs TLS for every libpq `sslmode`, the separate metadata session the rules
ask for (§3), a cancel that sends a real PostgreSQL cancel request (§2), and errors and health
information the UI can act on.

`tokio-postgres` leaves TLS to a pluggable connector and only knows three modes (`disable`,
`prefer`, `require`). Users bring settings from libpq (`psql`, `pg_service.conf`, connection
URIs), so the other modes and libpq's certificate defaults have to behave as they do there.

A PostgreSQL cancel request stops whatever the server process is running when it arrives, not a
particular statement. `tokio-postgres` pipelines statements on one client, so a late cancel
could stop the next statement instead of the one the user meant.

## Decision

- **TLS with rustls**, through our own `tokio-postgres` connector. No OpenSSL, no system TLS
  library, and the same behaviour on macOS and Linux. The crypto provider was *ring*; ADR 0012
  replaces it with aws-lc-rs for post-quantum key exchange.
- **libpq's `sslmode` semantics, implemented in `sextant-pg`:** `allow` tries without TLS and
  falls back to TLS when the server refuses; `prefer` does the reverse, and also goes on
  without TLS when the TLS handshake fails, as libpq does in every supported version (a
  downgrade, but `prefer` never protects against an active attacker, and the session reports
  that it is not encrypted); `require` checks the server like `verify-ca` when a root
  certificate is available; `verify-ca` checks the chain but not the host name; `verify-full`
  checks both. With `allow` and `prefer`, a root certificate also makes Sextant check the
  server like `verify-ca`, as libpq does, but never refuse it (see below). Root certificate,
  revocation list and client certificate default to libpq's files in `~/.postgresql` when
  they exist; `sslrootcert=system` trusts the operating system's
  authorities (see below for the `sslmode` it needs). Files named explicitly must exist. Unix
  sockets never use TLS.
- **`sslrootcert=system` needs `verify-full`, as in libpq 16 and later.** Every weaker
  `sslmode` (`disable`, `allow`, `prefer`, `require`, `verify-ca`) is refused before
  connecting, with an error that says to use `verify-full`; this holds for Unix sockets too,
  since libpq checks it when it reads the settings. Importing a connection string or service
  entry with `sslrootcert=system` and no `sslmode` gives `verify-full`, libpq's default for
  it; saved profiles always store an `sslmode`. We considered accepting the weak modes and
  documenting the difference, and chose to refuse:
  - The operating system trusts authorities that sign certificates for any public host name,
    so checking only the chain (`verify-ca`, or `require` with a root certificate) proves next
    to nothing: anyone can buy a certificate those authorities sign. A user who picks
    `system` with such a mode most likely expects real verification and would silently get
    almost none.
  - Under `allow` and `prefer`, accepting it would also contradict this ADR's rule that a root
    certificate only ever raises the verification a session reports: it would report CA
    verification that means little.
  - Matching libpq keeps a setting that works in `psql` working here, and a setting `psql`
    refuses refused here, with the same fix.
  - The cost is small: the error names the fix, and `system` has no other use than verifying
    public servers, which is what `verify-full` does.
- **A root certificate never weakens `allow` or `prefer`.** libpq decides whether to check the
  server from the root certificate, not from the `sslmode`: when one is available (named, or
  `~/.postgresql/root.crt`), it checks the server like `verify-ca` in every mode,
  and refuses a certificate the root certificate doesn't trust. Under `prefer` the refused
  handshake then leads to a session *without* TLS; under `allow` the connection fails. Sextant
  checks the certificate the same way, and a session whose certificate passes reports CA
  verification. It deliberately differs on a certificate that fails: the TLS session goes on,
  and reports that the server was not verified, exactly as without a root certificate.
  - Matching libpq would trade an encrypted session for a plain-text one. Against an active
    attacker that changes nothing: `prefer` can always be pushed to plain text by refusing
    TLS, and an unverified session never claims more than it has. Against a passive
    eavesdropper it is strictly worse: queries and results become readable, a `password`
    login sends the password itself, and an `md5` one a hash that can be attacked offline.
    What usually triggers it is innocent: a default `root.crt` for one set of servers, and
    the default `prefer` to another server with a self-signed certificate (a local or
    development server, for example). libpq silently turns those sessions to plain text.
  - An unverified TLS session also keeps SCRAM channel binding, so a man in the middle still
    can't relay a SCRAM login. A plain-text session can't be bound.
  - Under `allow`, the server has already refused the session without TLS, so failing gains
    nothing either. Treating both modes alike keeps one rule: in `allow` and `prefer`, a root
    certificate only ever raises the verification a session reports.
  - Users who want a certificate refused use `verify-ca`, `verify-full`, or `require` with a
    root certificate, all of which behave as in libpq.

  The certificate is checked after the handshake, with the same verifier as `verify-ca`, so a
  failed check doesn't cost another connection attempt.
- **The connector records whether a TLS session was made, and how much of the server it
  checked**, so every session reports the `Encryption` it actually got: none, or TLS with no,
  CA or full verification. The UI shows this.
- **Each connection has two sessions**: the user's and a metadata session. The metadata session
  starts with `default_transaction_read_only=on` (a startup option, not SQL) and its own
  `application_name`, so it can't write and is easy to tell apart in `pg_stat_activity`.
- **Work is an `Operation`**: a task on the runtime whose result comes back through a one-shot
  channel that any executor can await, with one `cancel()`. Connection attempts are cancelled
  by abandoning the task. Statements are cancelled with a cancel request. **A session runs one
  operation at a time**, and the next one waits until the previous operation's cancel requests
  have been delivered, so a cancel can never hit a later statement.
- **A cancel request is sent again until the operation ends.** The server ignores a cancel
  request that arrives while its process waits for a statement, and an operation counts as
  running from the moment it has its turn, before its statement reaches the server. So the
  request is repeated after 100 ms, then at doubling intervals up to every 2 s, until the
  operation finishes. A statement that finishes before any request reaches it keeps its
  result: it did its work, and the operation reports that.
- **Typed errors.** `ConnectError` tells apart configuration, missing password,
  authentication, TLS, network, timeout and other server errors; `QueryError` and `LostReason`
  do the same for statements and lost sessions. Logs record only a stable category, never the
  server's text, host, user or database.
- **Health is watched, reconnecting is not automatic.** Each session's connection task reports
  when the connection ends, and why. Sextant never reconnects by itself, because a new session
  silently loses the user's transaction and session state. The user reconnects explicitly.
- **Connection options are checked up front.** Of libpq's other options, those Sextant supports
  are applied; any other option is an error rather than silently ignored.
- **Defaults chosen for a desktop client:** a 10 s connect timeout (libpq waits forever), and TCP
  keepalives after 60 s idle with 3 probes 10 s apart, so a vanished server is noticed in about
  a minute and a half.

## Consequences

- TLS behaves the same everywhere and needs no system libraries. Post-quantum key exchange
  came with ADR 0012.
- SCRAM password logins over TLS are bound to the TLS session (`SCRAM-SHA-256-PLUS` with
  `tls-server-end-point`), so a man in the middle can't relay them even when the server's
  certificate is not checked. The certificate hash is computed with `sha2`, not by the TLS crypto
  provider, so it does not depend on the provider and SHA-512 is available. `channel_binding`
  takes libpq's `disable`, `prefer` (the default) and `require`; with `require`, a connection
  that can't be bound fails with `ConnectError::ChannelBinding`. Certificates signed with
  Ed25519 or Ed448 have no hash for channel binding (RFC 5929), so logins to such servers are not
  bound.
- Statements on one session queue behind each other. Running statements in parallel needs more
  sessions, never pipelining on one.
- Tests of TLS start their own TLS-enabled container with a certificate authority made up per
  run (`TestServer::start_tls`); the shared test server stays plain, which also covers servers
  without TLS.
