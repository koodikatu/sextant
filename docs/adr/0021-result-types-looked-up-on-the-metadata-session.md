# ADR 0021: Types the driver doesn't know are looked up on the metadata session

- Status: accepted
- Date: 2026-12-09

## Context

The query engine (ADR 0013) and inline editing (ADR 0020) prepare each statement with
`tokio-postgres`, which needs the type of every parameter and result column. It knows the built-in
types. For any other type (enums, composites, extension types such as `citext` or PostGIS
`geometry`, and arrays and ranges of them; domains too, as parameters) its `prepare` runs
read-only queries on `pg_type`, `pg_enum` and `pg_attribute` **on the same connection**, then
caches the result for that connection.

On the user's session that breaks development rule §6: the app runs SQL the user didn't
initiate. The queries run inside the user's transaction, appear in the server's logs
(`log_statement`) and statistics (`pg_stat_statements`) as if the user had run them, and are
subject to the user's session settings, such as a very short `statement_timeout`.

Two ways were open (#60): resolve the types on the metadata session and hand them to the
driver, or have the driver report raw OIDs and decode from those ourselves. The decoders
(ADR 0010) are built from the driver's `Type`, which already carries everything they need
(kind, element, subtype, enum labels, fields), and the driver's `Column`s and `Row`s carry the
`Type` too. Replacing it with our own description would touch every place that reads a column.

## Decision

- **The patched driver takes the lookup from the caller.** `Client::prepare_with_type_lookup`
  (a patch in `third_party/tokio-postgres`, next to the result formats of ADR 0016) parses and
  describes the statement as `prepare` does, then passes the OIDs it doesn't know, once each, to
  a function the caller gives, and uses the `Type`s it returns. It never runs a query of its
  own. A type the function doesn't return becomes a simple type named by its OID, which the
  decoders read as an unknown type: its values arrive in text format and show as the server's
  text, as for any type Sextant doesn't decode.
- **The user's session looks types up on its connection's metadata session** (ADR 0009), with
  one catalog query (`sextant_pg::type_lookup`): a recursive query over every type the wanted
  ones are made of, with enum labels and composite fields, its operators qualified with
  `pg_catalog` so no `search_path` can redirect them. The `Type`s are built in the driver's own
  order and shape (enum, pseudo, domain, array, composite, range, else simple), so every value
  decodes exactly as before. An integration test compares them with the driver's own lookup.
- **Each session remembers what it found**, by OID, as the driver did. A type keeps its OID as
  long as it exists, and nothing that decides how its values decode can change without a new
  type. Types that weren't found are not remembered.
- **The session's own type changes make it forget** (#207). An enum keeps its OID when
  `ALTER TYPE ... ADD VALUE` or `RENAME VALUE` changes its labels. So after the user's session
  runs a statement that can change a type (`CREATE`, `ALTER` or `DROP` of a type or a domain,
  and statements that can change anything, such as `CREATE EXTENSION` or `DROP ... CASCADE`,
  as `sextant_pg::sql::changes` reads them), it forgets every type it remembers. Until that
  statement's transaction commits, the metadata session still sees the type as it was, so the
  session forgets once more when no transaction is open any more, whether a statement, the
  commit button or the end of a script closed it.
- **Changes made by other sessions show once the user refreshes the schema** (#209). Not
  remembering enums at all would pick them up, but every statement that returns one would then
  wait for a lookup on the metadata session, behind whatever runs there, such as a long schema
  load, and its enum values would arrive as text whenever that session is lost. Labels another
  client adds while Sextant is connected are rare next to queries that return enums, so the
  session keeps remembering them. When the grid offers stale labels, refreshing the schema is
  what users try first, so every refresh the user asks for, in the schema browser or the
  editor's "Refresh schema", also makes the user's session forget the types it remembers
  (`Connection::forget_types`). Forgetting only clears the cache: nothing runs on either
  session, and the user's transaction is left alone. The next statement that needs a type looks
  it up again on the metadata session. A lookup still running when the types are forgotten
  serves its own statement but isn't remembered, since it may have read the labels as they
  were. Reconnecting forgets them too.
- **The lookup is part of the statement.** It waits for its turn on the metadata session like
  any operation there. Cancelling the script cancels a lookup still waiting, and a statement
  whose script was cancelled while it was being prepared doesn't run.
- **When the metadata session can't answer, values arrive as text.** The query still runs:
  a type created in the user's uncommitted transaction is invisible to the metadata session,
  and a lost metadata session answers nothing. Nor does a closed one: the user's session
  doesn't keep the metadata session open, so dropping the connection still closes both. Their columns show the server's text form, and
  the type name is the OID, until the type is committed or the user reconnects. A warning is
  logged, without SQL or type names.

## Consequences

- With `log_statement = 'all'`, the user's session logs only the user's statements; the
  lookups show on the metadata session. An integration test checks this on every supported
  version, through a test server that logs every statement.
- A statement with a type the session hasn't seen yet costs one round trip on the metadata
  session, and waits while that session runs something else, such as a long schema load.
- The server describes a result column of a domain type as its base type, so domains only
  need a lookup as parameters (inline edits) and inside composites.
- The vendored driver's patch grows, and has to be re-applied on every upgrade until upstream
  offers an equivalent API: proposing it is #123, next to #76 for the result formats.
- The labels of an enum come with its type, in their sort order, so result columns carry them
  (`sextant_core::query::Column::enum_labels`) and the grid offers them when an enum cell is
  edited (#203), with no query of its own. Labels the user adds or renames in Sextant show in
  the next query once the change is committed. Labels another session changes show once the
  user refreshes the schema or reconnects: until then the grid offers the old ones, and a
  renamed label picked there is rejected by the server when the changes are applied.
- After a refresh, the first statement that needs a type costs one round trip on the metadata
  session, as after the session's own type changes. Refreshing a single folder forgets every
  type too: telling which types a folder's refresh could concern isn't worth it for a cache
  that refills on demand.
- The first statement after a type change that needs a type the session doesn't know any
  more costs one round trip on the metadata session, as when the session was new. A change the
  statement words don't show, such as a function or a `DO` block that runs `ALTER TYPE`, is not
  seen, like the schema model's own refresh after DDL.
