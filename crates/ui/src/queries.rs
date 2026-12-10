//! The query history and saved queries (ADR 0020).
//!
//! Every statement run from an editor is recorded in the history, with its connection, when it
//! ran, for how long, how many rows it returned or changed, and how it ended
//! ([`record_statement`]). A connection's "Keep query history" switch turns that off for it.
//! Saved queries are statements the user named and tagged.
//!
//! [`QueryLibrary`] is the one model of both. It owns the database
//! ([`sextant_store::queries::QueryStore`]) and runs every read and write on a background
//! executor; views ask it and observe it. Saved queries are few, so it keeps them in memory; the
//! history can hold hundreds of thousands of entries, so views search it page by page.
//!
//! Three views use it, each reachable from the command palette and a shortcut:
//!
//! - "Search queries" ([`search`]), a palette-style dialog over saved queries and the history.
//!   Choosing a query puts it into the editor.
//! - The query history tab ([`history_view`]): search with filters by connection, status and
//!   date, and the full text and details of each entry.
//! - The saved queries tab ([`saved_view`]): open, rename, tag and delete saved queries.
//!
//! Nothing here sends anything anywhere: the database is a file on this machine, readable only by
//! the user, and the log never contains query text.

mod details;
pub mod history_view;
pub mod save_dialog;
pub mod saved_view;
pub mod search;

use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use gpui_kit::{
    App, AppContext as _, Context, Entity, Global, SharedString, Task, WeakEntity, Window, actions,
};
use sextant_core::connection::ProfileId;
use sextant_mcp::tools::{ToolCall, ToolError};
use sextant_store::queries::{
    DATABASE_FILE, DELETED_SCRIPTS_KEPT, EntryId, HistoryFilter, HistoryPage, NewEntry,
    NewSavedQuery, QueryStore, QueryStoreError, Retention, SavedQuery, SavedQueryId, Status,
};

pub use history_view::QueryHistoryView;
pub use saved_view::SavedQueriesView;
pub use search::QuerySearch;

use crate::commands::{self, CommandSpec};
use crate::connections::manager;
use crate::palette::fuzzy_match;
use crate::sql_editor::SqlEditor;
use crate::t;
use crate::workspace::{self, Workspace};

/// The key context of the history and saved queries tabs. Their list shortcuts apply there.
pub const LIST_KEY_CONTEXT: &str = "QueryList";

/// How many recordings go by between two applications of the retention limits. They are also
/// applied when the database opens.
pub const RETENTION_INTERVAL: u32 = 100;

actions!(
    queries,
    [
        /// Search the saved queries and the query history, and put the chosen query into the
        /// editor.
        SearchQueries,
        /// Open the query history in a tab.
        ShowQueryHistory,
        /// Open the saved queries in a tab.
        ShowSavedQueries,
        /// Remove every statement from the query history, after asking.
        ClearQueryHistory,
        /// Save the editor's selection, or its whole text, as a named query.
        SaveQuery,
        /// Open the selected query in a new editor.
        OpenQueryInNewEditor,
        /// Remove the selected query or history entry.
        DeleteQuery,
        /// Save the selected history entry as a named query.
        SaveEntryAsQuery,
        /// Rename and tag the selected saved query.
        EditSavedQuery,
    ]
);

/// Registers the commands. Called by [`crate::init`].
pub(crate) fn init(cx: &mut App) {
    let workspace = |spec: CommandSpec| spec.context(workspace::KEY_CONTEXT);
    let list = |spec: CommandSpec| spec.context(LIST_KEY_CONTEXT);
    commands::register(
        cx,
        [
            workspace(CommandSpec::new(SearchQueries, |cx| {
                t!(cx, "command-search-queries")
            }))
            .default_keys(&["secondary-e"]),
            workspace(CommandSpec::new(ShowQueryHistory, |cx| {
                t!(cx, "command-show-query-history")
            }))
            .default_keys(&["secondary-shift-h"]),
            workspace(CommandSpec::new(ShowSavedQueries, |cx| {
                t!(cx, "command-show-saved-queries")
            }))
            .default_keys(&["secondary-shift-o"]),
            workspace(CommandSpec::new(ClearQueryHistory, |cx| {
                t!(cx, "command-clear-query-history")
            })),
            CommandSpec::new(SaveQuery, |cx| t!(cx, "command-save-query"))
                .context(crate::sql_editor::KEY_CONTEXT)
                .default_keys(&["secondary-alt-s"]),
            list(CommandSpec::new(OpenQueryInNewEditor, |cx| {
                t!(cx, "command-open-query-in-new-editor")
            }))
            .default_keys(&["secondary-enter"]),
            list(CommandSpec::new(DeleteQuery, |cx| {
                t!(cx, "command-delete-query")
            }))
            .default_keys(&["secondary-shift-backspace"]),
            list(CommandSpec::new(SaveEntryAsQuery, |cx| {
                t!(cx, "command-save-entry-as-query")
            }))
            .default_keys(&["secondary-alt-s"]),
            list(CommandSpec::new(EditSavedQuery, |cx| {
                t!(cx, "command-edit-saved-query")
            }))
            .default_keys(&["f2"]),
        ],
    );
}

/// Where the query database lives on this machine: [`DATABASE_FILE`] in the data directory.
/// `None` when the home directory is unknown.
pub fn default_path() -> Option<PathBuf> {
    sextant_store::fs::default_data_dir().map(|dir| dir.join(DATABASE_FILE))
}

/// Starts using the query database at `path`: opens it off the UI thread, applies the retention
/// limits and loads the saved queries. Call once, after [`crate::init`] and after the settings
/// are read. Statements run before it is open are recorded once it is. The task finishes once
/// the database is open, or failed to open.
pub fn open(path: PathBuf, cx: &mut App) -> Task<()> {
    library(cx).update(cx, |library, cx| {
        library.open_with(move || QueryStore::open(&path), cx)
    })
}

/// Starts using a database in memory, which is gone when the app quits. For tests, and for
/// machines without a home directory.
pub fn open_in_memory(cx: &mut App) -> Task<()> {
    library(cx).update(cx, |library, cx| {
        library.open_with(QueryStore::open_in_memory, cx)
    })
}

/// The app's query library, created closed on first use.
pub fn library(cx: &mut App) -> Entity<QueryLibrary> {
    if let Some(library) = cx.try_global::<ActiveLibrary>() {
        return library.0.clone();
    }
    let library = cx.new(|_| QueryLibrary::default());
    cx.set_global(ActiveLibrary(library.clone()));
    library
}

struct ActiveLibrary(Entity<QueryLibrary>);

impl Global for ActiveLibrary {}

/// Whether the query database can be used.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LibraryState {
    /// Not opened: nothing is recorded or kept.
    #[default]
    Closed,
    /// Being opened. Statements recorded meanwhile wait for it.
    Opening,
    /// Open.
    Open,
    /// It couldn't be opened. Nothing is recorded; the text says why.
    Unavailable(SharedString),
}

/// The query history and saved queries: the database, and the saved queries in memory.
#[derive(Default)]
pub struct QueryLibrary {
    store: Option<Arc<Mutex<QueryStore>>>,
    state: LibraryState,
    /// Statements recorded while the database opens.
    pending: Vec<NewEntry>,
    /// Every saved query, by name.
    saved: Vec<SavedQuery>,
    /// Changes whenever the history changes, so views know to search again.
    history_revision: u64,
    /// Every connection the history has entries of.
    history_connections: Vec<ProfileId>,
    /// Statements recorded since the retention limits were last applied.
    since_retention: u32,
}

impl QueryLibrary {
    /// Whether the database can be used.
    pub fn state(&self) -> &LibraryState {
        &self.state
    }

    /// Every saved query, by name.
    pub fn saved_queries(&self) -> &[SavedQuery] {
        &self.saved
    }

    /// The saved query `id`, if it exists.
    pub fn saved_query(&self, id: SavedQueryId) -> Option<&SavedQuery> {
        self.saved.iter().find(|query| query.id == id)
    }

    /// A number that changes whenever the history changes.
    pub fn history_revision(&self) -> u64 {
        self.history_revision
    }

    /// Every connection the history has entries of, in the order of their ids. Some may have
    /// been deleted, or opened on another database in an earlier run of the app.
    pub fn history_connections(&self) -> &[ProfileId] {
        &self.history_connections
    }

    fn open_with(
        &mut self,
        open: impl FnOnce() -> Result<QueryStore, QueryStoreError> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        self.state = LibraryState::Opening;
        self.store = None;
        let retention = retention(cx);
        cx.spawn(async move |this, cx| {
            let opened = cx
                .background_spawn(async move {
                    let mut store = open()?;
                    let now = SystemTime::now();
                    let removed = store.apply_retention(retention, now)?;
                    store.purge_deleted_scripts(
                        now.checked_sub(DELETED_SCRIPTS_KEPT).unwrap_or(now),
                    )?;
                    let saved = store.saved_queries()?;
                    let connections = store.history_connections()?;
                    Ok::<_, QueryStoreError>((store, saved, connections, removed))
                })
                .await;
            this.update(cx, |this, cx| this.opened(opened, cx)).ok();
        })
    }

    fn opened(
        &mut self,
        opened: Result<(QueryStore, Vec<SavedQuery>, Vec<ProfileId>, usize), QueryStoreError>,
        cx: &mut Context<Self>,
    ) {
        match opened {
            Ok((store, saved, connections, removed)) => {
                tracing::debug!(
                    saved = saved.len(),
                    removed,
                    "query history and saved queries opened"
                );
                self.store = Some(Arc::new(Mutex::new(store)));
                self.saved = saved;
                self.history_connections = connections;
                self.state = LibraryState::Open;
                for entry in std::mem::take(&mut self.pending) {
                    self.write(entry, cx);
                }
            }
            Err(err) => {
                tracing::warn!(%err, "the query history and saved queries are not available");
                self.state = LibraryState::Unavailable(err.to_string().into());
                self.pending.clear();
                self.saved.clear();
                self.history_connections.clear();
            }
        }
        self.history_revision += 1;
        cx.notify();
    }

    /// Records a statement in the history, in the background.
    pub fn record(&mut self, entry: NewEntry, cx: &mut Context<Self>) {
        match self.state {
            LibraryState::Open => self.write(entry, cx),
            LibraryState::Opening => self.pending.push(entry),
            LibraryState::Closed | LibraryState::Unavailable(_) => {}
        }
    }

    fn write(&mut self, entry: NewEntry, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        self.since_retention += 1;
        let retain = (self.since_retention >= RETENTION_INTERVAL).then(|| {
            self.since_retention = 0;
            retention(cx)
        });
        cx.spawn(async move |this, cx| {
            let written = cx
                .background_spawn(async move {
                    let mut store = lock(&store);
                    store.record(&entry)?;
                    if let Some(retention) = retain {
                        store.apply_retention(retention, SystemTime::now())?;
                    }
                    store.history_connections()
                })
                .await;
            let connections = written
                .inspect_err(|err| {
                    tracing::warn!(%err, "a statement could not be recorded in the query history");
                })
                .ok();
            this.update(cx, |this, cx| this.history_changed(connections, cx))
                .ok();
        })
        .detach();
    }

    /// Notes that the history changed, and now has entries of `connections` when they could be
    /// read.
    fn history_changed(&mut self, connections: Option<Vec<ProfileId>>, cx: &mut Context<Self>) {
        self.history_revision += 1;
        if let Some(connections) = connections {
            self.history_connections = connections;
        }
        cx.notify();
    }

    /// Finds the history entries that match `filter`, most recent first, at most `limit`.
    pub fn search_history(
        &self,
        filter: HistoryFilter,
        limit: usize,
        cx: &App,
    ) -> Task<Result<HistoryPage, SharedString>> {
        let Some(store) = self.store.clone() else {
            return Task::ready(Ok(HistoryPage::default()));
        };
        cx.background_spawn(async move {
            lock(&store)
                .search_history(&filter, limit)
                .map_err(|err| SharedString::from(err.to_string()))
        })
    }

    /// Removes one history entry.
    pub fn delete_entry(&mut self, id: EntryId, cx: &mut Context<Self>) -> Task<()> {
        self.change_history(move |store| store.delete_entry(id).map(drop), cx)
    }

    /// Removes the history of `connection`, or all of it.
    pub fn clear_history(
        &mut self,
        connection: Option<ProfileId>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        self.change_history(
            move |store| {
                let removed = store.clear_history(connection.as_ref())?;
                tracing::debug!(removed, "query history cleared");
                Ok(())
            },
            cx,
        )
    }

    fn change_history(
        &mut self,
        change: impl FnOnce(&mut QueryStore) -> Result<(), QueryStoreError> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let Some(store) = self.store.clone() else {
            return Task::ready(());
        };
        cx.spawn(async move |this, cx| {
            let changed = cx
                .background_spawn(async move {
                    let mut store = lock(&store);
                    change(&mut store)?;
                    store.history_connections()
                })
                .await;
            let connections = changed
                .inspect_err(|err| tracing::warn!(%err, "the query history could not be changed"))
                .ok();
            this.update(cx, |this, cx| this.history_changed(connections, cx))
                .ok();
        })
    }

    /// Saves a query. The task resolves to it as saved, or `None` if it couldn't be.
    pub fn save_query(
        &mut self,
        query: NewSavedQuery,
        cx: &mut Context<Self>,
    ) -> Task<Option<SavedQuery>> {
        let Some(store) = self.store.clone() else {
            return Task::ready(None);
        };
        cx.spawn(async move |this, cx| {
            let saved = cx
                .background_spawn(async move { lock(&store).save_query(&query) })
                .await;
            match saved {
                Ok(saved) => {
                    this.update(cx, |this, cx| {
                        this.saved.push(saved.clone());
                        sort_saved(&mut this.saved);
                        cx.notify();
                    })
                    .ok();
                    Some(saved)
                }
                Err(err) => {
                    tracing::warn!(%err, "a query could not be saved");
                    None
                }
            }
        })
    }

    /// Gives the saved query `id` a new name and tags.
    pub fn update_query(
        &mut self,
        id: SavedQueryId,
        name: String,
        tags: Vec<String>,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let Some(store) = self.store.clone() else {
            return Task::ready(false);
        };
        cx.spawn(async move |this, cx| {
            let (written_name, written_tags) = (name.clone(), tags.clone());
            let updated = cx
                .background_spawn(async move {
                    lock(&store).update_query(id, &written_name, &written_tags)
                })
                .await;
            match updated {
                Ok(true) => this
                    .update(cx, |this, cx| {
                        if let Some(query) = this.saved.iter_mut().find(|query| query.id == id) {
                            query.name = name;
                            query.tags = tags;
                            query.updated_at = SystemTime::now();
                        }
                        sort_saved(&mut this.saved);
                        cx.notify();
                    })
                    .is_ok(),
                Ok(false) => false,
                Err(err) => {
                    tracing::warn!(%err, "a saved query could not be changed");
                    false
                }
            }
        })
    }

    /// Removes the saved query `id`.
    pub fn delete_query(&mut self, id: SavedQueryId, cx: &mut Context<Self>) -> Task<()> {
        let Some(store) = self.store.clone() else {
            return Task::ready(());
        };
        cx.spawn(async move |this, cx| {
            let deleted = cx
                .background_spawn(async move { lock(&store).delete_query(id) })
                .await;
            if let Err(err) = deleted {
                tracing::warn!(%err, "a saved query could not be deleted");
                return;
            }
            this.update(cx, |this, cx| {
                this.saved.retain(|query| query.id != id);
                cx.notify();
            })
            .ok();
        })
    }
}

/// What an assistant's tool call did ([`QueryLibrary::run_assistant`]).
#[derive(Debug)]
pub struct AssistantRun {
    /// The scripts whose text the user had changed in an editor, saved before the call ran, with
    /// the text saved.
    pub synced: Vec<(SavedQuery, String)>,
    /// The call's result.
    pub outcome: Result<crate::assistants::tools::Executed, ToolError>,
}

impl QueryLibrary {
    /// Runs an assistant's tool call against the scripts, off the UI thread. First the text the
    /// user typed in the editors of assistants' scripts, `edits`, is saved, so that the call sees
    /// the user's latest text and a change based on an older revision is refused.
    pub fn run_assistant(
        &mut self,
        client: String,
        call: ToolCall,
        edits: Vec<(SavedQueryId, String)>,
        connections: Vec<crate::assistants::tools::KnownConnection>,
        cx: &mut Context<Self>,
    ) -> Task<AssistantRun> {
        let Some(store) = self.store.clone() else {
            let reason = match &self.state {
                LibraryState::Unavailable(reason) => reason.to_string(),
                LibraryState::Closed | LibraryState::Opening | LibraryState::Open => {
                    String::from("its script storage is still opening. Try again.")
                }
            };
            return Task::ready(AssistantRun {
                synced: Vec::new(),
                outcome: Err(ToolError::unavailable(&reason)),
            });
        };
        cx.spawn(async move |this, cx| {
            let (run, saved) = cx
                .background_spawn(async move {
                    let mut store = lock(&store);
                    let mut synced = Vec::new();
                    for (id, text) in edits {
                        match store.save_script_text(id, &text) {
                            Ok(Some(script)) => synced.push((script, text)),
                            Ok(None) => {}
                            Err(err) => tracing::warn!(%err, "a script could not be saved"),
                        }
                    }
                    let outcome = crate::assistants::tools::execute(
                        &mut store,
                        &client,
                        call,
                        &connections,
                        SystemTime::now(),
                    );
                    let saved = store.saved_queries();
                    (AssistantRun { synced, outcome }, saved)
                })
                .await;
            match saved {
                Ok(saved) => {
                    this.update(cx, |this, cx| {
                        this.saved = saved;
                        cx.notify();
                    })
                    .ok();
                }
                Err(err) => tracing::warn!(%err, "the saved queries could not be read"),
            }
            run
        })
    }

    /// Saves the text the user typed into the script `id`. The task resolves to the script as
    /// saved, or `None` when it no longer exists.
    pub fn save_script_text(
        &mut self,
        id: SavedQueryId,
        text: String,
        cx: &mut Context<Self>,
    ) -> Task<Option<SavedQuery>> {
        self.change_scripts(move |store| store.save_script_text(id, &text), cx)
    }

    /// Brings back the script an assistant deleted last. The task resolves to it, or `None`
    /// when there is none to restore.
    pub fn restore_last_deleted(&mut self, cx: &mut Context<Self>) -> Task<Option<SavedQuery>> {
        self.change_scripts(
            |store| match store.deleted_scripts()?.first() {
                Some(script) => store.restore_script(script.id),
                None => Ok(None),
            },
            cx,
        )
    }

    /// Runs `change` off the UI thread, then reads the saved queries again.
    fn change_scripts(
        &mut self,
        change: impl FnOnce(&mut QueryStore) -> Result<Option<SavedQuery>, QueryStoreError>
        + Send
        + 'static,
        cx: &mut Context<Self>,
    ) -> Task<Option<SavedQuery>> {
        let Some(store) = self.store.clone() else {
            return Task::ready(None);
        };
        cx.spawn(async move |this, cx| {
            let changed = cx
                .background_spawn(async move {
                    let mut store = lock(&store);
                    let changed = change(&mut store)?;
                    Ok::<_, QueryStoreError>((changed, store.saved_queries()?))
                })
                .await;
            match changed {
                Ok((changed, saved)) => {
                    this.update(cx, |this, cx| {
                        this.saved = saved;
                        cx.notify();
                    })
                    .ok();
                    changed
                }
                Err(err) => {
                    tracing::warn!(%err, "a script could not be changed");
                    None
                }
            }
        })
    }
}

/// Locks the store. A thread that panicked while holding it left nothing half-written: SQLite
/// rolls back what wasn't committed.
fn lock(store: &Mutex<QueryStore>) -> MutexGuard<'_, QueryStore> {
    store
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Saved queries by name, ignoring case, then oldest first.
fn sort_saved(saved: &mut [SavedQuery]) {
    saved.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.created_at.cmp(&b.created_at))
            .then(a.id.cmp(&b.id))
    });
}

/// The retention limits from the settings.
fn retention(cx: &App) -> Retention {
    let settings = crate::settings::get(cx);
    Retention {
        max_entries: settings.history_max_entries,
        max_age: Duration::from_secs(u64::from(settings.history_max_age_days) * 24 * 60 * 60),
    }
}

/// How a statement run from an editor ended, for the history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatementOutcome {
    /// It ran to the end, returning or changing this many rows.
    Succeeded {
        /// The rows it returned, or else the rows it changed.
        rows: u64,
    },
    /// It failed with this error.
    Failed {
        /// The error's message.
        error: String,
    },
    /// The user canceled it.
    Canceled,
}

/// Records a statement that ran on `connection`, unless the connection doesn't keep a history,
/// or no longer exists.
pub fn record_statement(
    connection: &ProfileId,
    sql: &str,
    executed_at: SystemTime,
    duration: Duration,
    outcome: StatementOutcome,
    cx: &mut App,
) {
    let keeps = manager(cx)
        .read(cx)
        .profile(connection)
        .is_some_and(|profile| profile.keep_history);
    if !keeps || sql.trim().is_empty() {
        return;
    }
    let (status, rows, error) = match outcome {
        StatementOutcome::Succeeded { rows } => (Status::Succeeded, Some(rows), None),
        StatementOutcome::Failed { error } => (Status::Failed, None, Some(error)),
        StatementOutcome::Canceled => (Status::Canceled, None, None),
    };
    let entry = NewEntry {
        connection: connection.clone(),
        sql: sql.trim().to_owned(),
        executed_at,
        duration,
        rows,
        status,
        error,
    };
    library(cx).update(cx, |library, cx| library.record(entry, cx));
}

/// The first line of `sql` with white space runs collapsed, at most `max` characters long: how a
/// query is shown in a list.
pub fn preview(sql: &str, max: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    for word in sql.split_whitespace() {
        if count > 0 {
            if count >= max {
                break;
            }
            out.push(' ');
            count += 1;
        }
        for c in word.chars() {
            if count >= max {
                out.push('…');
                return out;
            }
            out.push(c);
            count += 1;
        }
    }
    out
}

/// The byte ranges of `text` where each of the words of `query` appears, ignoring ASCII case,
/// merged and in order: what a history search matched, to highlight. Empty if some word
/// doesn't appear.
pub fn word_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    let haystack = text.to_ascii_lowercase();
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for word in query.split_whitespace() {
        let needle = word.to_ascii_lowercase();
        let mut found = false;
        let mut from = 0;
        while let Some(at) = haystack[from..].find(&needle) {
            let start = from + at;
            ranges.push(start..start + needle.len());
            found = true;
            from = start + needle.len().max(1);
            if from > haystack.len() {
                break;
            }
        }
        if !found {
            return Vec::new();
        }
    }
    ranges.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

/// A saved query matched against a search: which one, how well, and what to highlight in its
/// name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedMatch {
    /// The query's index in the list given to [`rank_saved`].
    pub index: usize,
    /// The byte ranges of its name to highlight.
    pub highlights: Vec<Range<usize>>,
}

/// Orders the saved queries that match `query`, best first: those whose name or tags match
/// fuzzily (as the command palette matches), then those whose text contains every word. With an
/// empty query, all of them, by name.
pub fn rank_saved(saved: &[SavedQuery], query: &str) -> Vec<SavedMatch> {
    if query.trim().is_empty() {
        return (0..saved.len())
            .map(|index| SavedMatch {
                index,
                highlights: Vec::new(),
            })
            .collect();
    }
    let mut ranked: Vec<(i32, SavedMatch)> = saved
        .iter()
        .enumerate()
        .filter_map(|(index, saved)| {
            if let Some(found) = fuzzy_match(query, &saved.name) {
                return Some((
                    found.score().saturating_add(1_000),
                    SavedMatch {
                        index,
                        highlights: found.ranges().to_vec(),
                    },
                ));
            }
            let tags = saved.tags.join(" ");
            if let Some(found) = fuzzy_match(query, &tags) {
                return Some((
                    found.score(),
                    SavedMatch {
                        index,
                        highlights: Vec::new(),
                    },
                ));
            }
            (!word_ranges(&saved.sql, query).is_empty()).then_some((
                i32::MIN,
                SavedMatch {
                    index,
                    highlights: Vec::new(),
                },
            ))
        })
        .collect();
    ranked.sort_by(|(score_a, a), (score_b, b)| {
        score_b.cmp(score_a).then_with(|| {
            saved[a.index]
                .name
                .to_lowercase()
                .cmp(&saved[b.index].name.to_lowercase())
        })
    });
    ranked.into_iter().map(|(_, found)| found).collect()
}

/// Where a query chosen in one of the views goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    /// Into the editor the user worked in last, replacing its selection. A new editor when no
    /// editor is open.
    Editor,
    /// Into a new editor.
    NewEditor,
}

/// Puts `sql` where `destination` says, in `workspace`, and focuses the editor. A new editor
/// runs on `connection` when it is given, else on the active tab's connection.
pub fn place_query(
    workspace: &WeakEntity<Workspace>,
    sql: &str,
    connection: Option<ProfileId>,
    destination: Destination,
    window: &mut Window,
    cx: &mut App,
) {
    let sql = sql.to_owned();
    let workspace = workspace.clone();
    // The view that asks is being updated; opening and focusing tabs reads every tab.
    window.defer(cx, move |window, cx| {
        workspace
            .update(cx, |workspace, cx| {
                let target = match destination {
                    Destination::Editor => workspace.last_editor(),
                    Destination::NewEditor => None,
                };
                match target {
                    Some(editor) => {
                        workspace.open_tab(editor.clone(), window, cx);
                        editor.update(cx, |editor, cx| editor.insert_text(&sql, window, cx));
                    }
                    None => {
                        // A connection on another database of a saved connection, recorded in
                        // an earlier run, is made again to open that database. A deleted one
                        // stays as it is: the editor says so rather than run elsewhere.
                        let connection = connection.map(|id| {
                            manager(cx)
                                .update(cx, |manager, cx| manager.resolve(&id, cx))
                                .unwrap_or(id)
                        });
                        let editor = crate::sql_editor::new_editor(workspace, window, cx);
                        editor.update(cx, |editor, cx| {
                            if connection.is_some() {
                                editor.set_connection(connection, cx);
                            }
                            editor.insert_text(&sql, window, cx);
                        });
                    }
                }
            })
            .ok();
    });
}

/// Opens the dialog that saves `sql` as a named query, for `connection`.
pub fn save_dialog(
    sql: String,
    connection: Option<ProfileId>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<save_dialog::SaveQueryDialog> {
    save_dialog::open(save_dialog::Purpose::Save { sql, connection }, window, cx)
}

/// What the editor's "Save query" saves: the selection, or the whole text when nothing is
/// selected. `None` when that is only white space.
pub fn text_to_save(editor: &SqlEditor, cx: &App) -> Option<String> {
    let state = editor.editor().read(cx);
    let text = state.text().to_string();
    let selection = state.selected_range();
    let chosen = if selection.is_empty() {
        text.as_str()
    } else {
        text.get(selection).unwrap_or_default()
    };
    let trimmed = chosen.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[cfg(test)]
mod tests;
