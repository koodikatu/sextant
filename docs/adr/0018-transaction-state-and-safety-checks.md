# ADR 0018: Transaction state from the wire, manual commit, and safety checks

- Status: accepted; amends ADR 0009 (how sessions connect and cancel)
- Date: 2026-12-09

## Context

The rules (§2) ask that transaction state (auto-commit, an open transaction, uncommitted
changes) is always visible. Issue #22 adds that it must come from the server, not from parsing
SQL, and stay correct after errors in a transaction block. They also ask for confirmation
before destructive statements on protected connections, and for read-only connections that
PostgreSQL enforces.

PostgreSQL reports the transaction state in every `ReadyForQuery` message: `I` (idle), `T` (in
a block) or `E` (a failed block). `tokio-postgres` 0.7 reads that message but doesn't expose
the status, and has no hook to observe it. Parsing the SQL can't follow the state either: a
`COMMIT` in a failed block rolls back, a procedure can commit and open a new transaction, and
an error can end a statement at any point.

## Decision

- **Sextant opens the socket itself and observes the protocol.** `sextant-pg` connects the TCP
  or Unix socket (`Config::connect_raw`), applying the host, port and keepalive settings the
  driver used to apply. A small observer sits in the byte stream (on the raw socket, or above
  TLS once the handshake is done). It splits both directions into protocol frames without
  copying them and publishes:
  - the status of each `ReadyForQuery`;
  - the backend's process ID from `BackendKeyData`;
  - how many answers the server still owes: one per `Sync`, `Query` or `FunctionCall` the
    client sent. A `Sync` sent while the server is in COPY-in mode gets no answer and is not
    counted.

  An operation ends only once the server owes nothing, so the state is exact after each
  statement, also after an error that the driver reports before the server's `ReadyForQuery`.
  The observer never changes a byte. If the stream ends, the session is lost as before.
- **Cancel requests go to the recorded address.** `tokio-postgres` can't cancel over a socket
  it didn't open, so Sextant opens a fresh socket to the address the session connected to and
  sends the cancel request through `cancel_query_raw`, with the same TLS settings. Like
  libpq, it then waits for the server to close that connection before the session runs
  anything else. PostgreSQL signals the session's process twice (the process, then its
  process group), and a signal that arrives late would cancel the next statement instead.
- **`target_session_attrs` is checked from parameters the server reports** (`in_hot_standby`,
  `default_transaction_read_only`), with no SQL. A session that Sextant itself made read-only
  is not refused as `read-write` unless the server is a standby.
- **Read-only sessions are read-only on the server.** A read-only profile, and every metadata
  session, start with `-c default_transaction_read_only=on`, after the user's own options so it
  wins. The UI also refuses statements that would turn it off (`SET` and `SET SESSION
  CHARACTERISTICS ... READ WRITE`, `BEGIN READ WRITE`, `set_config`), since a user could
  otherwise undo it with one statement.
- **Manual commit works like psql's `AUTOCOMMIT off`.** When auto-commit is off and the session
  is idle, Sextant sends `BEGIN` before the next statement. Transaction control, and the
  statements PostgreSQL refuses in a block (`VACUUM`, `CREATE DATABASE`, `CREATE INDEX
  CONCURRENTLY` and others), run on their own, as psql does. The setting is per connection and
  lasts until the app quits. Auto-commit is on by default.
- **Uncommitted changes are asked of the server.** While a transaction is open, the metadata
  session reads `backend_xid` from `pg_stat_activity` for the user session's process ID. A
  transaction has an ID only once it has written. That is read-only catalog introspection on
  the metadata session, which the rules allow.
- **Destructive statements are found by a classifier on the SQL lexer.** It finds `DROP`,
  `TRUNCATE`, `UPDATE`/`DELETE` without a `WHERE` at their own level (also inside CTEs and
  `EXPLAIN ANALYZE`), and `ALTER TABLE ... DROP COLUMN`. It skips comments, strings, and the
  bodies of functions, procedures, rules, `DO` blocks and `PREPARE`. It names what each
  statement affects, so the confirmation can say so. A corpus of tricky cases, with snapshot
  and property tests, keeps it honest.
- **A connection is protected when its environment is production.** The confirmation follows
  the `safety.confirm_destructive_statements` setting, read at each check. (Amended in #89:
  each connection has an optional protected mark. Unset, it follows the environment as
  described here; set, it decides, so any connection can be protected and production can be
  left unprotected on purpose.)

## Consequences

- Transaction state, commit and rollback, and the warnings before closing an open transaction
  rest on what the server reports, and stay right after errors, savepoints and procedures that
  commit.
- `sextant-pg` owns socket setup: new connection settings that the driver used to apply
  (`host`, `port`, keepalives, `target_session_attrs`) have to be applied by
  Sextant. `socket2` is a new direct dependency, for keepalive settings; the driver already
  used it.
- The observer adds a small amount of work per message, without copies. The benchmarks of
  row decoding are not affected.
- Detecting destructive statements is a best effort on the client. PostgreSQL's privileges,
  and read-only mode for read-only connections, remain the real protection.
- If `tokio-postgres` ever exposes the `ReadyForQuery` status, the observer can be replaced by
  it. The owed-answers count would still be needed to know when an operation is fully answered.
