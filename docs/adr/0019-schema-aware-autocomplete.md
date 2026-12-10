# ADR 0019: Autocomplete analyzes SQL in the pg crate and suggests from a per-connection cache

- Status: accepted; the per-connection cache is replaced by the shared schema model of ADR 0022
- Date: 2026-12-09

## Context

The SQL editor (ADR 0015) needs completion of keywords, schemas, tables, columns and functions
(#20). Suggestions must depend on where the cursor is: after `o.` they are the columns of the
table aliased `o`; in `WHERE` they are the columns of the tables in scope. They must come
within one frame on a catalog of 10,000 tables, keep working when the connection is closed, and
never run anything on the user's SQL session (rules §2 and §6).

DBeaver's completion is slow on large catalogs, because it often queries the database while
you type. Its suggestions often ignore the statement's aliases or offer every object in the
database.

Three decisions had to be made: where the SQL is analyzed and the suggestions ranked; where
the schema model they come from lives; and how the editor shows them.

## Decision

- **Analysis and ranking are plain functions in the pg crate**, `sextant_pg::complete`. They
  have no UI or driver dependency and are built on the editor's PostgreSQL lexer (ADR 0015).
  - `context::analyze` lexes the statement around the cursor once. It finds the word being
    typed, the qualifier before a dot, the clause the cursor is in, and the tables, aliases,
    subqueries and `WITH` queries in scope at the cursor's nesting level. Every `;` ends a
    statement.
  - `complete` ranks suggestions from a `SchemaIndex` with a fuzzy matcher: exact and prefix
    matches first, then word starts, then substrings, then scattered letters that start at a
    word start.
  - Names are quoted as `quote_ident()` quotes them on the newest supported server. A key word
    that any supported version reserves is quoted, even where an older version doesn't need
    it: a script can run on any server, and needless quotes change nothing. On 16, that adds
    quotes to `json` and seven other SQL/JSON and `MERGE` words. An integration test checks
    this against every supported server.
  - It reports what the index lacks: the columns of a table in scope, or the objects of a
    schema that was named. The caller loads those and asks again.
- **The UI keeps one `SchemaCache` per saved connection** (`crates/ui/src/sql_editor/completion.rs`),
  loaded through the introspector on the metadata session (ADR 0011).
  - It starts with the search path, the list of schemas, and the objects of the schemas on the
    search path. The search path is the session default, read from `pg_settings.reset_val`,
    because the metadata session sets its own.
  - Columns and other schemas load the first time a suggestion needs them.
  - The cache stays in memory while the app runs, so completion works offline from what it
    has loaded.
  - "Refresh autocomplete" cancels the running loads and loads the same parts again. The old
    model stays in use until the new one is ready.
  - The cache is kept apart from the schema browser's tree (#15), which is being built at the
    same time. Sharing one model between the two is left to #99.
- **The popup is gpui-kit's completion menu.** `SqlCompletions` implements its
  `CompletionProvider`. Each keystroke copies the text and runs `complete` on a background
  thread, so typing never waits. If something needs loading, the provider waits for the cache
  (at most three rounds) and then shows what it has. Enter and Tab accept a suggestion,
  Up and Down choose, and Escape closes the popup. Ctrl-Space opens it without typing, and
  every command can be rebound.

## Consequences

- Suggestions are context-aware and quick. Measured with `cargo bench -p sextant-pg --bench
  complete` on 10,000 tables and 3,000 functions, one completion takes 0.2–1.6 ms depending on
  the query. The UI shows the result in the next frame.
- The analyzer is a heuristic, not a parser. Unusual SQL can get poorer suggestions, but never
  an error. Its behavior is pinned by a snapshot corpus of cursor positions.
- Completion keeps a second copy of part of the schema next to the browser's, until they are
  merged.
- Changes made by DDL show up after a refresh, not by themselves.
