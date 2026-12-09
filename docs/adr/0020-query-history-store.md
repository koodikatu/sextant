# ADR 0020: Query history and saved queries live in one local SQLite database

- Status: accepted
- Date: 2026-12-09

## Context

Sextant records every statement the user runs, with its connection, time, duration, row count
and outcome, so that "that query from last week" can be found again. Users also save queries
under a name, with tags (#25). Both must be searchable as you type: a search through 100,000
history entries has to feel instant. The history has retention limits from the settings, can
be turned off per connection and cleared, and never leaves the machine (rules §6).

The other files Sextant keeps (connections, settings, keymap, app state) are small TOML files
that are read whole and rewritten whole. That doesn't work for a history that grows by one
entry per statement and is searched by connection, status, date and words.

Three decisions had to be made: the storage engine; where the database lives; and how a
search matches.

## Decision

- **SQLite, through `rusqlite` with its `bundled` feature,** in `sextant-store`
  (`sextant_store::queries`). SQLite gives indexed queries, transactions, safe concurrent
  readers (WAL) and atomic writes in one file that survives a crash. Bundling builds the same
  current SQLite on every platform, so behavior doesn't depend on the system library.
  Alternatives considered:
  - Append-only files (JSON lines): every search reads and parses everything, deleting and
    retention rewrite the file, and saved queries need a second format.
  - An embedded key-value store (`redb`, `sled`): fast, but every filter, ordering and text
    search would be written and kept consistent by hand.
- **One database file, `queries.sqlite`, in the data directory:** `$XDG_DATA_HOME/sextant`
  (by default `~/.local/share/sextant`) on Linux and `~/Library/Application Support/Sextant` on
  macOS. Saved queries are the user's own work, not cache. The directory is created `0700`
  and the file `0600` on Unix, like the profiles file (ADR 0008).
- **The schema is versioned with `PRAGMA user_version`** and migrated forward in a transaction
  when the database opens. A database from a newer Sextant is refused, untouched, rather than
  migrated down; the history is then unavailable and the app says why.
- **A history search matches every word the user types, in any order, as a case-insensitive
  substring of the statement** (SQL `LIKE` with `ESCAPE`), newest first, through indexes on time
  and on connection and time. The command palette's fuzzy matcher scores letters scattered
  through the text; on long SQL that is slow and matches almost everything. Words in any
  order find the statement with the words the user remembers. Saved queries are few, so they
  are kept in memory and ranked with the palette's fuzzy matcher on name and tags, then by
  words in their text.
- **The UI reads and writes off the UI thread.** `sextant_ui::queries::QueryLibrary` owns the
  store behind a mutex and runs every query on the background executor. Entries recorded while
  the database is still opening are buffered and written once it is open.
- **Retention is applied when the database opens and after every 100 recordings:** entries
  older than the maximum age go, then the oldest beyond the maximum count. The defaults are
  50,000 entries and 180 days.
- **The per-connection switch is a profile field**, `keep_history`, written to the profiles
  file as `history = false` only when it is off, so existing files keep their meaning.

## Consequences

- A new dependency, `rusqlite` (MIT), builds SQLite (public domain) from C source with the
  platform's C compiler, which every supported build platform already has.
- Measured on 100,000 entries (`cargo bench -p sextant-store --bench history`): the latest
  entries, a common word and a period filter take well under a millisecond; a word that
  matches nothing scans every row and takes about 25 ms. That is within a frame or two, and
  the search runs in the background, so typing never waits. A full-text index (FTS5) would make
  the rare word fast too; it can be added by a migration if the history grows beyond what a
  scan handles.
- Statement text and error messages are stored on disk, readable by the user's account only.
  They never leave the machine. Logs still contain no query text.
- A future data format change is a numbered migration with a test that opens the old format.
