# ADR 0021: One schema model per connection, refreshed after DDL once it is committed

- Status: accepted
- Date: 2026-12-09

## Context

The schema browser (#15, ADR 0011) and autocompletion (#20, ADR 0019) were built at the same
time, and each kept its own copy of a connection's schema. Each loaded it on its own, so the
catalog was read twice. A refresh in one didn't reach the other. DDL that the user ran in an
editor showed up in neither until a manual refresh (#99).

DBeaver keeps one navigator model per connection. It refreshes the model after some DDL, but
not consistently: a table created from the SQL editor often only appears after a manual
refresh. It also asks before refreshing large parts of the tree.

Four decisions had to be made: where the shared model lives and who loads what; how a refresh
reaches every feature; how DDL is recognized; and when the model can see it.

## Decision

- **One `SchemaModel` entity per saved connection, in the UI crate**
  (`crates/ui/src/schema_model.rs`). A global registry hands it out (`schema_model(profile)`).
  - It holds a `Catalog`: the schemas, and the objects of each kind in each schema. Each list
    loads a page at a time and is marked as not loaded, loading, loaded or failed.
  - It also holds the `SchemaIndex` that completion suggests from. Its search path and columns
    live only there; its schemas and objects are derived from the catalog.
  - Everything loads through a `SchemaSource` on the connection's metadata session (ADR 0011).
- **Each feature asks for what it needs, and gets what any feature loaded.**
  - The browser loads lazily, a page at a time: the schemas when it opens, a folder when it is
    expanded. The tree (`SchemaTree`) only keeps what is expanded, filtered and selected; it
    reads the catalog when it builds its rows.
  - Once an editor completes on a connection, the model also loads what completion needs, in
    pages as large as allowed: the search path, every schema, and every table, view,
    materialized view and function of the schemas on the search path or named in the SQL.
    Columns load the first time a suggestion needs them.
  - The browser can cancel a load that only it wants, such as a folder it collapses. It can't
    cancel a load that completion waits for.
- **A refresh is a load of the same lists again**, which every feature sees. A list keeps
  what it shows until its new first page arrives. Completion keeps a schema's old objects
  until all of its lists have loaded again.
  - The browser's refresh is scoped: an object's folder, a folder, or a schema's folders and the
    list of schemas. It also loads the loaded columns of the relations in those folders again.
  - The editor's "Refresh schema" command loads everything loaded so far. Opening the
    connection again does the same.
- **DDL is recognized from the statement's first words**, in the pg crate
  (`sextant_pg::sql::changes::schema_change`), with the splitter's lexical rules.
  - `CREATE`, `ALTER`, `DROP` and `COMMENT ON` of a kind the model shows name the kinds and the
    objects, with their schema when it is written.
  - Statements about schemas change the list of schemas.
  - Kinds the model doesn't show (indexes, triggers, roles and others) change nothing.
  - `CASCADE`, extensions, `DROP OWNED`, `REASSIGN OWNED` and unknown kinds can change anything:
    the whole model loads again.
  - The model loads the named kinds' loaded lists again: in the named schema, or in the
    searched schemas for an unqualified name. It also loads the columns of the named relations
    again, if they were loaded.
- **The model loads after the change is committed.** The editor collects the changes of the
  statements that succeeded and hands them over when the script ends. The model applies them
  once the user's session has no open transaction: at once with auto-commit, otherwise after
  `COMMIT` or `ROLLBACK`. Before that, the metadata session can't see the change. If the
  connection closes first, the changes are dropped; opening it again loads everything.

## Consequences

- The catalog is read once per connection, whatever shows it. An integration test against a
  real server counts the introspection queries the browser and completion cause together.
- A refresh in the browser changes completion's suggestions, and the editor's refresh changes
  the browser.
- After `CREATE TABLE t (...)` runs in an editor, `t` and its columns are suggested without a
  manual refresh.
- Completion's ranking is unchanged (`cargo bench -p sextant-pg --bench complete`). Building a
  schema's index entries from the catalog happens when its lists finish loading, not as the
  user types.
- Once an editor completes on a connection, the browser shows the folders that completion
  loaded in full, without "Load more". Other folders still load a page at a time.
- DDL that no statement shows, such as a function or `DO` block that runs DDL, or DDL from
  another session, still needs a refresh. An unqualified name is resolved with the session's
  default search path, not one the user set with `SET search_path`.
- The details panel still loads the selected object's columns, keys and DDL on its own, every
  time an object is selected. They are not cached in the model.
