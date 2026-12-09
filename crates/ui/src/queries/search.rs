//! "Search queries": a palette-style dialog over the saved queries and the query history.
//!
//! Saved queries whose name or tags match come first, then the history entries whose text
//! contains every word typed, most recent first. The history is searched in the background on
//! every keystroke; an answer that arrives after a newer keystroke is dropped. Choosing a query
//! puts it into the editor worked in last, in place of its selection.

use std::cell::Cell;
use std::ops::Range;

use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::{
    App, AppContext as _, Context, Entity, Focusable as _, IntoElement, Render, Role, SharedString,
    Subscription, Task, TestSupportExt as _, WeakEntity, Window, div, prelude::*,
};
use sextant_store::queries::{HistoryEntry, HistoryFilter, SavedQuery};

use super::details::{PREVIEW_CHARS, entry_note, list_row, status_color};
use super::{Destination, library, place_query, preview, rank_saved, word_ranges};
use crate::t;
use crate::theme::{ActiveTokens as _, scale};
use crate::workspace::Workspace;

/// The most history entries the dialog lists; typing narrows them down.
pub const HISTORY_SHOWN: usize = 100;

/// One row of the dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// A saved query, and the parts of its name to highlight.
    Saved(SavedQuery, Vec<Range<usize>>),
    /// A history entry, and the parts of its text to highlight.
    Entry(HistoryEntry, Vec<Range<usize>>),
}

impl Found {
    /// The query's text.
    pub fn sql(&self) -> &str {
        match self {
            Self::Saved(query, _) => &query.sql,
            Self::Entry(entry, _) => &entry.sql,
        }
    }
}

/// The dialog's state.
pub struct QuerySearch {
    state: Entity<CommandState>,
    workspace: WeakEntity<Workspace>,
    query: String,
    saved: Vec<Found>,
    history: Vec<Found>,
    /// Tells the answer to the latest search apart from older ones.
    generation: u64,
    /// Whether a history search is under way.
    searching: bool,
    _search: Option<Task<()>>,
    _library: Subscription,
}

impl QuerySearch {
    fn new(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let library = library(cx);
        let observation = cx.observe(&library, |this: &mut Self, _, cx| this.search(cx));
        let mut this = Self {
            state: cx.new(|cx| CommandState::new(window, cx)),
            workspace,
            query: String::new(),
            saved: Vec::new(),
            history: Vec::new(),
            generation: 0,
            searching: false,
            _search: None,
            _library: observation,
        };
        this.search(cx);
        this
    }

    /// The query typed so far.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The rows shown: saved queries first, then history entries.
    pub fn rows(&self) -> impl Iterator<Item = &Found> {
        self.saved.iter().chain(&self.history)
    }

    /// The text of each row shown, in order.
    pub fn texts(&self) -> Vec<String> {
        self.rows().map(|found| found.sql().to_owned()).collect()
    }

    /// Whether a history search is under way.
    pub fn is_searching(&self) -> bool {
        self.searching
    }

    /// Searches for `query`.
    pub fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        query.clone_into(&mut self.query);
        self.search(cx);
    }

    /// Ranks the saved queries now, and searches the history in the background.
    fn search(&mut self, cx: &mut Context<Self>) {
        let library = library(cx);
        let saved = library.read(cx).saved_queries();
        self.saved = rank_saved(saved, &self.query)
            .into_iter()
            .map(|found| Found::Saved(saved[found.index].clone(), found.highlights))
            .collect();
        self.generation += 1;
        let generation = self.generation;
        let filter = HistoryFilter {
            text: self.query.clone(),
            ..HistoryFilter::default()
        };
        let answer = library.read(cx).search_history(filter, HISTORY_SHOWN, cx);
        self.searching = true;
        self._search = Some(cx.spawn(async move |this, cx| {
            let page = answer.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.searching = false;
                match page {
                    Ok(page) => {
                        let query = this.query.clone();
                        this.history = page
                            .entries
                            .into_iter()
                            .map(|entry| {
                                let shown = preview(&entry.sql, PREVIEW_CHARS);
                                let ranges = word_ranges(&shown, &query);
                                Found::Entry(entry, ranges)
                            })
                            .collect();
                    }
                    Err(err) => {
                        tracing::warn!(%err, "the query history could not be searched");
                        this.history.clear();
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Puts the query in row `row` into the editor worked in last, and closes the dialog.
    pub fn choose(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(found) = self.rows().nth(row).cloned() else {
            return;
        };
        window.close_dialog(cx);
        let connection = match &found {
            Found::Saved(query, _) => query.connection.clone(),
            Found::Entry(entry, _) => Some(entry.connection.clone()),
        };
        place_query(
            &self.workspace,
            found.sql(),
            connection,
            Destination::Editor,
            window,
            cx,
        );
    }
}

impl Render for QuerySearch {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items: Vec<CommandItem> = self
            .rows()
            .map(|found| {
                let found = found.clone();
                let label = match &found {
                    Found::Saved(query, _) => SharedString::from(query.name.clone()),
                    Found::Entry(entry, _) => preview(&entry.sql, PREVIEW_CHARS).into(),
                };
                CommandItem::new().label(label.clone()).child(move |_, cx| {
                    let tokens = *cx.tokens();
                    match &found {
                        Found::Saved(query, highlights) => {
                            let tags = query
                                .tags
                                .iter()
                                .map(|tag| format!("#{tag}"))
                                .collect::<Vec<_>>()
                                .join(" ");
                            let note = t!(
                                cx,
                                "search-saved-note",
                                tags = tags,
                                text = preview(&query.sql, PREVIEW_CHARS)
                            );
                            list_row(None, label.clone(), highlights, note, cx).into_any_element()
                        }
                        Found::Entry(entry, highlights) => list_row(
                            Some(status_color(entry.status, &tokens)),
                            label.clone(),
                            highlights,
                            entry_note(entry, cx),
                            cx,
                        )
                        .into_any_element(),
                    }
                })
            })
            .collect();
        let on_query = cx.entity().downgrade();
        let on_confirm = on_query.clone();
        div().id("query-search").child(
            Command::new(&self.state)
                .large()
                .bordered(false)
                .filterable(false)
                .max_h(scale::SIZE_PALETTE_LIST)
                .placeholder(t!(cx, "search-queries-placeholder"))
                .aria_label(t!(cx, "search-queries-label"))
                .items(items)
                .empty(|_, _, cx| {
                    let message = t!(cx, "search-queries-no-match");
                    div()
                        .id("query-search-no-match")
                        .role(Role::Status)
                        .aria_label(message.clone())
                        .test_support()
                        .p(scale::SPACE_MD)
                        .text_color(cx.tokens().text_muted)
                        .child(message)
                })
                .on_query(move |query, _, cx| {
                    on_query
                        .update(cx, |this, cx| this.set_query(query, cx))
                        .ok();
                })
                .on_confirm(move |index, window, cx| {
                    on_confirm
                        .update(cx, |this, cx| this.choose(index.row, window, cx))
                        .ok();
                }),
        )
    }
}

/// Opens "Search queries" over `window`. A chosen query goes into `workspace`'s editor.
pub fn open(
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<QuerySearch> {
    let dialog = cx.new(|cx| QuerySearch::new(workspace, window, cx));
    let focus_query = Cell::new(true);
    let shown = dialog.clone();
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus_query.replace(false) {
            let query = shown.read(cx).state.focus_handle(cx);
            query.focus(window, cx);
        }
        dialog
            .w(scale::SIZE_PALETTE_WIDTH)
            .close_button(false)
            .child(shown.clone())
    });
    dialog
}
