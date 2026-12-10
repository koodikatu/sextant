//! The query history and saved queries, in an SQLite database on this machine (ADR 0020).
//!
//! The history records every statement the user runs: its text, the connection it ran on, when,
//! for how long, how many rows it returned or changed, and whether it succeeded. Saved queries
//! are statements the user named and tagged to keep at hand.
//!
//! Scripts that AI assistants create (ADR 0024) are saved queries too, marked with the assistant
//! that created them ([`SavedQuery::created_by`]). Each saved query has a revision that goes up
//! with every change, so an assistant's change based on an older revision is refused
//! ([`QueryStore::update_script`]) instead of overwriting what the user typed since. Assistants
//! only ever see the scripts assistants created, and a script an assistant deletes is kept, hidden,
//! until the user restores it or [`DELETED_SCRIPTS_KEPT`] has passed.
//!
//! Both live in one database file, [`DATABASE_FILE`], in the data directory
//! ([`crate::fs::data_dir`]), readable only by the user. Nothing in it ever leaves the machine:
//! this module has no network code, and nothing else reads the file.
//!
//! [`QueryStore`] does blocking I/O. The UI calls it on background executors, never on the UI
//! thread.
//!
//! The schema is versioned with SQLite's `user_version`. Each entry of [`MIGRATIONS`] turns a
//! database of version `n` into version `n + 1`; opening a database upgrades it. A database
//! written by a newer build is not opened, so an older build never damages it.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension as _, Transaction, params, params_from_iter};
use sextant_core::connection::ProfileId;

/// The name of the database file inside the data directory.
pub const DATABASE_FILE: &str = "queries.sqlite";

/// The schema's history: the first entry creates version 1, and each later one turns version `n`
/// into `n + 1`. Each runs in a transaction with the version change.
///
/// To change the schema, add a migration here (which raises [`SCHEMA_VERSION`]) and test the
/// upgrade from a database of the previous version.
pub const MIGRATIONS: &[&str] = &[
    // Version 1: history and saved queries.
    "CREATE TABLE history (
        id INTEGER PRIMARY KEY,
        connection TEXT NOT NULL,
        sql TEXT NOT NULL,
        executed_at INTEGER NOT NULL,
        duration_ms INTEGER NOT NULL,
        rows INTEGER,
        status INTEGER NOT NULL,
        error TEXT
    );
    CREATE INDEX history_by_time ON history (executed_at, id);
    CREATE INDEX history_by_connection ON history (connection, executed_at, id);
    CREATE TABLE saved_query (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL,
        sql TEXT NOT NULL,
        connection TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE TABLE saved_query_tag (
        query INTEGER NOT NULL REFERENCES saved_query (id) ON DELETE CASCADE,
        position INTEGER NOT NULL,
        tag TEXT NOT NULL,
        PRIMARY KEY (query, position)
    );",
    // Version 2: scripts from AI assistants. `created_by` and `changed_by` name the assistant
    // that created a script and the one that changed it last (NULL: the user); `revision` goes up
    // with every change; a script an assistant deleted keeps its row, with `deleted_at` set,
    // until it is restored or purged.
    "ALTER TABLE saved_query ADD COLUMN description TEXT;
    ALTER TABLE saved_query ADD COLUMN created_by TEXT;
    ALTER TABLE saved_query ADD COLUMN changed_by TEXT;
    ALTER TABLE saved_query ADD COLUMN revision INTEGER NOT NULL DEFAULT 1;
    ALTER TABLE saved_query ADD COLUMN deleted_at INTEGER;
    CREATE INDEX saved_query_by_deletion ON saved_query (deleted_at);",
];

/// How long a script an assistant deleted can still be restored. Older ones are removed when the
/// database opens.
pub const DELETED_SCRIPTS_KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The schema version this build writes: the number of [`MIGRATIONS`].
pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

/// How long another process may hold the database locked before a call gives up.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Something went wrong with the query database.
#[derive(Debug, thiserror::Error)]
pub enum QueryStoreError {
    /// The database's directory or file couldn't be created.
    #[error("cannot create {}: {source}", path.display())]
    Create {
        /// The file or directory.
        path: PathBuf,
        /// What the operating system reported.
        source: std::io::Error,
    },
    /// The database was written by a newer version of the app, and is left as it is.
    #[error(
        "the query database has schema version {found}; this version of the app knows up to {SCHEMA_VERSION}"
    )]
    NewerVersion {
        /// The database's version.
        found: i64,
    },
    /// SQLite reported an error.
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

/// A history entry's identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntryId(pub i64);

/// A saved query's identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SavedQueryId(pub i64);

/// How a statement ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    /// It ran to the end.
    Succeeded,
    /// It failed with an error.
    Failed,
    /// The user canceled it.
    Canceled,
}

impl Status {
    /// Every status.
    pub const ALL: [Self; 3] = [Self::Succeeded, Self::Failed, Self::Canceled];

    fn code(self) -> i64 {
        match self {
            Self::Succeeded => 0,
            Self::Failed => 1,
            Self::Canceled => 2,
        }
    }

    fn from_code(code: i64) -> Self {
        match code {
            0 => Self::Succeeded,
            2 => Self::Canceled,
            // Anything unknown is shown as a failure rather than hidden.
            _ => Self::Failed,
        }
    }
}

/// A statement that just ran, to record in the history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewEntry {
    /// The saved connection it ran on, or the saved connection opened on another database
    /// ([`ProfileId::on_database`]).
    pub connection: ProfileId,
    /// Its text, as it was sent to the server.
    pub sql: String,
    /// When it started.
    pub executed_at: SystemTime,
    /// How long it ran.
    pub duration: Duration,
    /// The rows it returned, or else the rows it changed. `None` when it didn't finish.
    pub rows: Option<u64>,
    /// How it ended.
    pub status: Status,
    /// The error's message, when it failed.
    pub error: Option<String>,
}

/// A statement in the history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    /// The entry's identity.
    pub id: EntryId,
    /// The saved connection it ran on, or the saved connection opened on another database
    /// ([`ProfileId::on_database`]). The connection may have been deleted since.
    pub connection: ProfileId,
    /// Its text.
    pub sql: String,
    /// When it started.
    pub executed_at: SystemTime,
    /// How long it ran.
    pub duration: Duration,
    /// The rows it returned, or else the rows it changed. `None` when it didn't finish.
    pub rows: Option<u64>,
    /// How it ended.
    pub status: Status,
    /// The error's message, when it failed.
    pub error: Option<String>,
}

/// Which history entries to find.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryFilter {
    /// Only entries of this connection.
    pub connection: Option<ProfileId>,
    /// Only entries that ended this way.
    pub status: Option<Status>,
    /// Only entries that ran at or after this time.
    pub since: Option<SystemTime>,
    /// Only entries whose text contains each word of this text, in any order, ignoring case.
    /// See [`search_words`].
    pub text: String,
}

/// A page of found history entries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryPage {
    /// The entries, most recent first.
    pub entries: Vec<HistoryEntry>,
    /// Whether more entries match than were returned.
    pub more: bool,
}

/// How much history to keep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retention {
    /// The most entries kept; older ones are removed first.
    pub max_entries: u32,
    /// Entries older than this are removed.
    pub max_age: Duration,
}

/// A query to save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewSavedQuery {
    /// The name the user gives it.
    pub name: String,
    /// Its text.
    pub sql: String,
    /// Its tags, as [`parse_tags`] gives them.
    pub tags: Vec<String>,
    /// The saved connection it was written for, if any.
    pub connection: Option<ProfileId>,
}

/// A saved query, or a script an assistant created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedQuery {
    /// Its identity.
    pub id: SavedQueryId,
    /// Its name.
    pub name: String,
    /// Its text.
    pub sql: String,
    /// Its tags, in the order the user gave them.
    pub tags: Vec<String>,
    /// The saved connection it was written for, if any. It may have been deleted since.
    pub connection: Option<ProfileId>,
    /// When it was saved first.
    pub created_at: SystemTime,
    /// When its name, tags or text last changed.
    pub updated_at: SystemTime,
    /// What it does, as the assistant that wrote it describes it.
    pub description: Option<String>,
    /// The assistant that created it, as the assistant names itself. `None` for the user's own
    /// queries, which assistants never see.
    pub created_by: Option<String>,
    /// The assistant that changed it last. `None` when the user changed it last, or nobody
    /// changed it since it was created.
    pub changed_by: Option<String>,
    /// Goes up by one with every change of its text, name, description or tags.
    pub revision: u64,
}

impl SavedQuery {
    /// Whether an assistant created it.
    pub fn is_assistant_script(&self) -> bool {
        self.created_by.is_some()
    }
}

/// A script an assistant creates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewScript {
    /// Its name.
    pub name: String,
    /// Its text.
    pub sql: String,
    /// What it does.
    pub description: Option<String>,
    /// The saved connection it is for, if any.
    pub connection: Option<ProfileId>,
    /// The assistant that creates it.
    pub client: String,
}

/// What an assistant changes in a script. `None` leaves that part as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptChange {
    /// The new text.
    pub sql: Option<String>,
    /// The new name.
    pub name: Option<String>,
    /// The new description.
    pub description: Option<String>,
}

/// Why an assistant's change to a script was refused.
#[derive(Debug, thiserror::Error)]
pub enum ScriptError {
    /// No script an assistant may see has that id.
    #[error("there is no such script")]
    NotFound,
    /// The script changed since the revision the change was based on.
    #[error("the script is at revision {current}")]
    Conflict {
        /// Its revision now.
        current: u64,
    },
    /// The database failed.
    #[error(transparent)]
    Store(#[from] QueryStoreError),
}

impl From<rusqlite::Error> for ScriptError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Store(err.into())
    }
}

/// Which saved queries to load.
#[derive(Clone, Copy)]
enum Which {
    /// Every one not deleted.
    Live,
    /// The one with this id, unless it is deleted.
    One(SavedQueryId),
    /// The scripts assistants created, not deleted.
    Assistant,
    /// The scripts assistants deleted, most recently deleted first.
    Deleted,
}

/// The query history and saved queries.
pub struct QueryStore {
    connection: Connection,
}

impl QueryStore {
    /// Opens the database at `path`, creating it and its directory (readable only by the user)
    /// when they don't exist, and upgrading an older schema.
    pub fn open(path: &Path) -> Result<Self, QueryStoreError> {
        if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            crate::fs::create_private_dir(dir).map_err(|source| QueryStoreError::Create {
                path: dir.to_owned(),
                source,
            })?;
        }
        create_private_file(path).map_err(|source| QueryStoreError::Create {
            path: path.to_owned(),
            source,
        })?;
        let connection = Connection::open(path)?;
        // Write-ahead logging lets a search read while an entry is written, and two windows or
        // processes share the file. Its side files get the database file's permissions.
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "synchronous", "NORMAL")?;
        Self::setup(connection, MIGRATIONS)
    }

    /// A database in memory, for tests and when the data directory is unknown.
    pub fn open_in_memory() -> Result<Self, QueryStoreError> {
        Self::setup(Connection::open_in_memory()?, MIGRATIONS)
    }

    fn setup(connection: Connection, migrations: &[&str]) -> Result<Self, QueryStoreError> {
        connection.busy_timeout(BUSY_TIMEOUT)?;
        connection.pragma_update(None, "foreign_keys", true)?;
        let mut store = Self { connection };
        store.migrate(migrations)?;
        Ok(store)
    }

    /// Brings the schema up to the version `migrations` describe.
    fn migrate(&mut self, migrations: &[&str]) -> Result<(), QueryStoreError> {
        let version: i64 = self
            .connection
            .pragma_query_value(None, "user_version", |row| row.get(0))?;
        let target = i64::try_from(migrations.len()).unwrap_or(i64::MAX);
        if version > target {
            return Err(QueryStoreError::NewerVersion { found: version });
        }
        for (index, migration) in migrations.iter().enumerate().skip(version.max(0) as usize) {
            let tx = self.connection.transaction()?;
            tx.execute_batch(migration)?;
            tx.pragma_update(None, "user_version", index as i64 + 1)?;
            tx.commit()?;
            tracing::debug!(version = index + 1, "query database upgraded");
        }
        Ok(())
    }

    /// The schema version of the open database.
    pub fn schema_version(&self) -> Result<u32, QueryStoreError> {
        Ok(self
            .connection
            .pragma_query_value(None, "user_version", |row| row.get(0))?)
    }

    /// Records a statement in the history, and returns its entry's identity.
    pub fn record(&mut self, entry: &NewEntry) -> Result<EntryId, QueryStoreError> {
        let mut insert = self.connection.prepare_cached(
            "INSERT INTO history (connection, sql, executed_at, duration_ms, rows, status, error)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        insert.execute(params![
            entry.connection.as_str(),
            entry.sql,
            to_millis(entry.executed_at),
            i64::try_from(entry.duration.as_millis()).unwrap_or(i64::MAX),
            entry
                .rows
                .map(|rows| i64::try_from(rows).unwrap_or(i64::MAX)),
            entry.status.code(),
            entry.error,
        ])?;
        Ok(EntryId(self.connection.last_insert_rowid()))
    }

    /// The history entries that match `filter`, most recent first, at most `limit` of them.
    pub fn search_history(
        &self,
        filter: &HistoryFilter,
        limit: usize,
    ) -> Result<HistoryPage, QueryStoreError> {
        let mut conditions: Vec<&str> = Vec::new();
        let mut values: Vec<Value> = Vec::new();
        if let Some(connection) = &filter.connection {
            conditions.push("connection = ?");
            values.push(Value::Text(connection.as_str().to_owned()));
        }
        if let Some(status) = filter.status {
            conditions.push("status = ?");
            values.push(Value::Integer(status.code()));
        }
        if let Some(since) = filter.since {
            conditions.push("executed_at >= ?");
            values.push(Value::Integer(to_millis(since)));
        }
        for word in search_words(&filter.text) {
            conditions.push("sql LIKE ? ESCAPE '\\'");
            values.push(Value::Text(format!("%{}%", escape_like(&word))));
        }
        let mut sql = String::from(
            "SELECT id, connection, sql, executed_at, duration_ms, rows, status, error FROM history",
        );
        if !conditions.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&conditions.join(" AND "));
        }
        sql.push_str(" ORDER BY executed_at DESC, id DESC LIMIT ?");
        values.push(Value::Integer(
            i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX),
        ));
        let mut statement = self.connection.prepare_cached(&sql)?;
        let mut entries = statement
            .query_map(params_from_iter(values), |row| {
                Ok(HistoryEntry {
                    id: EntryId(row.get(0)?),
                    connection: ProfileId::new(row.get::<_, String>(1)?),
                    sql: row.get(2)?,
                    executed_at: from_millis(row.get(3)?),
                    duration: Duration::from_millis(row.get::<_, i64>(4)?.max(0) as u64),
                    rows: row.get::<_, Option<i64>>(5)?.map(|rows| rows.max(0) as u64),
                    status: Status::from_code(row.get(6)?),
                    error: row.get(7)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let more = entries.len() > limit;
        entries.truncate(limit);
        Ok(HistoryPage { entries, more })
    }

    /// How many entries the history holds.
    pub fn history_len(&self) -> Result<u64, QueryStoreError> {
        let count: i64 = self
            .connection
            .query_row("SELECT count(*) FROM history", [], |row| row.get(0))?;
        Ok(count.max(0) as u64)
    }

    /// Every connection the history has entries of, once each, in the order of their ids.
    ///
    /// It steps through the index on connections from one connection to the next, so it costs
    /// one index lookup per connection, however many entries each has.
    pub fn history_connections(&self) -> Result<Vec<ProfileId>, QueryStoreError> {
        let mut select = self.connection.prepare_cached(
            "WITH RECURSIVE seen (connection) AS (
                 SELECT min(connection) FROM history
                 UNION ALL
                 SELECT (SELECT min(connection) FROM history WHERE connection > seen.connection)
                   FROM seen WHERE seen.connection IS NOT NULL
             )
             SELECT connection FROM seen WHERE connection IS NOT NULL",
        )?;
        let connections = select
            .query_map([], |row| row.get::<_, String>(0))?
            .map(|connection| connection.map(ProfileId::new))
            .collect::<Result<_, _>>()?;
        Ok(connections)
    }

    /// Removes one history entry. Returns whether it existed.
    pub fn delete_entry(&mut self, id: EntryId) -> Result<bool, QueryStoreError> {
        Ok(self
            .connection
            .execute("DELETE FROM history WHERE id = ?1", [id.0])?
            > 0)
    }

    /// Removes the history of `connection`, or all of it. Returns how many entries went.
    pub fn clear_history(
        &mut self,
        connection: Option<&ProfileId>,
    ) -> Result<usize, QueryStoreError> {
        let removed = match connection {
            Some(connection) => self.connection.execute(
                "DELETE FROM history WHERE connection = ?1",
                [connection.as_str()],
            )?,
            None => self.connection.execute("DELETE FROM history", [])?,
        };
        Ok(removed)
    }

    /// Removes the entries `retention` doesn't keep at `now`: those older than its maximum age,
    /// then the oldest beyond its maximum count. Returns how many went.
    pub fn apply_retention(
        &mut self,
        retention: Retention,
        now: SystemTime,
    ) -> Result<usize, QueryStoreError> {
        let oldest = now.checked_sub(retention.max_age).unwrap_or(UNIX_EPOCH);
        let tx = self.connection.transaction()?;
        let mut removed = tx.execute(
            "DELETE FROM history WHERE executed_at < ?1",
            [to_millis(oldest)],
        )?;
        // The newest entry beyond the limit, and everything older than it, goes.
        let cutoff: Option<(i64, i64)> = tx
            .query_row(
                "SELECT executed_at, id FROM history ORDER BY executed_at DESC, id DESC
                 LIMIT 1 OFFSET ?1",
                [i64::from(retention.max_entries)],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((at, id)) = cutoff {
            removed += tx.execute(
                "DELETE FROM history WHERE executed_at < ?1 OR (executed_at = ?1 AND id <= ?2)",
                params![at, id],
            )?;
        }
        tx.commit()?;
        Ok(removed)
    }

    /// Saves a query, and returns it as saved.
    pub fn save_query(&mut self, query: &NewSavedQuery) -> Result<SavedQuery, QueryStoreError> {
        let now = SystemTime::now();
        let tx = self.connection.transaction()?;
        tx.execute(
            "INSERT INTO saved_query (name, sql, connection, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4)",
            params![
                query.name,
                query.sql,
                query.connection.as_ref().map(ProfileId::as_str),
                to_millis(now),
            ],
        )?;
        let id = SavedQueryId(tx.last_insert_rowid());
        write_tags(&tx, id, &query.tags)?;
        tx.commit()?;
        self.saved_query(id)?.ok_or(QueryStoreError::Sqlite(
            rusqlite::Error::QueryReturnedNoRows,
        ))
    }

    /// Gives the saved query `id` a new name and tags. Returns whether it exists.
    pub fn update_query(
        &mut self,
        id: SavedQueryId,
        name: &str,
        tags: &[String],
    ) -> Result<bool, QueryStoreError> {
        let tx = self.connection.transaction()?;
        let changed = tx.execute(
            "UPDATE saved_query
             SET name = ?2, updated_at = ?3, revision = revision + 1, changed_by = NULL
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id.0, name, to_millis(SystemTime::now())],
        )?;
        if changed > 0 {
            write_tags(&tx, id, tags)?;
        }
        tx.commit()?;
        Ok(changed > 0)
    }

    /// Removes the saved query `id`. Returns whether it existed.
    pub fn delete_query(&mut self, id: SavedQueryId) -> Result<bool, QueryStoreError> {
        Ok(self
            .connection
            .execute("DELETE FROM saved_query WHERE id = ?1", [id.0])?
            > 0)
    }

    /// The saved query `id`, if it exists and isn't deleted.
    pub fn saved_query(&self, id: SavedQueryId) -> Result<Option<SavedQuery>, QueryStoreError> {
        Ok(self.load_saved(Which::One(id))?.into_iter().next())
    }

    /// Every saved query, the user's and the assistants', by name (ignoring case), then by when
    /// it was saved. Deleted scripts are not included.
    pub fn saved_queries(&self) -> Result<Vec<SavedQuery>, QueryStoreError> {
        self.load_saved(Which::Live)
    }

    /// Saves a script an assistant created, at revision 1, and returns it as saved.
    pub fn create_script(&mut self, script: &NewScript) -> Result<SavedQuery, QueryStoreError> {
        let now = to_millis(SystemTime::now());
        self.connection.execute(
            "INSERT INTO saved_query
                (name, sql, connection, created_at, updated_at, description, created_by, revision)
             VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, 1)",
            params![
                script.name,
                script.sql,
                script.connection.as_ref().map(ProfileId::as_str),
                now,
                script.description,
                script.client,
            ],
        )?;
        let id = SavedQueryId(self.connection.last_insert_rowid());
        self.saved_query(id)?.ok_or(QueryStoreError::Sqlite(
            rusqlite::Error::QueryReturnedNoRows,
        ))
    }

    /// The scripts assistants created, by name. Never the user's own queries, nor deleted
    /// scripts.
    pub fn assistant_scripts(&self) -> Result<Vec<SavedQuery>, QueryStoreError> {
        self.load_saved(Which::Assistant)
    }

    /// The script `id`, if an assistant created it and it isn't deleted.
    pub fn assistant_script(
        &self,
        id: SavedQueryId,
    ) -> Result<Option<SavedQuery>, QueryStoreError> {
        Ok(self
            .saved_query(id)?
            .filter(SavedQuery::is_assistant_script))
    }

    /// Applies an assistant's `change` to the script `id`, if it is still at revision `base`.
    /// The change is made by `client`, and raises the revision by one. A script the user
    /// changed since `base` is left as it is.
    pub fn update_script(
        &mut self,
        id: SavedQueryId,
        base: u64,
        change: &ScriptChange,
        client: &str,
    ) -> Result<SavedQuery, ScriptError> {
        let tx = self.connection.transaction()?;
        let current = assistant_revision(&tx, id)?;
        if current != base {
            return Err(ScriptError::Conflict { current });
        }
        tx.execute(
            "UPDATE saved_query
             SET sql = coalesce(?2, sql), name = coalesce(?3, name),
                 description = coalesce(?4, description), changed_by = ?5, updated_at = ?6,
                 revision = revision + 1
             WHERE id = ?1",
            params![
                id.0,
                change.sql,
                change.name,
                change.description,
                client,
                to_millis(SystemTime::now()),
            ],
        )?;
        tx.commit()?;
        self.saved_query(id)?.ok_or(ScriptError::NotFound)
    }

    /// Saves the text the user typed into the saved query `id`, raising its revision, when it
    /// differs from the saved text. Returns the query as it is now, or `None` when it doesn't
    /// exist or is deleted.
    pub fn save_script_text(
        &mut self,
        id: SavedQueryId,
        sql: &str,
    ) -> Result<Option<SavedQuery>, QueryStoreError> {
        self.connection.execute(
            "UPDATE saved_query
             SET sql = ?2, changed_by = NULL, updated_at = ?3, revision = revision + 1
             WHERE id = ?1 AND deleted_at IS NULL AND sql IS NOT ?2",
            params![id.0, sql, to_millis(SystemTime::now())],
        )?;
        self.saved_query(id)
    }

    /// Deletes the script `id` that an assistant created, keeping it to be restored. With
    /// `base`, only if it is still at that revision. Returns it as it was.
    pub fn delete_script(
        &mut self,
        id: SavedQueryId,
        base: Option<u64>,
        now: SystemTime,
    ) -> Result<SavedQuery, ScriptError> {
        let tx = self.connection.transaction()?;
        let current = assistant_revision(&tx, id)?;
        if base.is_some_and(|base| base != current) {
            return Err(ScriptError::Conflict { current });
        }
        tx.execute(
            "UPDATE saved_query SET deleted_at = ?2 WHERE id = ?1",
            params![id.0, to_millis(now)],
        )?;
        tx.commit()?;
        self.load_saved(Which::Deleted)?
            .into_iter()
            .find(|script| script.id == id)
            .ok_or(ScriptError::NotFound)
    }

    /// The scripts assistants deleted that can still be restored, most recently deleted first.
    pub fn deleted_scripts(&self) -> Result<Vec<SavedQuery>, QueryStoreError> {
        self.load_saved(Which::Deleted)
    }

    /// Brings back the deleted script `id`. Returns it, or `None` when there is no such deleted
    /// script.
    pub fn restore_script(
        &mut self,
        id: SavedQueryId,
    ) -> Result<Option<SavedQuery>, QueryStoreError> {
        let restored = self.connection.execute(
            "UPDATE saved_query SET deleted_at = NULL WHERE id = ?1 AND deleted_at IS NOT NULL",
            [id.0],
        )?;
        if restored == 0 {
            return Ok(None);
        }
        self.saved_query(id)
    }

    /// Removes for good the scripts deleted before `before`. Returns how many went.
    pub fn purge_deleted_scripts(&mut self, before: SystemTime) -> Result<usize, QueryStoreError> {
        Ok(self.connection.execute(
            "DELETE FROM saved_query WHERE deleted_at IS NOT NULL AND deleted_at < ?1",
            [to_millis(before)],
        )?)
    }

    fn load_saved(&self, which: Which) -> Result<Vec<SavedQuery>, QueryStoreError> {
        let (condition, order) = match which {
            Which::Live => ("deleted_at IS NULL", "name COLLATE NOCASE, created_at, id"),
            Which::One(_) => (
                "deleted_at IS NULL AND id = ?1",
                "name COLLATE NOCASE, created_at, id",
            ),
            Which::Assistant => (
                "deleted_at IS NULL AND created_by IS NOT NULL",
                "name COLLATE NOCASE, created_at, id",
            ),
            Which::Deleted => (
                "deleted_at IS NOT NULL AND created_by IS NOT NULL",
                "deleted_at DESC, id DESC",
            ),
        };
        let mut statement = self.connection.prepare_cached(&format!(
            "SELECT id, name, sql, connection, created_at, updated_at, description, created_by,
                    changed_by, revision
             FROM saved_query WHERE {condition} ORDER BY {order}"
        ))?;
        let only: Vec<i64> = match which {
            Which::One(id) => vec![id.0],
            Which::Live | Which::Assistant | Which::Deleted => Vec::new(),
        };
        let mut queries = statement
            .query_map(params_from_iter(only), |row| {
                Ok(SavedQuery {
                    id: SavedQueryId(row.get(0)?),
                    name: row.get(1)?,
                    sql: row.get(2)?,
                    tags: Vec::new(),
                    connection: row.get::<_, Option<String>>(3)?.map(ProfileId::new),
                    created_at: from_millis(row.get(4)?),
                    updated_at: from_millis(row.get(5)?),
                    description: row.get(6)?,
                    created_by: row.get(7)?,
                    changed_by: row.get(8)?,
                    revision: row.get::<_, i64>(9)?.max(0) as u64,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut tags = self
            .connection
            .prepare_cached("SELECT tag FROM saved_query_tag WHERE query = ?1 ORDER BY position")?;
        for query in &mut queries {
            query.tags = tags
                .query_map([query.id.0], |row| row.get(0))?
                .collect::<Result<Vec<String>, _>>()?;
        }
        Ok(queries)
    }
}

/// The revision of the script `id`, which an assistant created and which isn't deleted.
fn assistant_revision(tx: &Transaction<'_>, id: SavedQueryId) -> Result<u64, ScriptError> {
    tx.query_row(
        "SELECT revision FROM saved_query
         WHERE id = ?1 AND created_by IS NOT NULL AND deleted_at IS NULL",
        [id.0],
        |row| row.get::<_, i64>(0),
    )
    .optional()?
    .map(|revision| revision.max(0) as u64)
    .ok_or(ScriptError::NotFound)
}

/// Replaces the tags of the saved query `id`.
fn write_tags(tx: &Transaction<'_>, id: SavedQueryId, tags: &[String]) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM saved_query_tag WHERE query = ?1", [id.0])?;
    let mut insert = tx
        .prepare_cached("INSERT INTO saved_query_tag (query, position, tag) VALUES (?1, ?2, ?3)")?;
    for (position, tag) in tags.iter().enumerate() {
        insert.execute(params![id.0, position as i64, tag])?;
    }
    Ok(())
}

/// Creates the file at `path` if it doesn't exist, readable and writable only by the user.
fn create_private_file(path: &Path) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).map(drop)
}

/// The words of a search, as [`HistoryFilter::text`] matches them: split at white space, empty
/// ones dropped.
pub fn search_words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

/// Escapes the wildcards of a `LIKE` pattern, with `\` as the escape character.
fn escape_like(word: &str) -> String {
    let mut escaped = String::with_capacity(word.len());
    for c in word.chars() {
        if matches!(c, '%' | '_' | '\\') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// Splits what the user typed as tags into tags: separated by commas or white space, with a
/// leading `#` dropped. A tag repeated in other letter case is kept once, as first written.
pub fn parse_tags(text: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for tag in text.split(|c: char| c == ',' || c.is_whitespace()) {
        let tag = tag.trim_start_matches('#');
        if tag.is_empty()
            || tags
                .iter()
                .any(|other| other.to_lowercase() == tag.to_lowercase())
        {
            continue;
        }
        tags.push(tag.to_owned());
    }
    tags
}

/// Tags as the user edits them: separated by a comma and a space. [`parse_tags`] reads them
/// back.
pub fn format_tags(tags: &[String]) -> String {
    tags.join(", ")
}

/// Milliseconds since the Unix epoch, negative before it.
fn to_millis(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_millis()).unwrap_or(i64::MAX),
        Err(before) => -i64::try_from(before.duration().as_millis()).unwrap_or(i64::MAX),
    }
}

fn from_millis(millis: i64) -> SystemTime {
    let magnitude = Duration::from_millis(millis.unsigned_abs());
    if millis >= 0 {
        UNIX_EPOCH.checked_add(magnitude).unwrap_or(UNIX_EPOCH)
    } else {
        UNIX_EPOCH.checked_sub(magnitude).unwrap_or(UNIX_EPOCH)
    }
}

#[cfg(test)]
mod tests;
