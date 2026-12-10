//! The connection picker: chooses which saved connection an editor runs its statements on.
//!
//! It lists the saved connections in a dialog, with their environment, filtered as the user
//! types. Choosing one gives it to the editor and returns focus there.

use std::cell::Cell;

use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::{Icon, IconName, Sizable as _, WindowExt as _, h_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, Focusable as _, IntoElement, Render, Role, SharedString,
    TestSupportExt as _, WeakEntity, Window, div, prelude::*,
};
use sextant_core::connection::{ConnectionProfile, ProfileId};

use super::SqlEditor;
use crate::connections::{connection_tags, manager, marker_color};
use crate::list_gutter;
use crate::t;
use crate::theme::{ActiveTokens as _, scale};

/// The connection picker of one editor, while it is open.
pub struct ConnectionPicker {
    state: Entity<CommandState>,
    editor: WeakEntity<SqlEditor>,
    /// The saved connections, in the order the connection list shows them, then those opened
    /// on other databases of their server.
    choices: Vec<(ProfileId, ConnectionProfile)>,
}

impl ConnectionPicker {
    fn new(editor: WeakEntity<SqlEditor>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let manager = manager(cx).read(cx);
        let choices = manager
            .profiles()
            .iter()
            .chain(manager.on_databases())
            .map(|saved| (saved.id.clone(), saved.profile.clone()))
            .collect();
        Self {
            state: cx.new(|cx| CommandState::new(window, cx)),
            editor,
            choices,
        }
    }

    /// The names of the connections offered, in order.
    pub fn names(&self) -> Vec<String> {
        self.choices
            .iter()
            .map(|(_, profile)| profile.name.clone())
            .collect()
    }

    /// Gives the connection at `index` to the editor, closes the picker and returns focus to
    /// the editor.
    pub fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, _)) = self.choices.get(index) else {
            return;
        };
        let id = id.clone();
        window.close_dialog(cx);
        self.editor
            .update(cx, |editor, cx| {
                editor.set_connection(Some(id), cx);
                editor.focus_handle(cx).focus(window, cx);
            })
            .ok();
    }
}

impl Render for ConnectionPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self
            .editor
            .upgrade()
            .and_then(|editor| editor.read(cx).connection().cloned());
        let items = self.choices.iter().map(|(id, profile)| {
            let target = sextant_store::import::default_name(profile);
            let label = SharedString::from(profile.name.clone());
            let row_profile = profile.clone();
            let row_label = label.clone();
            // The row draws the mark of the current connection itself: the list's own mark
            // sits under the scrollbar.
            let current = current.as_ref() == Some(id);
            CommandItem::new()
                .label(label)
                .keywords([target.clone()])
                .child(move |_, cx| picker_row(&row_profile, &row_label, &target, current, cx))
        });
        let on_confirm = cx.entity().downgrade();
        div().id("connection-picker").test_support().child(
            Command::new(&self.state)
                .large()
                .bordered(false)
                .max_h(scale::SIZE_PALETTE_LIST)
                .placeholder(t!(cx, "connection-picker-placeholder"))
                .aria_label(t!(cx, "connection-picker-label"))
                .items(items)
                .empty(|_, _, cx| {
                    let message = t!(cx, "connection-picker-empty");
                    div()
                        .id("connection-picker-empty")
                        .role(Role::Status)
                        .aria_label(message.clone())
                        .test_support()
                        .p(scale::SPACE_MD)
                        .text_color(cx.tokens().text_muted)
                        .child(message)
                })
                .on_confirm(move |index, window, cx| {
                    on_confirm
                        .update(cx, |picker, cx| picker.choose(index.row, window, cx))
                        .ok();
                }),
        )
    }
}

/// The id of the mark on the editor's current connection.
pub(super) const CURRENT_MARK: &str = "connection-picker-current";

/// A row of the picker: the connection's color, its name and tags, where it connects, and a
/// check mark when it is the editor's `current` connection.
fn picker_row(
    profile: &ConnectionProfile,
    name: &SharedString,
    target: &str,
    current: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let tokens = *cx.tokens();
    list_gutter::row_content(
        h_flex()
            .flex_1()
            .min_w_0()
            .gap(scale::SPACE_SM)
            .child(
                div()
                    .flex_none()
                    .size(scale::SIZE_DOT)
                    .rounded_full()
                    .bg(marker_color(profile, &tokens)),
            )
            .child(div().flex_none().child(name.clone()))
            .children(connection_tags("connection-picker", profile, &tokens, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(tokens.text_muted)
                    .child(target.to_owned()),
            )
            .when(current, |row| {
                row.child(
                    div()
                        .id(CURRENT_MARK)
                        .test_support()
                        .flex_none()
                        .child(Icon::new(IconName::Check).xsmall()),
                )
            }),
    )
}

/// Opens the connection picker for `editor` over `window`, and returns it.
pub fn open(
    editor: &Entity<SqlEditor>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ConnectionPicker> {
    let weak = editor.downgrade();
    let picker = cx.new(|cx| ConnectionPicker::new(weak, window, cx));
    let focus_query = Cell::new(true);
    let shown = picker.clone();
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
    picker
}
