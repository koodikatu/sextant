# ADR 0011: Schema introspection: lazy, keyset-paged loads on the metadata session

- Status: accepted
- Date: 2026-12-09

## Context

The schema browser, "go to object" and autocomplete all need the database's structure:
databases, schemas, tables, views, materialized views, columns, indexes, constraints,
functions, sequences and types. Catalogs can be large (10k+ tables in a schema, thousands of
schemas in schema-per-tenant databases), loading must never block or touch the user's session
(development rules §2, §3), and every supported PostgreSQL major version must load correctly.

## Decision

- **The model lives in `sextant-core`** (`sextant_core::schema`): plain data, no I/O. Every
  object carries an `ObjectId` of OID plus name. The OID follows an object across a rename;
  the name is what users see. Columns are identified by their relation's OID and their
  position.
- **Loading lives in `sextant-pg`** (`sextant_pg::Introspector`), which is created from a
  `Connection` and only ever holds its metadata session. There is no way to introspect on the
  user's session.
- **Lazy, one node per load.** The databases, a page of schemas, a page of one kind of object
  in a schema, or the columns, indexes or constraints of one relation. Each load is one
  `Operation`, so it can be cancelled with a real cancel request (ADR 0009).
- **Keyset pagination** for every list that can be large: objects are ordered by name, then
  OID, and a page starts after the previous page's last name and OID. Each page is an index
  scan from that point, so a late page costs what the first one does, and a page never repeats
  or skips an object that existed before and after it was loaded. Pages are fetched one row
  over the limit to know whether there is a next page. Default 1,000 per page, at most 10,000.
- **No cache in `sextant-pg`.** Every load reads the catalogs afresh, so refreshing a node is
  loading it again. The views that show the model own what they have loaded, and use the
  `ObjectId`s to keep selection and expansion across a refresh.
- **Version differences in one module** (`introspect/catalog.rs`). Each query is written once
  for all versions; where a catalog column is missing in a version, that version reads a
  constant instead. The server's version is read once per introspector. The generated SQL is
  snapshot-tested for each catalog generation, and the integration tests run on every
  supported major. Today: `pg_index.indnullsnotdistinct` (15+) and
  `pg_constraint.conenforced` (18+).
- **One model for every version.** `NOT NULL` is a column property, not a listed constraint,
  even though PostgreSQL 18 also stores it in `pg_constraint`. Functions that are part of
  another object (a range type's constructors), array types, table row types and multirange
  types come with the object they belong to and are not listed.
- **A safe search path.** Before its first query, the introspector sets the metadata session's
  `search_path` to `pg_catalog, pg_temp`, so no user object can shadow a catalog or built-in
  function, and the server qualifies every name it prints outside `pg_catalog`, as `pg_dump`
  does. The metadata session is Sextant's own, so this never changes the user's settings.

## Consequences

- The schema browser and autocomplete build their trees and caches on top of these loads and
  decide what to keep; refreshing is cheap and always correct.
- Only the current database's schemas load on a connection. Browsing another database means
  connecting to it.
- Temporary schemas are not listed, including the user's own temporary tables.
- A new catalog column or code in a future PostgreSQL release shows up as a typed
  `QueryError::Protocol` ("unexpected catalog contents") rather than wrong data, and is fixed
  in `catalog.rs` and `decode.rs`.
