# ADR 0016: Per-column result formats through a patched tokio-postgres

- Status: accepted
- Date: 2026-12-09

## Context

Each result column has a decoder that says which wire format it reads (ADR 0010): binary for the
types Sextant decodes, text for every other type. Text is the only readable form of a type
Sextant doesn't know (PostGIS and other extension types, geometric types, composites, `money`,
`tsvector`), and the only format of a type without a binary send function, such as `aclitem`.

The extended protocol's `Bind` message carries the result format codes: none (all text), one
for all columns, or one per column. `tokio-postgres` (ADR 0002) always sends one code, binary,
and has no API to choose. So the query engine (ADR 0013) received unknown types in binary and
could only show them as hex, and a column without a binary send function failed the whole
query on the server.

Options considered:

- **Run statements with an unknown column through the simple query protocol.** Every column
  then arrives as text, known types too, and the statement runs differently from all others
  (no `Bind`, a different error path). It also breaks the promise that known types arrive in
  their exact binary form.
- **Rewrite the user's SQL to cast unknown columns to `text`.** It changes the statement the
  user wrote, and the results' column types.
- **Patch `tokio-postgres`** with a method that takes the result formats. The change is small
  and has the same shape upstream could take.

## Decision

- **`tokio-postgres` is vendored in `third_party/tokio-postgres`**, release 0.7.19 with one
  patch, wired in through `[patch.crates-io]` and documented in `third_party/README.md`. The
  patch adds `Client::query_raw_with_result_formats`, which is `query_raw` with the `Bind`
  message's result format codes chosen by the caller. Everything else is the release as
  published; the patch is kept as `third_party/tokio-postgres.patch` so it can be reviewed,
  re-applied to a new release and proposed upstream.
- **`third_party` is excluded from the workspace.** The vendored crate builds as a dependency:
  our lints, formatting rules, tests and coverage gates apply to our code, not to upstream's.
  The patch is exercised by the PostgreSQL integration tests of `sextant-pg`.
- **The query engine requests each column in its decoder's format**
  (`value::requested_formats`, still the one place that decides it), and `RowDecoder` decodes
  each column in the format it requested.

## Consequences

- Unknown types show exactly what `psql` shows, through the same streaming path as every other
  result; a type without a binary send function no longer fails its query; known types still
  arrive in binary.
- Rows decoded with `RowDecoder` must be fetched with its `result_formats`: the driver's plain
  `query` methods still request binary for every column.
- We carry a patch until upstream offers the same: each `tokio-postgres` upgrade re-applies it,
  and Dependabot can no longer bump the crate on its own. Proposing the patch upstream is
  tracked separately.
- The vendored crate also opens the door to fetching from the unnamed portal with a row limit,
  which ADR 0013 leaves for later.
