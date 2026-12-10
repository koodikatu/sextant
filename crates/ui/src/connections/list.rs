//! The saved connections in the sidebar: a search field over a list of folders and connections,
//! with each connection's environment color, tags and whether it is open.
//!
//! Focus sits in the search field. Typing filters, the arrows move the selection, Left and Right
//! collapse and expand folders, Enter opens the selected connection or folder, and the list's
//! commands (edit, duplicate, delete, move to a folder, and the folder commands) act on the
//! selection. What is shown and selected lives in [`ConnectionTree`]; this view draws it.
//!
//! A connection can also be dragged with the mouse onto a folder, or out to the top level. What
//! would receive it is highlighted while dragging; `Esc` cancels. The drop makes the same move
//! as the folder picker.

use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::list::{List, ListDelegate, ListEvent, ListItem, ListState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu};
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::component::{
    Icon, IconName, IndexPath, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::{
    App, AppContext as _, Bounds, Context, DragMoveEvent, ElementId, Entity, FocusHandle,
    Focusable, KeystrokeEvent, Pixels, Point, Role, SharedString, Subscription, Task,
    TestSupportExt as _, WeakEntity, Window, div, prelude::*,
};
use sextant_core::connection::ProfileId;
use sextant_core::folder::FolderPath;

use super::folder_dialog::{self, FolderPurpose};
use super::folders::{self, CollapsedFolders};
use super::manager::{ConnectionManager, SessionState, manager};
use super::tree::{Arrow, ConnectionTree, DragPlace, DropTarget, Entry, Row, RowState, Selection};
use super::{
    CollapseFolder, DeleteConnection, DeleteFolder, DuplicateConnection, EditConnection,
    ExpandFolder, LIST_CONTEXT, MoveToFolder, NewFolder, OpenConnection, RenameFolder,
    connection_tags, environment_name, marker, marker_color,
};
use crate::list_gutter;
use crate::t;
use crate::theme::{ActiveTokens as _, scale};

/// The id of the area the list's rows scroll in.
pub(crate) const ROWS: &str = "connection-list-rows";

/// The id of the outline drawn around the list while the top level would receive a dragged
/// connection.
pub(crate) const DROP_TOP_LEVEL: &str = "connection-list-drop-top-level";

/// How far the drag preview sits from the pointer: a little to its right, and a whole row below
/// it, so that it never covers the row or folder under the pointer, which would receive the drop.
pub(crate) const PREVIEW_GAP: Point<Pixels> = Point {
    x: scale::SPACE_SM,
    y: scale::SIZE_ROW,
};

/// A connection being dragged in the list: what the drag carries.
#[derive(Clone)]
pub struct DraggedConnection {
    id: ProfileId,
    name: SharedString,
}

/// The preview that follows the pointer while a connection is dragged: its name, at
/// [`PREVIEW_GAP`] from the pointer.
pub struct DragPreview {
    name: SharedString,
    /// Where the pointer was inside the dragged row when the drag started. gpui draws the
    /// preview that much up and to the left of the pointer, as if it were the row itself.
    grab: Point<Pixels>,
}

impl DragPreview {
    /// Where the preview's box goes, relative to where gpui places the preview: undoes the
    /// shift by the grab position, then steps away from the pointer by [`PREVIEW_GAP`].
    fn offset(&self) -> Point<Pixels> {
        self.grab + PREVIEW_GAP
    }
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let offset = self.offset();
        div().child(
            div()
                .id("connection-drag-preview")
                .test_support()
                .relative()
                .left(offset.x)
                .top(offset.y)
                .px(scale::SPACE_SM)
                .py(scale::SPACE_XS)
                .rounded(scale::RADIUS_MD)
                .border(scale::SIZE_BORDER)
                .border_color(tokens.border_strong)
                .bg(tokens.surface_popover)
                .text_color(tokens.text_primary)
                .text_sm()
                .child(self.name.clone()),
        )
    }
}

/// Starts the drag of `dragged` in `list`, grabbed at `grab` inside its row: returns the
/// preview, and ends the drag in the model once gpui lets go of the preview, whether it was
/// dropped, let go elsewhere or cancelled.
fn start_drag(
    dragged: &DraggedConnection,
    grab: Point<Pixels>,
    list: &WeakEntity<ListState<ConnectionRows>>,
    cx: &mut App,
) -> Entity<DragPreview> {
    let preview = cx.new(|_| DragPreview {
        name: dragged.name.clone(),
        grab,
    });
    list.update(cx, |list, cx| {
        list.delegate_mut().tree.start_drag(dragged.id.clone());
        cx.notify();
    })
    .ok();
    let list = list.clone();
    cx.observe_release(&preview, move |_, cx| {
        list.update(cx, |list, cx| {
            if list.delegate_mut().tree.cancel_drag() {
                cx.notify();
            }
        })
        .ok();
    })
    .detach();
    preview
}

/// The list's rows: the tree model, and whether the profile file is still loading.
pub struct ConnectionRows {
    tree: ConnectionTree,
    loading: bool,
    /// Where the rows are on screen, as of the last pointer move of a drag.
    drag_area: Option<Bounds<Pixels>>,
}

impl ConnectionRows {
    fn new() -> Self {
        Self {
            tree: ConnectionTree::new(),
            loading: false,
            drag_area: None,
        }
    }

    /// Takes over a pointer move during a drag, seen from the entry at `index`, which spans
    /// `bounds`: over it, or below it when it is the last entry.
    fn drag_moved(
        &mut self,
        index: usize,
        bounds: Bounds<Pixels>,
        position: Point<Pixels>,
    ) -> bool {
        let last = index + 1 == self.tree.entries().len();
        let place = if bounds.contains(&position) {
            DragPlace::Entry(index)
        } else if last
            && position.y >= bounds.bottom()
            && position.x >= bounds.left()
            && position.x < bounds.right()
            && self.drag_area.is_some_and(|area| area.contains(&position))
        {
            DragPlace::Below
        } else {
            return false;
        };
        self.tree.drag_over(place)
    }

    fn render_folder(
        folder: &FolderPath,
        count: usize,
        expanded: bool,
        selected: bool,
        highlighted: bool,
        cx: &App,
    ) -> ListItem {
        let tokens = *cx.tokens();
        let scope = folder_scope(folder);
        let state = if expanded {
            t!(cx, "connection-folder-expanded")
        } else {
            t!(cx, "connection-folder-collapsed")
        };
        let connections = t!(cx, "connection-folder-count", count = count);
        let label = t!(
            cx,
            "connection-folder-label",
            name = folder.name(),
            connections = connections.as_ref(),
            state = state.as_ref()
        );
        let (chevron, icon) = if expanded {
            (IconName::ChevronDown, IconName::FolderOpen)
        } else {
            (IconName::ChevronRight, IconName::Folder)
        };
        ListItem::new(ElementId::Name(scope.clone().into()))
            .accessibility_label(label)
            .selected(selected)
            .when(highlighted, |item| item.bg(tokens.accent_soft))
            .child(list_gutter::row_content(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(scale::SPACE_SM)
                    .child(
                        Icon::new(chevron)
                            .small()
                            .flex_none()
                            .text_color(tokens.text_muted),
                    )
                    .child(
                        Icon::new(icon)
                            .small()
                            .flex_none()
                            .text_color(tokens.text_muted),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(folder.name().to_owned()))
                            .child(
                                div()
                                    .id(SharedString::from(format!("{scope}-count")))
                                    .test_support()
                                    .truncate()
                                    .text_xs()
                                    .text_color(tokens.text_muted)
                                    .child(connections),
                            ),
                    ),
            ))
    }

    fn render_connection(
        row: &Row,
        nested: bool,
        selected: bool,
        highlighted: bool,
        cx: &App,
    ) -> ListItem {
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
        ListItem::new(ElementId::Name(scope.clone().into()))
            .accessibility_label(label)
            .selected(selected)
            .when(highlighted, |item| item.bg(tokens.accent_soft))
            .child(list_gutter::row_content(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(scale::SPACE_SM)
                    // Inside a folder, the connection lines up under the folder's name.
                    .when(nested, |row| row.pl(scale::SPACE_XL))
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
            ))
    }
}

/// The element id prefix of a folder's line in the list.
pub fn folder_scope(folder: &FolderPath) -> String {
    format!("connection-folder-{}", folder.names().join("/"))
}

impl ListDelegate for ConnectionRows {
    type Item = ListItem;

    fn perform_search(
        &mut self,
        query: &str,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        self.tree.set_query(query);
        cx.notify();
        Task::ready(())
    }

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.tree.entries().len()
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<Self::Item> {
        let index = ix.row;
        let selected = self.tree.selected_index() == Some(index);
        let highlighted = self.tree.is_drop_target(index);
        let item = match self.tree.entries().get(index)? {
            Entry::Folder {
                folder,
                count,
                expanded,
            } => Self::render_folder(folder, *count, *expanded, selected, highlighted, cx),
            Entry::Connection { row, nested } => {
                let row = self.tree.rows().get(*row)?;
                let item = Self::render_connection(row, *nested, selected, highlighted, cx);
                if self.tree.can_drag() {
                    let dragged = DraggedConnection {
                        id: row.id.clone(),
                        name: row.profile.name.clone().into(),
                    };
                    let list = cx.entity().downgrade();
                    item.on_drag(dragged, move |dragged, grab, _, cx| {
                        start_drag(dragged, grab, &list, cx)
                    })
                } else {
                    item
                }
            }
        };
        Some(item.on_drag_move(cx.listener(
            move |list, event: &DragMoveEvent<DraggedConnection>, _, cx| {
                if list
                    .delegate_mut()
                    .drag_moved(index, event.bounds, event.event.position)
                {
                    cx.notify();
                }
            },
        )))
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        let message = if self.tree.is_empty() {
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
        self.tree.select_index(ix.map(|ix| ix.row));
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
            self.tree.select_index(Some(ix.row));
            cx.notify();
        }
    }
}

/// The searchable list of saved connections and their folders in the sidebar.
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
            cx.observe_in(&manager, window, |this, _, window, cx| {
                this.refresh(window, cx);
            }),
            cx.observe_global_in::<CollapsedFolders>(window, |this, window, cx| {
                this.refresh(window, cx);
            }),
            cx.subscribe_in(&list, window, |this, _, event: &ListEvent, window, cx| {
                if let ListEvent::Confirm(_) = event {
                    this.open_selected(window, cx);
                }
            }),
            // The outline around the list follows the drop target, which the rows update.
            cx.observe(&list, |_, _, cx| cx.notify()),
            cx.intercept_keystrokes({
                let list = list.downgrade();
                move |event, window, cx| cancel_drag_on_escape(&list, event, window, cx)
            }),
        ];
        let mut this = Self {
            list,
            confirming_delete: false,
            _subscriptions: subscriptions,
        };
        this.refresh(window, cx);
        this
    }

    /// Takes over the manager's profiles, folders and connection states and the collapsed
    /// folders, keeping the selection.
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let manager = manager(cx);
        let manager = manager.read(cx);
        let rows: Vec<Row> = manager
            .profiles()
            .iter()
            .map(|saved| Row {
                id: saved.id.clone(),
                profile: saved.profile.clone(),
                state: row_state(manager, &saved.id),
                environment_name: saved
                    .profile
                    .environment
                    .map(|env| environment_name(env, cx).to_string())
                    .unwrap_or_default(),
            })
            .collect();
        let folders = manager.folders().to_vec();
        let loading = manager.is_loading();
        let collapsed = folders::collapsed(cx);
        self.list.update(cx, |list, cx| {
            let rows_state = list.delegate_mut();
            rows_state.tree.set_rows(rows, folders, collapsed);
            rows_state.loading = loading;
            let selected = rows_state.tree.selected_index().map(IndexPath::new);
            list.set_selected_index(selected, window, cx);
            cx.notify();
        });
        cx.notify();
    }

    fn tree<'a>(&self, cx: &'a App) -> &'a ConnectionTree {
        &self.list.read(cx).delegate().tree
    }

    /// The selected connection, when a connection is selected.
    pub fn selected(&self, cx: &App) -> Option<ProfileId> {
        self.tree(cx).selected_connection()
    }

    /// What is selected: a folder or a connection.
    pub fn selection(&self, cx: &App) -> Option<Selection> {
        self.tree(cx).selection()
    }

    /// Selects the connection `id`, if the search shows it.
    pub fn select(&mut self, id: &ProfileId, window: &mut Window, cx: &mut Context<Self>) {
        self.select_entry(&Selection::Connection(id.clone()), window, cx);
    }

    /// Selects `selection`, if it is shown.
    pub fn select_entry(
        &mut self,
        selection: &Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.list.update(cx, |list, cx| {
            if let Some(position) = list.delegate().tree.position(selection) {
                list.set_selected_index(Some(IndexPath::new(position)), window, cx);
                list.scroll_to_selected_item(window, cx);
            }
        });
    }

    /// The folder the folder commands act on: the selected folder, or the folder of the
    /// selected connection.
    pub fn current_folder(&self, cx: &App) -> Option<FolderPath> {
        self.tree(cx).current_folder()
    }

    /// The names of the connections shown, in order.
    pub fn shown_names(&self, cx: &App) -> Vec<String> {
        self.tree(cx).shown_names()
    }

    /// The folders and connections shown, in order, in the compact form of
    /// [`ConnectionTree::outline`].
    pub fn outline(&self, cx: &App) -> Vec<String> {
        self.tree(cx).outline()
    }

    /// Types `query` into the search field.
    pub fn search(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.list
            .update(cx, |list, cx| list.set_query(query, window, cx));
    }

    /// Opens the selected connection, or collapses or expands the selected folder.
    fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((folder, collapse)) = self.tree(cx).toggle() {
            folders::set_collapsed(&folder, collapse, cx);
            // A click on a folder leaves focus in the search field, where the arrows and typing
            // keep working.
            self.list.update(cx, |list, cx| list.focus(window, cx));
            return;
        }
        let Some(id) = self.selected(cx) else {
            return;
        };
        let origin = Some(window.window_handle());
        manager(cx)
            .update(cx, |manager, cx| manager.open(id, None, origin, cx))
            .detach();
    }

    /// The arrows to the right and left: expand and collapse folders, or move between a folder
    /// and its connections. Anything else is left to the search field.
    fn arrow(&mut self, right: bool, window: &mut Window, cx: &mut Context<Self>) {
        let arrow = self.list.update(cx, |list, cx| {
            let tree = &mut list.delegate_mut().tree;
            let arrow = if right {
                tree.move_right()
            } else {
                tree.move_left()
            };
            if arrow == Arrow::Moved {
                let selected = list.delegate().tree.selected_index().map(IndexPath::new);
                list.set_selected_index(selected, window, cx);
                list.scroll_to_selected_item(window, cx);
            }
            arrow
        });
        match arrow {
            Arrow::Expand(folder) => folders::set_collapsed(&folder, false, cx),
            Arrow::Collapse(folder) => folders::set_collapsed(&folder, true, cx),
            Arrow::Moved => {}
            Arrow::Ignored => cx.propagate(),
        }
    }

    fn edit_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.selection(cx) {
            Some(Selection::Connection(id)) => {
                super::open_editor(Some(id), window, cx);
            }
            Some(Selection::Folder(folder)) => {
                folder_dialog::open(FolderPurpose::Rename(folder), window, cx);
            }
            None => {}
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
        match self.selection(cx) {
            Some(Selection::Folder(folder)) => self.delete_folder(folder, window, cx),
            Some(Selection::Connection(id)) => self.delete_connection(id, window, cx),
            None => {}
        }
    }

    fn delete_connection(&mut self, id: ProfileId, window: &mut Window, cx: &mut Context<Self>) {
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

    /// Asks for the name of a new folder.
    fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        folder_dialog::open(FolderPurpose::New { then_move: None }, window, cx);
    }

    /// Asks for a new name for the selected folder, or the selected connection's folder.
    fn rename_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(folder) = self.tree(cx).current_folder() {
            folder_dialog::open(FolderPurpose::Rename(folder), window, cx);
        }
    }

    /// Deletes the selected folder, or the selected connection's folder.
    fn delete_current_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(folder) = self.tree(cx).current_folder() {
            self.delete_folder(folder, window, cx);
        }
    }

    /// Deletes `folder` at once: nothing is lost, its connections move to the top level. Says
    /// so in a notification.
    fn delete_folder(&mut self, folder: FolderPath, window: &mut Window, cx: &mut Context<Self>) {
        let deleting =
            manager(cx).update(cx, |manager, cx| manager.delete_folder(folder.clone(), cx));
        cx.spawn_in(window, async move |_, cx| {
            let result = deleting.await;
            cx.update(|window, cx| match result {
                Ok(moved) => {
                    let message = t!(
                        cx,
                        "connection-folder-deleted",
                        name = folder.name(),
                        count = moved
                    );
                    let note = Notification::new()
                        .with_type(NotificationType::Info)
                        .content(move |_, _, _| {
                            div()
                                .id("connection-folder-deleted")
                                .test_support()
                                .role(Role::Status)
                                .aria_label(message.clone())
                                .text_sm()
                                .child(message.clone())
                                .into_any_element()
                        });
                    window.push_notification(note, cx);
                }
                Err(failure) => {
                    let message = failure.message(cx);
                    super::editor::notify_error(message, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Where a connection dragged now would be dropped, if anywhere.
    pub fn drop_target(&self, cx: &App) -> Option<DropTarget> {
        self.tree(cx).drop_target().cloned()
    }

    /// Takes over a pointer move during a drag over the area of the rows, `area`. Until a row
    /// says otherwise, nothing receives the connection.
    fn drag_moved(&mut self, area: Bounds<Pixels>, cx: &mut Context<Self>) {
        self.list.update(cx, |list, cx| {
            let rows = list.delegate_mut();
            rows.drag_area = Some(area);
            if rows.tree.drag_over(DragPlace::Outside) {
                cx.notify();
            }
        });
    }

    /// Moves the dropped connection where the drop target says, the same way as the folder
    /// picker, then selects it. A collapsed folder that receives it expands, so it stays in
    /// sight.
    fn drop_dragged(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dropped = self.list.update(cx, |list, cx| {
            cx.notify();
            list.delegate_mut().tree.drop_dragged()
        });
        let Some((id, folder)) = dropped else {
            return;
        };
        if let Some(folder) = &folder {
            folders::set_collapsed(folder, false, cx);
        }
        let moving = manager(cx).update(cx, |manager, cx| {
            manager.move_to_folder(id.clone(), folder, cx)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = moving.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(()) => this.select(&id, window, cx),
                Err(failure) => {
                    let message = failure.message(cx);
                    super::editor::notify_error(message, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens the folder picker for the selected connection.
    fn move_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.selected(cx) {
            let focus = self.focus_handle(cx);
            super::folder_picker::open(id, Some(focus), window, cx);
        }
    }
}

/// `Esc` while a connection is dragged in `list` cancels the drag, and does nothing else.
fn cancel_drag_on_escape(
    list: &WeakEntity<ListState<ConnectionRows>>,
    event: &KeystrokeEvent,
    window: &mut Window,
    cx: &mut App,
) {
    if event.keystroke.key != "escape" || event.keystroke.modifiers.modified() {
        return;
    }
    let canceled = list
        .update(cx, |list, cx| {
            let canceled = list.delegate_mut().tree.cancel_drag();
            if canceled {
                cx.notify();
            }
            canceled
        })
        .unwrap_or(false);
    if canceled {
        cx.stop_active_drag(window);
        cx.stop_propagation();
    }
}

/// Whether the connection `id` is shown as open in the list.
fn row_state(manager: &ConnectionManager, id: &ProfileId) -> RowState {
    match manager.state(id) {
        None => RowState::Closed,
        Some(SessionState::Connecting) => RowState::Connecting,
        Some(SessionState::Open(_)) => RowState::Open,
        Some(SessionState::Failed(failure)) if failure.is_canceled() => RowState::Closed,
        Some(SessionState::Failed(_) | SessionState::Lost(_)) => RowState::Failed,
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
        let labels = [
            t!(cx, "command-open-connection"),
            t!(cx, "command-edit-connection"),
            t!(cx, "command-duplicate-connection"),
            t!(cx, "command-move-to-folder"),
            t!(cx, "command-delete-connection"),
            t!(cx, "command-new-folder"),
            t!(cx, "command-rename-folder"),
            t!(cx, "command-delete-folder"),
        ];
        let focus = self.list.focus_handle(cx);
        let top_level = self.tree(cx).drop_target() == Some(&DropTarget::TopLevel);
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
            .on_action(cx.listener(|this, _: &NewFolder, window, cx| this.new_folder(window, cx)))
            .on_action(
                cx.listener(|this, _: &RenameFolder, window, cx| this.rename_folder(window, cx)),
            )
            .on_action(cx.listener(|this, _: &DeleteFolder, window, cx| {
                this.delete_current_folder(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &MoveToFolder, window, cx| this.move_selected(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ExpandFolder, window, cx| this.arrow(true, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &CollapseFolder, window, cx| this.arrow(false, window, cx)),
            )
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
                    .relative()
                    .flex_1()
                    .min_h_0()
                    // Registered before the rows' own, so a row under the pointer has the last
                    // word on the drop target.
                    .on_drag_move(cx.listener(
                        |this, event: &DragMoveEvent<DraggedConnection>, _, cx| {
                            this.drag_moved(event.bounds, cx)
                        },
                    ))
                    .on_drop(cx.listener(|this, _: &DraggedConnection, window, cx| {
                        this.drop_dragged(window, cx)
                    }))
                    .child(
                        List::new(&self.list).search_placeholder(t!(cx, "connection-list-search")),
                    )
                    .when(top_level, |rows| {
                        rows.child(
                            div()
                                .id(DROP_TOP_LEVEL)
                                .test_support()
                                .absolute()
                                .inset_0()
                                .rounded(scale::RADIUS_MD)
                                .border(scale::SIZE_FOCUS_RING)
                                .border_color(tokens.accent),
                        )
                    })
                    .context_menu(move |menu: PopupMenu, _, _| {
                        let [
                            open,
                            edit,
                            duplicate,
                            move_to,
                            delete,
                            new,
                            rename,
                            delete_folder,
                        ] = labels.clone();
                        menu.action_context(focus.clone())
                            .menu(open, Box::new(OpenConnection))
                            .menu(edit, Box::new(EditConnection))
                            .menu(duplicate, Box::new(DuplicateConnection))
                            .menu(move_to, Box::new(MoveToFolder))
                            .separator()
                            .menu(delete, Box::new(DeleteConnection))
                            .separator()
                            .menu(new, Box::new(NewFolder))
                            .menu(rename, Box::new(RenameFolder))
                            .menu(delete_folder, Box::new(DeleteFolder))
                    }),
            )
    }
}
