# ADR 0020: Inline row editing stages changes and applies them as parameterized SQL in one transaction

- Status: accepted
- Date: 2026-12-09

## Context

Issue #23 lets users edit, insert and delete rows in the results grid, review the exact SQL,
and apply it in one transaction. DBeaver saves inline edits with a button, and the SQL it runs
is hard to find, so users can't be sure what will run, and saves happen by accident.

Four decisions had to be made: when a result can be edited, how values are sent so that every
type round-trips, how the changes join the user's transaction, and where the code lives.

## Decision

- **A result is editable only when it maps onto one table and that table's key.**
  - Every result column that comes straight from a table must come from the same table, and
    it must be an ordinary or partitioned table. Views, materialized views and foreign tables
    are refused, with the reason shown.
  - The key is the primary key, or else a valid unique index with no predicate and no
    expressions whose columns are all `NOT NULL`. All its columns must be in the result. If
    they aren't, the grid says which columns to add.
  - Generated columns, `GENERATED ALWAYS` identity columns, computed result columns and the
    second showing of a column are read-only.
  - Read-only connections can't be edited. The server enforces it too
    (`default_transaction_read_only`, ADR 0018).
  - The table description is loaded through the introspector on the metadata session
    (ADR 0011) as soon as the result's columns arrive.
- **Values are sent as text-format parameters and the server infers their types.** What the
  user types is passed to the column type's input function. Key values are sent in the text
  form PostgreSQL itself wrote (`Value::to_text`, ADR 0010). That round-trips every type,
  including arrays, JSON, ranges, enums, domains, composites and extension types, without a
  Rust encoder per type. The driver's `ToSql` sends `TEXT` format for these parameters.
  Statements are `UPDATE … SET … WHERE key = $n RETURNING …`, `INSERT … RETURNING …` and
  `DELETE … WHERE key = $n`, in the order deletes, updates, inserts. The review shows exactly
  these statements with their parameters as SQL comments.
- **Changes run in one transaction that follows the session's state.**
  - With no transaction open and auto-commit on, the changes run in `BEGIN … COMMIT`.
  - With auto-commit off, `BEGIN` opens a transaction that stays open for the user to commit.
  - Inside the user's own transaction they run under `SAVEPOINT sextant_edits`. It is
    released on success; on failure the transaction rolls back to it, so the user's
    transaction stays usable.
  - A statement that matches no row fails the apply ("the row no longer exists"). On any
    failure everything is rolled back, and the failing statement's row is named and
    selected in the grid. The changes stay staged so they can be fixed.
  - Cancel sends a real cancel request. The pending request is delivered before the
    rollback, so it can't cancel the rollback itself.
- **The model is split across the three layers, as ADR 0001 sets out.**
  - `sextant_core::edit` holds the pure model: editability, the column mapping, and staged
    changes.
  - `sextant_pg::edit` holds the SQL generation (snapshot tested) and `Session::apply_edits`.
  - The UI keeps staged changes on each result (`ResultSet`), and reaches the connection
    through an `EditBackend` trait, so headless tests can use a fake.

## Consequences

- Any type PostgreSQL can read from text can be edited, at no extra cost per type. A value
  the server can't parse fails the apply with PostgreSQL's own message, naming the row.
- Rows are identified by key, never by `ctid`, so a concurrent `VACUUM FULL` or update can't
  make a change hit the wrong row. Results without a usable key stay read-only, and the grid
  says why.
- Applying needs the user's session. While a query still runs on it, applying is refused with
  a message.
- Running a new query, or opening a table's data, replaces the results. When they have changes
  that were not applied, the workspace asks first: review them, discard them, or keep the
  results and run nothing (#114). Closing the editor tab that ran the query keeps the results
  and their changes. Closing the window or quitting asks the same, after the question about
  unsaved editors and before the one about open transactions (#120).
