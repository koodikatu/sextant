# ADR 0013: Query execution engine: client-side splitting, streaming through bounded channels

- Status: accepted
- Date: 2026-12-09

## Context

The editor runs a statement, a selection or a whole script. Each statement's result has to show
on its own: rows with their columns, a row count, the notices it raised, its timing, or an error
the editor can jump to. Results can be huge (millions of rows), so the first rows must show at
once and memory must stay bounded, and anything can be cancelled (development rules §2).

PostgreSQL's simple query protocol runs a whole script at once, but only in text format, with
the script's statements in one implicit transaction, and error positions relative to the whole
string. The extended protocol runs one statement at a time, binary values included, but needs
the script split first.

The issue suggested streaming with a portal and a fetch size. `tokio-postgres` (ADR 0002) only
keeps a portal across fetches inside an explicit transaction: it sends `Sync` after each
`Execute`, which ends the implicit transaction and closes the portal. Wrapping user statements in
`BEGIN`/`COMMIT` changes what they do: `VACUUM`, `CREATE DATABASE` and
`CREATE INDEX CONCURRENTLY` refuse to run, and the user's own `BEGIN`, `COMMIT` and `SET LOCAL`
stop meaning what they say. Fetching from the unnamed portal without `Sync` in between needs a
patched driver, and vendored code falls under the coverage gates, which allow no exclusion for
it (development rules §4).

## Decision

- **Scripts are split on the client, by `psql`'s lexical rules** (`sextant_pg::sql`): a `;`
  ends a statement unless it is in a string (`'...'`, `E'...'` with backslash escapes,
  `U&'...'`), a quoted identifier, a dollar-quoted string, a comment (nested `/* */` too),
  parentheses, or the `BEGIN ... END` body of a standard-SQL `CREATE FUNCTION` or
  `CREATE PROCEDURE`. `COPY ... FROM STDIN` takes its data from the following lines up to `\.`,
  as in `psql` scripts and `pg_dump` files. `standard_conforming_strings` is assumed on, as it
  has been by default since 9.1. Statement ranges are byte offsets into the editor's text, so a
  selection is split with offsets into the whole text, and `Script::position` maps offsets to
  lines and columns.
- **Each statement is sent alone through the extended protocol**: prepared, then executed, with
  its own implicit transaction unless the user opened one. `BEGIN`, `COMMIT`, `VACUUM` and
  `CREATE INDEX CONCURRENTLY` in a script do what they do in `psql`. `COPY ... FROM STDIN` sends
  the script's data; `COPY ... TO STDOUT` returns its lines as rows of one text column.
- **A script is one operation** (ADR 0009): it waits for the session's turn and keeps it until
  it ends, so nothing runs between its statements. It stops at the first statement that fails
  (configurable later). Cancelling sends a cancel request for the running statement and starts
  no further statement; a script cancelled while it waits never runs.
- **Results stream through bounded channels and the driver's flow control**, instead of a
  portal fetch size. The engine reads the driver's row stream and passes rows on in batches of
  everything that has arrived, up to 1,000 rows or 1 MiB, as soon as it is there. Events go to
  the UI through a channel four events deep. When the UI stops reading, the engine stops
  reading the driver, the driver stops reading the socket, and the server waits to send. A
  result of any size takes a few megabytes; the first rows of a 10-million-row query arrive in
  milliseconds. When a cancelled statement's rows are still on their way, the engine reads and
  drops them, so the server, which may be waiting to send, gets to the cancel.
- **Events, not callbacks**: `Session::execute` returns an `Execution`, whose `next()` any
  executor can await. Each statement has `Started`, then `Columns` and `Rows` if it returns
  rows, `Notice`s, and `Finished` with its row count and duration or a `Failure`; the last event
  is `Ended` with the outcome. Dropping an `Execution` does not stop the script, as with any
  operation.
- **Errors keep everything the server says**: SQLSTATE, severity, message, detail, hint,
  context, and the error position, which the engine maps from the statement's character count
  to the script's offset, line and column.
- **Notices go to the operation that has the session's turn.** The connection task passes
  them on only while an operation listens, so they never pile up, and never logs them.
- **One place decides each column's wire format** (`value::requested_formats`). Today it asks for
  binary everywhere, because the driver can't do otherwise; #55 makes it ask for text where the
  column's decoder needs it (ADR 0016).

## Consequences

- Statement boundaries are found by the client. A script `psql` splits the same way runs the
  same way; the splitter's rules are property-tested.
- Each statement costs two round trips (prepare, then execute), which is negligible next to
  the user's typing speed but shows in scripts of thousands of tiny statements.
- An unread result holds the session, and the server process waits in `ClientWrite`, as it
  would with a suspended portal. The UI has to keep reading, cancel, or let the user see that
  the session is busy.
- Without a fetch size there is no pause that frees the server process: a paused result keeps
  its snapshot and locks. If that turns out to matter, a patched driver (#55 is the natural
  place) can fetch from the unnamed portal with a row limit behind the same `Execution` API.
- Preparing a statement makes `tokio-postgres` look up result types it doesn't know (enums,
  domains, extension types) with a read-only catalog query on the same session. The engine
  hands those lookups to the metadata session instead (#60, ADR 0021).
