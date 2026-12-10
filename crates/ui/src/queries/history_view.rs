//! The query history, in a tab: every statement run, searchable and filtered by connection,
//! status and date, with the full text and details of the selected one.
//!
//! Typing searches the text (every word, in any order); the filters narrow the search. The
//! store answers in the background; the latest [`PAGE`] matches are listed. Enter puts the
//! selected statement into the editor worked in last; other shortcuts open it in a new editor,
//! save it as a named query, or remove it.

use std::time::{Duration, SystemTime};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{IndexPath, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, IntoElement,
    PromptButton, PromptLevel, Render, RenderOnce, Role, SharedString, Subscription, Task,
    TestSupportExt as _, WeakEntity, Window, div, prelude::*, relative,
};
use sextant_core::connection::ProfileId;
use sextant_store::queries::{HistoryEntry, HistoryFilter, HistoryPage, Status};

use super::details::{
    PREVIEW_CHARS, connection_name, entry_note, fact, list_row, sql_block, status_color,
    status_label, time_text,
};
use super::{
    DeleteQuery, Destination, LIST_KEY_CONTEXT, LibraryState, OpenQueryInNewEditor,
    SaveEntryAsQuery, library, place_query, preview, save_dialog, word_ranges,
};
use crate::connections::manager;
use crate::sql_editor::run::duration_text;
use crate::t;
use crate::theme::{ActiveTokens as _, scale};
use crate::workspace::{TabItem, Workspace};

/// The most entries the view lists; searching and filtering reach the older ones.
pub const PAGE: usize = 500;

/// How far back the history is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Period {
    /// All of it.
    #[default]
    AnyTime,
    /// The last 24 hours.
    Day,
    /// The last 7 days.
    Week,
    /// The last 30 days.
    Month,
}

impl Period {
    /// Every period, in the order the filter offers them.
    pub const ALL: [Self; 4] = [Self::AnyTime, Self::Day, Self::Week, Self::Month];

    /// The earliest time the period includes, counted back from `now`.
    pub fn since(self, now: SystemTime) -> Option<SystemTime> {
        let days = match self {
            Self::AnyTime => return None,
            Self::Day => 1,
            Self::Week => 7,
            Self::Month => 30,
        };
        now.checked_sub(Duration::from_secs(days * 24 * 60 * 60))
    }

    fn label(self, cx: &App) -> SharedString {
        match self {
            Self::AnyTime => t!(cx, "history-period-any"),
            Self::Day => t!(cx, "history-period-day"),
            Self::Week => t!(cx, "history-period-week"),
            Self::Month => t!(cx, "history-period-month"),
        }
    }
}

/// The status filter's choices: every status, then each one.
const STATUSES: [Option<Status>; 4] = [
    None,
    Some(Status::Succeeded),
    Some(Status::Failed),
    Some(Status::Canceled),
];

/// The query history view's state.
pub struct QueryHistoryView {
    list: Entity<CommandState>,
    workspace: WeakEntity<Workspace>,
    focus_handle: FocusHandle,
    query: String,
    connection: Option<ProfileId>,
    status: Option<Status>,
    period: Period,
    connection_select: Entity<SelectState<Vec<SharedString>>>,
    /// The label and the connection of each choice of the connection filter.
    connection_labels: Vec<SharedString>,
    connection_choices: Vec<Option<ProfileId>>,
    status_select: Entity<SelectState<Vec<SharedString>>>,
    period_select: Entity<SelectState<Vec<SharedString>>>,
    page: HistoryPage,
    /// The row selected in the list: the entry the actions use, and the row the list
    /// highlights.
    selected: Option<usize>,
    /// Whether the entries were replaced since the list's highlight was last set to
    /// [`Self::selected`]. The list keeps its highlight on a row number, so it can point at
    /// another entry until then.
    highlight_outdated: bool,
    /// Tells the answer to the latest search apart from older ones.
    generation: u64,
    /// Whether a search is under way.
    searching: bool,
    /// The library's history revision the page was searched at.
    revision: u64,
    _search: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl QueryHistoryView {
    /// The history of every connection, unfiltered.
    pub fn new(
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let list = cx.new(|cx| CommandState::new(window, cx));
        let status_labels: Vec<SharedString> = STATUSES
            .iter()
            .map(|status| match status {
                None => t!(cx, "history-status-any"),
                Some(status) => status_label(*status, cx),
            })
            .collect();
        let period_labels: Vec<SharedString> =
            Period::ALL.iter().map(|period| period.label(cx)).collect();
        let first = Some(IndexPath::default());
        let status_select = cx.new(|cx| SelectState::new(status_labels, first, window, cx));
        let period_select = cx.new(|cx| SelectState::new(period_labels, first, window, cx));
        let (connection_labels, connection_choices) = connection_choices(cx);
        let connection_select =
            cx.new(|cx| SelectState::new(connection_labels.clone(), first, window, cx));

        let library = library(cx);
        let subscriptions = vec![
            cx.observe_in(&library, window, |this: &mut Self, library, window, cx| {
                if library.read(cx).history_revision() != this.revision {
                    this.search(cx);
                }
                this.connections_changed(window, cx);
            }),
            cx.observe_in(&manager(cx), window, |this: &mut Self, _, window, cx| {
                this.connections_changed(window, cx);
            }),
            cx.subscribe(
                &connection_select,
                |this: &mut Self, select, _: &SelectEvent<Vec<SharedString>>, cx| {
                    let row = select.read(cx).selected_index(cx).map_or(0, |ix| ix.row);
                    let connection = this.connection_choices.get(row).cloned().flatten();
                    this.set_connection_filter(connection, cx);
                },
            ),
            cx.subscribe(
                &status_select,
                |this: &mut Self, select, _: &SelectEvent<Vec<SharedString>>, cx| {
                    let row = select.read(cx).selected_index(cx).map_or(0, |ix| ix.row);
                    this.set_status_filter(STATUSES.get(row).copied().flatten(), cx);
                },
            ),
            cx.subscribe(
                &period_select,
                |this: &mut Self, select, _: &SelectEvent<Vec<SharedString>>, cx| {
                    let row = select.read(cx).selected_index(cx).map_or(0, |ix| ix.row);
                    this.set_period(Period::ALL.get(row).copied().unwrap_or_default(), cx);
                },
            ),
        ];
        let mut this = Self {
            list,
            workspace,
            focus_handle: cx.focus_handle(),
            query: String::new(),
            connection: None,
            status: None,
            period: Period::AnyTime,
            connection_select,
            connection_labels,
            connection_choices,
            status_select,
            period_select,
            page: HistoryPage::default(),
            selected: None,
            highlight_outdated: false,
            generation: 0,
            searching: false,
            revision: 0,
            _search: None,
            _subscriptions: subscriptions,
        };
        this.search(cx);
        this
    }

    /// The entries listed, most recent first.
    pub fn entries(&self) -> &[HistoryEntry] {
        &self.page.entries
    }

    /// Whether more entries match than are listed.
    pub fn has_more(&self) -> bool {
        self.page.more
    }

    /// Whether a search is under way.
    pub fn is_searching(&self) -> bool {
        self.searching
    }

    /// The text searched for.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The filter in effect, without the time it is counted back from.
    pub fn filter(&self) -> (Option<&ProfileId>, Option<Status>, Period) {
        (self.connection.as_ref(), self.status, self.period)
    }

    /// The choices of the connection filter, in order: each one's label and connection, `None`
    /// for every connection.
    pub fn connection_choices(&self) -> impl Iterator<Item = (&str, Option<&ProfileId>)> {
        self.connection_labels
            .iter()
            .map(SharedString::as_ref)
            .zip(self.connection_choices.iter().map(Option::as_ref))
    }

    /// The selected entry.
    pub fn selected_entry(&self) -> Option<&HistoryEntry> {
        self.selected.and_then(|row| self.page.entries.get(row))
    }

    /// Selects the entry in row `row`.
    pub fn select(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        if row < self.page.entries.len() {
            self.list.update(cx, |list, cx| {
                list.set_selected_index(Some(IndexPath::new(row)), window, cx);
            });
            self.selected = Some(row);
            cx.notify();
        }
    }

    /// Searches for entries whose text contains every word of `query`.
    pub fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.query != query {
            query.clone_into(&mut self.query);
            self.search(cx);
        }
    }

    /// Shows only the entries of `connection`, or of every connection.
    pub fn set_connection_filter(&mut self, connection: Option<ProfileId>, cx: &mut Context<Self>) {
        if self.connection != connection {
            self.connection = connection;
            self.search(cx);
        }
    }

    /// Shows only the entries that ended with `status`, or all of them.
    pub fn set_status_filter(&mut self, status: Option<Status>, cx: &mut Context<Self>) {
        if self.status != status {
            self.status = status;
            self.search(cx);
        }
    }

    /// Shows only the entries of `period`.
    pub fn set_period(&mut self, period: Period, cx: &mut Context<Self>) {
        if self.period != period {
            self.period = period;
            self.search(cx);
        }
    }

    /// Searches the history again with the query and filters, in the background.
    fn search(&mut self, cx: &mut Context<Self>) {
        let library = library(cx);
        let filter = HistoryFilter {
            connection: self.connection.clone(),
            status: self.status,
            since: self.period.since(SystemTime::now()),
            text: self.query.clone(),
        };
        self.revision = library.read(cx).history_revision();
        self.generation += 1;
        let generation = self.generation;
        let answer = library.read(cx).search_history(filter, PAGE, cx);
        self.searching = true;
        self._search = Some(cx.spawn(async move |this, cx| {
            let page = answer.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.searching = false;
                let selected = this.selected_entry().map(|entry| entry.id);
                this.page = page.unwrap_or_else(|err| {
                    tracing::warn!(%err, "the query history could not be searched");
                    HistoryPage::default()
                });
                // The selection stays on its entry while it is still listed.
                this.selected = selected
                    .and_then(|id| this.page.entries.iter().position(|entry| entry.id == id))
                    .or((!this.page.entries.is_empty()).then_some(0));
                this.highlight_outdated = true;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn connections_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (labels, choices) = connection_choices(cx);
        if choices == self.connection_choices && labels == self.connection_labels {
            return;
        }
        let row = choices
            .iter()
            .position(|choice| *choice == self.connection)
            .unwrap_or(0);
        self.connection_choices = choices;
        self.connection_labels.clone_from(&labels);
        self.connection_select.update(cx, |select, cx| {
            select.set_items(labels, window, cx);
            select.set_selected_index(Some(IndexPath::new(row)), window, cx);
        });
        if row == 0 && self.connection.is_some() {
            self.set_connection_filter(None, cx);
        }
        cx.notify();
    }

    /// Puts the selected entry where `destination` says.
    pub fn place_selected(
        &mut self,
        destination: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(entry) = self.selected_entry().cloned() {
            place_query(
                &self.workspace,
                &entry.sql,
                Some(entry.connection),
                destination,
                window,
                cx,
            );
        }
    }

    /// Removes the selected entry from the history.
    pub fn delete_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.selected_entry().map(|entry| entry.id) {
            library(cx)
                .update(cx, |library, cx| library.delete_entry(id, cx))
                .detach();
        }
    }

    /// Opens the dialog that saves the selected entry as a named query.
    pub fn save_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = self.selected_entry().cloned() {
            save_dialog::open(
                save_dialog::Purpose::Save {
                    sql: entry.sql,
                    connection: Some(entry.connection),
                },
                window,
                cx,
            );
        }
    }

    fn render_filters(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        h_flex()
            .id("history-filters")
            .flex_none()
            .gap(scale::SPACE_SM)
            .child(
                Select::new(&self.connection_select)
                    .id("history-connection-filter")
                    .small()
                    .accessibility_label(t!(cx, "history-filter-connection")),
            )
            .child(
                Select::new(&self.status_select)
                    .id("history-status-filter")
                    .small()
                    .accessibility_label(t!(cx, "history-filter-status")),
            )
            .child(
                Select::new(&self.period_select)
                    .id("history-period-filter")
                    .small()
                    .accessibility_label(t!(cx, "history-filter-period")),
            )
            .child(div().flex_1())
            .child(
                Button::new("history-clear")
                    .small()
                    .ghost()
                    .label(match &self.connection {
                        Some(id) => t!(
                            cx,
                            "history-clear-connection",
                            connection = connection_name(id, cx).to_string()
                        ),
                        None => t!(cx, "history-clear-all"),
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        confirm_clear(this.connection.clone(), window, cx);
                    })),
            )
    }

    fn render_list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let items: Vec<CommandItem> = self
            .page
            .entries
            .iter()
            .map(|entry| {
                let entry = entry.clone();
                let label: SharedString = preview(&entry.sql, PREVIEW_CHARS).into();
                let highlights = word_ranges(&label, &self.query);
                CommandItem::new().label(label.clone()).child(move |_, cx| {
                    list_row(
                        Some(status_color(entry.status, cx.tokens())),
                        label.clone(),
                        &highlights,
                        entry_note(&entry, cx),
                        cx,
                    )
                })
            })
            .collect();
        let on_query = cx.entity().downgrade();
        let on_select = on_query.clone();
        let on_confirm = on_query.clone();
        let unavailable = match library(cx).read(cx).state() {
            LibraryState::Unavailable(reason) => Some(reason.clone()),
            _ => None,
        };
        let list = Command::new(&self.list)
            .bordered(false)
            .filterable(false)
            .size_full()
            .max_h(relative(1.))
            .placeholder(t!(cx, "history-search-placeholder"))
            .aria_label(t!(cx, "history-search-label"))
            .items(items)
            .empty(move |_, _, cx| {
                let message = match &unavailable {
                    Some(reason) => t!(cx, "history-unavailable", reason = reason.to_string()),
                    None => t!(cx, "history-empty"),
                };
                div()
                    .id("history-empty")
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
            .on_select(move |index, _, cx| {
                on_select
                    .update(cx, |this, cx| {
                        this.selected = Some(index.row);
                        cx.notify();
                    })
                    .ok();
            })
            .on_confirm(move |index, window, cx| {
                on_confirm
                    .update(cx, |this, cx| {
                        this.selected = Some(index.row);
                        this.place_selected(Destination::Editor, window, cx);
                    })
                    .ok();
            });
        // The list takes its new rows when it is rendered, and keeps its highlight on the row
        // number it had: render it first, then highlight the selected entry's row.
        let list = RenderOnce::render(list, window, cx).into_any_element();
        if std::mem::take(&mut self.highlight_outdated) {
            let row = self.selected.map(IndexPath::new);
            self.list.update(cx, |list, cx| {
                list.set_selected_index(row, window, cx);
            });
        }
        list
    }

    fn render_details(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = *cx.tokens();
        let Some(entry) = self.selected_entry().cloned() else {
            return v_flex().id("history-details").flex_1();
        };
        let rows = match (entry.status, entry.rows) {
            (_, Some(rows)) => rows.to_string().into(),
            (status, None) => status_label(status, cx),
        };
        v_flex()
            .id("history-details")
            .flex_1()
            .min_w_0()
            .gap(scale::SPACE_XS)
            .p(scale::SPACE_SM)
            .child(fact(
                "history-detail-connection",
                t!(cx, "history-detail-connection"),
                connection_name(&entry.connection, cx),
                &tokens,
            ))
            .child(fact(
                "history-detail-time",
                t!(cx, "history-detail-time"),
                time_text(entry.executed_at),
                &tokens,
            ))
            .child(fact(
                "history-detail-duration",
                t!(cx, "history-detail-duration"),
                duration_text(entry.duration, cx),
                &tokens,
            ))
            .child(fact(
                "history-detail-status",
                t!(cx, "history-detail-status"),
                status_label(entry.status, cx),
                &tokens,
            ))
            .child(fact(
                "history-detail-rows",
                t!(cx, "history-detail-rows"),
                rows,
                &tokens,
            ))
            .children(entry.error.as_ref().map(|error| {
                fact(
                    "history-detail-error",
                    t!(cx, "history-detail-error"),
                    SharedString::from(error.clone()),
                    &tokens,
                )
            }))
            .child(sql_block("history-detail-sql", &entry.sql, cx))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(scale::SPACE_SM)
                    .child(
                        Button::new("history-insert")
                            .small()
                            .primary()
                            .label(t!(cx, "queries-insert"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.place_selected(Destination::Editor, window, cx);
                            })),
                    )
                    .child(
                        Button::new("history-open")
                            .small()
                            .label(t!(cx, "command-open-query-in-new-editor"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.place_selected(Destination::NewEditor, window, cx);
                            })),
                    )
                    .child(
                        Button::new("history-save")
                            .small()
                            .label(t!(cx, "command-save-entry-as-query"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_selected(window, cx);
                            })),
                    )
                    .child(
                        Button::new("history-delete")
                            .small()
                            .ghost()
                            .label(t!(cx, "command-delete-query"))
                            .on_click(cx.listener(|this, _, _, cx| this.delete_selected(cx))),
                    ),
            )
    }
}

/// The connection filter's choices: every connection, then each saved one by name, then the
/// saved ones on other databases of their server, by name: those open now, and those the history
/// has entries of from earlier runs of the app.
fn connection_choices(cx: &mut App) -> (Vec<SharedString>, Vec<Option<ProfileId>>) {
    let recorded = library(cx).read(cx).history_connections().to_vec();
    let manager = manager(cx).read(cx);
    let mut labels = vec![t!(cx, "history-connection-any")];
    let mut choices = vec![None];
    for saved in manager.profiles() {
        labels.push(saved.profile.name.clone().into());
        choices.push(Some(saved.id.clone()));
    }
    let mut on_databases: Vec<(String, ProfileId)> = Vec::new();
    let open = manager.on_databases().map(|saved| &saved.id);
    let earlier = recorded.iter().filter(|id| id.on_database_of().is_some());
    for id in open.chain(earlier) {
        if on_databases.iter().any(|(_, known)| known == id) {
            continue;
        }
        // Those whose saved connection was deleted have no name, and are not offered.
        if let Some(name) = manager.connection_name(id, cx) {
            on_databases.push((name, id.clone()));
        }
    }
    on_databases.sort_by_cached_key(|(name, _)| name.to_lowercase());
    for (name, id) in on_databases {
        labels.push(name.into());
        choices.push(Some(id));
    }
    (labels, choices)
}

/// Asks whether to remove the history of `connection`, or all of it, and does so if the user
/// agrees.
pub fn confirm_clear(connection: Option<ProfileId>, window: &mut Window, cx: &mut App) {
    let question = match &connection {
        Some(id) => t!(
            cx,
            "history-clear-connection-prompt",
            connection = connection_name(id, cx).to_string()
        ),
        None => t!(cx, "history-clear-all-prompt"),
    };
    let answers = [
        PromptButton::ok(t!(cx, "history-clear-confirm")),
        PromptButton::cancel(t!(cx, "save-query-cancel")),
    ];
    let answer = crate::prompts::ask(
        PromptLevel::Warning,
        &question,
        Some(&t!(cx, "history-clear-detail")),
        &answers,
        window,
        cx,
    );
    window
        .spawn(cx, async move |cx| {
            if answer.await == Ok(0) {
                cx.update(|_, cx| {
                    library(cx)
                        .update(cx, |library, cx| library.clear_history(connection, cx))
                        .detach();
                })
                .ok();
            }
        })
        .detach();
}

impl Focusable for QueryHistoryView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.list.read(cx).focus_handle(cx)
    }
}

impl TabItem for QueryHistoryView {
    fn tab_title(&self, cx: &App) -> SharedString {
        t!(cx, "history-title")
    }
}

impl Render for QueryHistoryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let status = if self.page.more {
            t!(cx, "history-more", count = self.page.entries.len())
        } else {
            t!(cx, "history-count", count = self.page.entries.len())
        };
        v_flex()
            .id("query-history")
            .key_context(LIST_KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .p(scale::SPACE_SM)
            .gap(scale::SPACE_SM)
            .on_action(cx.listener(|this, _: &OpenQueryInNewEditor, window, cx| {
                this.place_selected(Destination::NewEditor, window, cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteQuery, _, cx| this.delete_selected(cx)))
            .on_action(cx.listener(|this, _: &SaveEntryAsQuery, window, cx| {
                this.save_selected(window, cx);
            }))
            .child(self.render_filters(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .gap(scale::SPACE_SM)
                    .child(
                        v_flex()
                            .w(relative(0.5))
                            .h_full()
                            .min_w_0()
                            .border(scale::SIZE_BORDER)
                            .border_color(tokens.border_subtle)
                            .rounded(scale::RADIUS_MD)
                            .child(self.render_list(window, cx)),
                    )
                    .child(self.render_details(cx)),
            )
            .child(
                div()
                    .id("history-status")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(status.clone())
                    .text_xs()
                    .text_color(tokens.text_muted)
                    .child(status),
            )
    }
}
