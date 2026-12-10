# ADR 0023: Another database of the server opens as an in-memory profile

- Status: accepted
- Date: 2026-12-10

## Context

The schema browser lists the server's databases above the schemas (#86). A PostgreSQL session
is bound to one database, so browsing another one needs another connection: same server, user,
TLS settings and password as the saved connection, another database.

The UI identifies an open connection by its saved profile's `ProfileId`: the connection
manager keeps one session, one transaction state and one auto-commit setting per id; tabs,
SQL editors, the results panel, inline editing, query history and the safety checks all look
the connection up by it. A second connection of the same saved profile needs an identity of its
own, or it would replace the first one everywhere.

Three ways were open:

1. Save a new profile for the other database. That changes the user's saved connections,
   which the issue rules out, and leaves clutter behind.
2. Make the connection's identity a pair of profile and database everywhere. Correct, but it
   touches every place that names a connection, for a case that is the exception.
3. Give the connection a profile of its own that exists only in memory: the saved profile's
   settings with the other database, under an id of its own.

## Decision

- **An in-memory profile per saved profile and database** (option 3), kept by the
  `ConnectionManager`. `ConnectionManager::on_database` makes it the first time it is asked
  for and returns the same one afterwards. Its id is the saved profile's id, a slash and the
  database's name; saved ids are UUIDs, so it never collides with one.
- **It is never written to disk.** It lasts as long as the app runs. `profiles()` still lists
  only the saved profiles (the sidebar); `on_databases()` lists the in-memory ones, which the
  SQL editor's connection picker, the history filter and "go to object" add after the saved
  ones.
- **It follows its saved profile.** Its settings are rebuilt whenever the saved profiles
  change, so an edit (a new host, a new name) reaches it the next time it connects, and
  deleting the saved profile closes it and its tab. Its password is the saved profile's: it is
  read from, and a typed one kept for, the saved profile.
- **Its name says both**: "saved name · database", from the message catalog.
- Opening the saved profile's own database from the list opens the saved profile itself, and
  opening a database again activates its tab.

## Consequences

- Everything keyed by `ProfileId` (sessions, transaction state, auto-commit, tabs, editors,
  safety checks) works for the other database without change, with its own transaction and
  session state.
- Query history records the in-memory id, and a query saved from such an entry keeps it. The
  id is made from the saved profile's id and the database (`ProfileId::on_database`), so it can
  be read back in a later run (`ProfileId::on_database_of`) with no migration of the history:
  the entry is named "saved name · database" while the saved profile exists, the history's
  connection filter offers the databases its entries ran on, and opening the entry in an editor
  makes the in-memory profile again, as the schema browser does (#141). Only when the saved
  profile is deleted does the entry's connection show as deleted.
