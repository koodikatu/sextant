//! The saved connections in the sidebar: a search field over a list, with each connection's
//! environment color, tags and whether it is open.
//!
//! Focus sits in the search field. Typing filters, the arrows move the selection, Enter opens
//! the selected connection, and the list's commands (edit, duplicate, delete) act on it.

use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::list::{List, ListDelegate, ListEvent, ListItem, ListState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu};
use gpui_kit::component::{
    Icon, IconName, IndexPath, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, ElementId, Entity, FocusHandle, Focusable, Role, SharedString,
    Subscription, Task, TestSupportExt as _, Window, div, prelude::*,
};
use sextant_core::connection::{ConnectionProfile, ProfileId};

use super::manager::{ConnectionManager, SessionState, manager};
use super::{
    DeleteConnection, DuplicateConnection, EditConnection, LIST_CONTEXT, OpenConnection,
    connection_tags, environment_name, marker, marker_color,
};
use crate::list_gutter;
use crate::t;
use crate::theme::{ActiveTokens as _, scale};

/// The id of the area the list's rows scroll in.
pub(crate) const ROWS: &str = "connection-list-rows";

/// Whether a connection in the list is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowState {
    /// Not open.
    Closed,
    /// Being opened.
    Connecting,
    /// Open.
    Open,
    /// The last attempt failed, or the connection was lost.
    Failed,
}

/// One connection in the list.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    id: ProfileId,
    profile: ConnectionProfile,
    state: RowState,
}

impl Row {
    /// Where the connection goes: `user@host:port/database`, leaving out what is unset.
    fn target(&self) -> String {
        sextant_store::import::default_name(&self.profile)
    }
}

/// Whether a connection matches what was typed in the search field: every word appears in its
/// name, host, database, user or environment, ignoring case.
pub fn matches(profile: &ConnectionProfile, environment: &str, query: &str) -> bool {
    let haystack = [
        profile.name.as_str(),
        profile.host.as_str(),
        profile.database.as_str(),
        profile.user.as_str(),
        environment,
        profile.environment.map_or("", |env| env.key()),
    ]
    .join("\n")
    .to_lowercase();
    query
        .split_whitespace()
        .all(|word| haystack.contains(&word.to_lowercase()))
}

/// The rows of the list, and which of them the search shows.
pub struct ConnectionRows {
    rows: Vec<Row>,
    /// Indices into `rows` of the rows the search shows, in order.
    shown: Vec<usize>,
    query: String,
    /// Index into `shown`.
    selected: Option<usize>,
    loading: bool,
    /// The environment names, in the user's language, for searching.
    environment_names: Vec<String>,
}

impl ConnectionRows {
    fn new() -> Self {
        Self {
            rows: Vec::new(),
            shown: Vec::new(),
            query: String::new(),
            selected: None,
            loading: false,
            environment_names: Vec::new(),
        }
    }

    /// Takes over new rows. The selection stays on the same connection, or moves to a
    /// connection that was just added, so a new connection is selected once it is saved.
    fn set_rows(&mut self, rows: Vec<Row>, environment_names: Vec<String>) {
        let had_rows = !self.loading;
        let mut selected = self.selected_id();
        if had_rows {
            let added: Vec<&ProfileId> = rows
                .iter()
                .map(|row| &row.id)
                .filter(|id| !self.rows.iter().any(|old| &old.id == *id))
                .collect();
            if let [added] = added.as_slice() {
                selected = Some((*added).clone());
            }
        }
        self.rows = rows;
        self.environment_names = environment_names;
        self.select_after_filter(selected);
    }

    fn filter(&mut self) {
        let selected = self.selected_id();
        self.select_after_filter(selected);
    }

    /// Recomputes which rows the search shows, then selects `selected` if shown, else the
    /// first row.
    fn select_after_filter(&mut self, selected: Option<ProfileId>) {
        self.shown = self
            .rows
            .iter()
            .enumerate()
            .filter(|(index, row)| {
                let environment = self
                    .environment_names
                    .get(*index)
                    .map_or("", String::as_str);
                matches(&row.profile, environment, &self.query)
            })
            .map(|(index, _)| index)
            .collect();
        self.selected = selected
            .and_then(|id| self.position(&id))
            .or_else(|| (!self.shown.is_empty()).then_some(0));
    }

    fn position(&self, id: &ProfileId) -> Option<usize> {
        self.shown
            .iter()
            .position(|index| &self.rows[*index].id == id)
    }

    fn selected_id(&self) -> Option<ProfileId> {
        let index = *self.shown.get(self.selected?)?;
        Some(self.rows[index].id.clone())
    }

    fn shown_row(&self, position: usize) -> Option<&Row> {
        self.shown.get(position).map(|index| &self.rows[*index])
    }
}

impl ListDelegate for ConnectionRows {
    type Item = ListItem;

    fn perform_search(
        &mut self,
        query: &str,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        self.query = query.to_owned();
        self.filter();
        cx.notify();
        Task::ready(())
    }

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.shown.len()
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<Self::Item> {
        let row = self.shown_row(ix.row)?.clone();
        let tokens = *cx.tokens();
        let scope = format!("connection-{}", row.id);
        let state_label = match row.state {
            RowState::Closed => None,
            RowState::Connecting => Some((
                IconName::LoaderCircle,
                tokens.text_muted,
                t!(cx, "connection-state-connecting"),
            )),
            RowState::Open => Some((
                IconName::CircleCheck,
                tokens.status_success,
                t!(cx, "connection-state-open"),
            )),
            RowState::Failed => Some((
                IconName::CircleAlert,
                tokens.status_danger,
                t!(cx, "connection-state-failed"),
            )),
        };
        let mut label = row.profile.name.clone();
        if let Some(environment) = row.profile.environment {
            label = format!("{label}, {}", environment_name(environment, cx));
        }
        if let Some((_, _, state)) = &state_label {
            label = format!("{label}, {state}");
        }
        let selected = self.selected == Some(ix.row);
        let item = ListItem::new(ElementId::Name(scope.clone().into()))
            .accessibility_label(label)
            .selected(selected)
            .child(list_gutter::row_content(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(scale::SPACE_SM)
                    .child(marker(
                        format!("{scope}-color"),
                        div()
                            .w(scale::SPACE_XS)
                            .h(scale::SIZE_ICON)
                            .rounded(scale::RADIUS_SM),
                        marker_color(&row.profile, &tokens),
                        row.profile.color,
                        cx,
                    ))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(row.profile.name.clone()))
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(tokens.text_muted)
                                    .child(row.target()),
                            ),
                    )
                    .children(connection_tags(&scope, &row.profile, &tokens, cx))
                    .children(state_label.map(|(icon, color, text)| {
                        div()
                            .id(SharedString::from(format!("{scope}-state")))
                            .test_support()
                            .role(Role::Status)
                            .aria_label(text.clone())
                            .flex_none()
                            .tooltip(move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(text.clone())
                                    .build(window, cx)
                            })
                            .child(Icon::new(icon).small().text_color(color))
                    })),
            ));
        Some(item)
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        let message = if self.rows.is_empty() {
            t!(cx, "workspace-sidebar-empty")
        } else {
            t!(cx, "connection-list-no-match")
        };
        div()
            .id("connection-list-empty")
            .test_support()
            .role(Role::Status)
            .aria_label(message.clone())
            .p(scale::SPACE_MD)
            .text_color(cx.tokens().text_muted)
            .child(message)
    }

    fn loading(&self, _: &App) -> bool {
        self.loading
    }

    fn set_selected_index(
        &mut self,
        ix: Option<IndexPath>,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        self.selected = ix.map(|ix| ix.row);
        cx.notify();
    }

    fn set_right_clicked_index(
        &mut self,
        ix: Option<IndexPath>,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        // A right click selects the row, so the context menu's commands act on it.
        if let Some(ix) = ix {
            self.selected = Some(ix.row);
            cx.notify();
        }
    }
}

/// The searchable list of saved connections in the sidebar.
pub struct ConnectionList {
    list: Entity<ListState<ConnectionRows>>,
    /// The deletion waiting for confirmation, so a second request doesn't open a second dialog.
    confirming_delete: bool,
    _subscriptions: Vec<Subscription>,
}

impl ConnectionList {
    /// The list of the app's connections.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let manager = manager(cx);
        let list = cx.new(|cx| ListState::new(ConnectionRows::new(), window, cx).searchable(true));
        let subscriptions = vec![
            cx.observe_in(&manager, window, |this, manager, window, cx| {
                this.refresh(&manager, window, cx)
            }),
            cx.subscribe_in(&list, window, |this, _, event: &ListEvent, window, cx| {
                if let ListEvent::Confirm(_) = event {
                    this.open_selected(window, cx);
                }
            }),
        ];
        let mut this = Self {
            list,
            confirming_delete: false,
            _subscriptions: subscriptions,
        };
        this.refresh(&manager, window, cx);
        this
    }

    /// Takes over the manager's profiles and connection states, keeping the selection.
    fn refresh(
        &mut self,
        manager: &Entity<ConnectionManager>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let manager = manager.read(cx);
        let rows: Vec<Row> = manager
            .profiles()
            .iter()
            .map(|saved| Row {
                id: saved.id.clone(),
                profile: saved.profile.clone(),
                state: match manager.state(&saved.id) {
                    None => RowState::Closed,
                    Some(SessionState::Connecting) => RowState::Connecting,
                    Some(SessionState::Open(_)) => RowState::Open,
                    Some(SessionState::Failed(failure)) if failure.is_canceled() => {
                        RowState::Closed
                    }
                    Some(SessionState::Failed(_) | SessionState::Lost(_)) => RowState::Failed,
                },
            })
            .collect();
        let environment_names = rows
            .iter()
            .map(|row| {
                row.profile
                    .environment
                    .map(|env| environment_name(env, cx).to_string())
                    .unwrap_or_default()
            })
            .collect();
        let loading = manager.is_loading();
        self.list.update(cx, |list, cx| {
            let rows_state = list.delegate_mut();
            rows_state.set_rows(rows, environment_names);
            rows_state.loading = loading;
            let selected = rows_state.selected.map(IndexPath::new);
            list.set_selected_index(selected, window, cx);
            cx.notify();
        });
        cx.notify();
    }

    /// The selected connection.
    pub fn selected(&self, cx: &App) -> Option<ProfileId> {
        self.list.read(cx).delegate().selected_id()
    }

    /// Selects the connection `id`, if the search shows it.
    pub fn select(&mut self, id: &ProfileId, window: &mut Window, cx: &mut Context<Self>) {
        self.list.update(cx, |list, cx| {
            if let Some(position) = list.delegate().position(id) {
                list.set_selected_index(Some(IndexPath::new(position)), window, cx);
                list.scroll_to_selected_item(window, cx);
            }
        });
    }

    /// The names of the connections the search shows, in order.
    pub fn shown_names(&self, cx: &App) -> Vec<String> {
        let rows = self.list.read(cx).delegate();
        rows.shown
            .iter()
            .map(|index| rows.rows[*index].profile.name.clone())
            .collect()
    }

    /// Types `query` into the search field.
    pub fn search(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.list
            .update(cx, |list, cx| list.set_query(query, window, cx));
    }

    fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected(cx) else {
            return;
        };
        let origin = Some(window.window_handle());
        manager(cx)
            .update(cx, |manager, cx| manager.open(id, None, origin, cx))
            .detach();
    }

    fn edit_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.selected(cx) {
            super::open_editor(Some(id), window, cx);
        }
    }

    fn duplicate_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected(cx) else {
            return;
        };
        let manager = manager(cx);
        let Some(name) = manager
            .read(cx)
            .profile(&id)
            .map(|profile| t!(cx, "connection-copy-name", name = profile.name.as_str()))
        else {
            return;
        };
        let duplicating = manager.update(cx, |manager, cx| {
            manager.duplicate(id, name.to_string(), cx)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = duplicating.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(copy) => this.select(&copy, window, cx),
                Err(failure) => {
                    let message = failure.message(cx);
                    super::editor::notify_error(message, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected(cx) else {
            return;
        };
        let manager = manager(cx);
        let Some(profile) = manager.read(cx).profile(&id).cloned() else {
            return;
        };
        if self.confirming_delete {
            return;
        }
        self.confirming_delete = true;
        let title = t!(cx, "connection-delete-title", name = profile.name.as_str());
        let description = if manager.read(cx).connection(&id).is_some() {
            t!(cx, "connection-delete-open-description")
        } else {
            t!(cx, "connection-delete-description")
        };
        let ok = t!(cx, "connection-delete-confirm");
        let cancel = t!(cx, "connection-cancel");
        let this = cx.entity().downgrade();
        let on_close = this.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let id = id.clone();
            let this = this.clone();
            let on_close = on_close.clone();
            alert
                .ok_variant(ButtonVariant::Danger)
                .title(title.clone())
                .description(description.clone())
                .ok_text(ok.clone())
                .cancel_text(cancel.clone())
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let id = id.clone();
                    let deleting = super::manager::manager(cx)
                        .update(cx, |manager, cx| manager.delete(id, cx));
                    if let Some(this) = this.upgrade() {
                        this.update(cx, |_, cx| {
                            cx.spawn_in(window, async move |_, cx| {
                                if let Err(failure) = deleting.await {
                                    cx.update(|window, cx| {
                                        let message = failure.message(cx);
                                        super::editor::notify_error(message, window, cx);
                                    })
                                    .ok();
                                }
                            })
                            .detach();
                        });
                    }
                    true
                })
                .on_close(move |_, _, cx| {
                    on_close
                        .update(cx, |this, _| this.confirming_delete = false)
                        .ok();
                })
        });
    }
}

impl Focusable for ConnectionList {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.list.focus_handle(cx)
    }
}

impl Render for ConnectionList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let failure = manager(cx)
            .read(cx)
            .load_failure()
            .map(|failure| failure.message(cx));
        let open = t!(cx, "command-open-connection");
        let edit = t!(cx, "command-edit-connection");
        let duplicate = t!(cx, "command-duplicate-connection");
        let delete = t!(cx, "command-delete-connection");
        let focus = self.list.focus_handle(cx);
        v_flex()
            .id("connection-list")
            .test_support()
            .key_context(LIST_CONTEXT)
            .size_full()
            .on_action(
                cx.listener(|this, _: &OpenConnection, window, cx| this.open_selected(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &EditConnection, window, cx| this.edit_selected(window, cx)),
            )
            .on_action(cx.listener(|this, _: &DuplicateConnection, window, cx| {
                this.duplicate_selected(window, cx)
            }))
            .on_action(cx.listener(|this, _: &DeleteConnection, window, cx| {
                this.delete_selected(window, cx)
            }))
            .children(failure.map(|message| {
                div()
                    .id("connection-list-failure")
                    .test_support()
                    .role(Role::Alert)
                    .aria_label(message.clone())
                    .m(scale::SPACE_SM)
                    .p(scale::SPACE_SM)
                    .rounded(scale::RADIUS_MD)
                    .bg(tokens.status_danger_soft)
                    .text_color(tokens.text_primary)
                    .child(message)
            }))
            .child(
                div()
                    .id(ROWS)
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .child(
                        List::new(&self.list).search_placeholder(t!(cx, "connection-list-search")),
                    )
                    .context_menu(move |menu: PopupMenu, _, _| {
                        menu.action_context(focus.clone())
                            .menu(open.clone(), Box::new(OpenConnection))
                            .menu(edit.clone(), Box::new(EditConnection))
                            .menu(duplicate.clone(), Box::new(DuplicateConnection))
                            .separator()
                            .menu(delete.clone(), Box::new(DeleteConnection))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sextant_core::connection::Environment;

    #[test]
    fn search_matches_every_word_in_any_field() {
        let mut profile = ConnectionProfile::new("Shop", "db.example.test");
        profile.database = "orders".into();
        profile.user = "app".into();
        profile.environment = Some(Environment::Production);

        for query in [
            "",
            "shop",
            "SHOP",
            "example",
            "orders",
            "app",
            "prod",
            "Produktion",
        ] {
            assert!(matches(&profile, "Produktion", query), "{query}");
        }
        assert!(matches(&profile, "", "shop orders"));
        assert!(!matches(&profile, "", "shop staging"));
        assert!(!matches(&profile, "", "billing"));
    }

    #[test]
    fn filtering_keeps_the_selection_when_it_is_still_shown() {
        let row = |id: &str, name: &str| Row {
            id: ProfileId::new(id),
            profile: ConnectionProfile::new(name, "localhost"),
            state: RowState::Closed,
        };
        let mut rows = ConnectionRows::new();
        rows.rows = vec![row("1", "Alpha"), row("2", "Beta"), row("3", "Alpine")];
        rows.filter();
        assert_eq!(rows.shown, [0, 1, 2]);
        assert_eq!(rows.selected_id(), Some(ProfileId::new("1")));

        rows.selected = Some(2);
        rows.query = "alp".into();
        rows.filter();
        assert_eq!(rows.shown, [0, 2]);
        assert_eq!(rows.selected_id(), Some(ProfileId::new("3")));

        rows.query = "beta".into();
        rows.filter();
        assert_eq!(rows.selected_id(), Some(ProfileId::new("2")));

        rows.query = "gamma".into();
        rows.filter();
        assert_eq!(rows.selected_id(), None);
        assert!(rows.shown_row(0).is_none());
    }

    #[test]
    fn new_rows_keep_the_selected_connection_and_select_one_just_added() {
        let row = |id: &str, name: &str| Row {
            id: ProfileId::new(id),
            profile: ConnectionProfile::new(name, "localhost"),
            state: RowState::Closed,
        };
        let mut rows = ConnectionRows::new();
        rows.set_rows(vec![row("1", "Alpha"), row("2", "Beta")], Vec::new());
        rows.selected = Some(1);

        // A row before the selected one goes away: the selection stays on Beta.
        rows.set_rows(vec![row("2", "Beta")], Vec::new());
        assert_eq!(rows.selected_id(), Some(ProfileId::new("2")));

        // One connection was added: it is selected.
        rows.set_rows(vec![row("2", "Beta"), row("3", "Gamma")], Vec::new());
        assert_eq!(rows.selected_id(), Some(ProfileId::new("3")));

        // The selected one was deleted: the first row is selected.
        rows.set_rows(vec![row("2", "Beta")], Vec::new());
        assert_eq!(rows.selected_id(), Some(ProfileId::new("2")));
    }
}
