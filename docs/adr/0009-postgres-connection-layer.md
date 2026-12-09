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
  certificate is given; `verify-ca` checks the chain but not the host name; `verify-full`
  checks both. Root certificate, revocation list and client certificate default to libpq's
  files in `~/.postgresql` when they exist; `sslrootcert=system` trusts the operating system's
  authorities. Files named explicitly must exist. Unix sockets never use TLS.
- **The connector records whether a TLS session was made**, so every session reports its
  `Encryption`: none, or TLS with no, CA or full verification. The UI shows this.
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
