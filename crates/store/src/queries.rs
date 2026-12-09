//! The query history and saved queries, in an SQLite database on this machine (ADR 0020).
//!
//! The history records every statement the user runs: its text, the connection it ran on, when,
//! for how long, how many rows it returned or changed, and whether it succeeded. Saved queries
//! are statements the user named and tagged to keep at hand.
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
];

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
    /// The saved connection it ran on.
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
    /// The saved connection it ran on. The connection may have been deleted since.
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

/// A saved query.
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
            "UPDATE saved_query SET name = ?2, updated_at = ?3 WHERE id = ?1",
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

    /// The saved query `id`, if it exists.
    pub fn saved_query(&self, id: SavedQueryId) -> Result<Option<SavedQuery>, QueryStoreError> {
        Ok(self.load_saved(Some(id))?.into_iter().next())
    }

    /// Every saved query, by name (ignoring case), then by when it was saved.
    pub fn saved_queries(&self) -> Result<Vec<SavedQuery>, QueryStoreError> {
        self.load_saved(None)
    }

    fn load_saved(&self, only: Option<SavedQueryId>) -> Result<Vec<SavedQuery>, QueryStoreError> {
        let mut statement = self.connection.prepare_cached(
            "SELECT id, name, sql, connection, created_at, updated_at FROM saved_query
             WHERE ?1 IS NULL OR id = ?1
             ORDER BY name COLLATE NOCASE, created_at, id",
        )?;
        let mut queries = statement
            .query_map([only.map(|id| id.0)], |row| {
                Ok(SavedQuery {
                    id: SavedQueryId(row.get(0)?),
                    name: row.get(1)?,
                    sql: row.get(2)?,
                    tags: Vec::new(),
                    connection: row.get::<_, Option<String>>(3)?.map(ProfileId::new),
                    created_at: from_millis(row.get(4)?),
                    updated_at: from_millis(row.get(5)?),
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
