//! The dialog that names and tags a query: to save it, or to rename and retag a saved one.
//!
//! The name starts as the query's first words, selected so typing replaces it. Tags are typed
//! separated by commas or spaces ([`sextant_store::queries::parse_tags`]). Enter saves.

use std::cell::Cell;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, Role, SharedString,
    Subscription, TestSupportExt as _, Window, div, prelude::*,
};
use sextant_core::connection::ProfileId;
use sextant_store::queries::{NewSavedQuery, SavedQueryId, format_tags, parse_tags};

use super::{library, preview};
use crate::t;
use crate::theme::{ActiveTokens as _, scale};

/// How many characters of the query the suggested name takes.
const NAME_CHARS: usize = 60;

/// What the dialog is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// Saving a new query.
    Save {
        /// The query's text.
        sql: String,
        /// The connection it was written for.
        connection: Option<ProfileId>,
    },
    /// Renaming and retagging the saved query `id`.
    Edit(SavedQueryId),
}

/// The dialog's state.
pub struct SaveQueryDialog {
    purpose: Purpose,
    name: Entity<InputState>,
    tags: Entity<InputState>,
    /// Whether "Save" was pressed with an empty name.
    name_missing: bool,
    focus_handle: FocusHandle,
    _name_changes: Subscription,
}

impl SaveQueryDialog {
    fn new(purpose: Purpose, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (name, tags) = match &purpose {
            Purpose::Save { sql, .. } => (preview(sql, NAME_CHARS), String::new()),
            Purpose::Edit(id) => library(cx)
                .read(cx)
                .saved_query(*id)
                .map(|query| (query.name.clone(), format_tags(&query.tags)))
                .unwrap_or_default(),
        };
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!(cx, "save-query-name-placeholder"))
                .default_value(name)
        });
        let tags = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!(cx, "save-query-tags-placeholder"))
                .default_value(tags)
        });
        let name_changes = cx.subscribe(&name, |this: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && this.name_missing {
                this.name_missing = false;
                cx.notify();
            }
        });
        Self {
            purpose,
            name,
            tags,
            name_missing: false,
            focus_handle: cx.focus_handle(),
            _name_changes: name_changes,
        }
    }

    /// What the dialog is for.
    pub fn purpose(&self) -> &Purpose {
        &self.purpose
    }

    /// The name field.
    pub fn name_input(&self) -> &Entity<InputState> {
        &self.name
    }

    /// The tags field.
    pub fn tags_input(&self) -> &Entity<InputState> {
        &self.tags
    }

    /// Whether "Save" was pressed with an empty name.
    pub fn is_name_missing(&self) -> bool {
        self.name_missing
    }

    /// Saves the query with the name and tags typed, and closes the dialog. With an empty name
    /// it stays open and says so. Returns whether it saved.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let name = self.name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            self.name_missing = true;
            cx.notify();
            return false;
        }
        let tags = parse_tags(&self.tags.read(cx).value());
        let library = library(cx);
        match self.purpose.clone() {
            Purpose::Save { sql, connection } => {
                let query = NewSavedQuery {
                    name,
                    sql,
                    tags,
                    connection,
                };
                library
                    .update(cx, |library, cx| library.save_query(query, cx))
                    .detach();
            }
            Purpose::Edit(id) => {
                library
                    .update(cx, |library, cx| library.update_query(id, name, tags, cx))
                    .detach();
            }
        }
        window.close_dialog(cx);
        true
    }
}

impl Focusable for SaveQueryDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SaveQueryDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let sql = match &self.purpose {
            Purpose::Save { sql, .. } => Some(SharedString::from(preview(sql, 200))),
            Purpose::Edit(_) => None,
        };
        v_flex()
            .id("save-query-dialog")
            .test_support()
            .track_focus(&self.focus_handle)
            .gap(scale::SPACE_MD)
            .children(sql.map(|sql| {
                div()
                    .truncate()
                    .text_xs()
                    .text_color(tokens.text_muted)
                    .child(sql)
            }))
            .child(
                v_flex()
                    .gap(scale::SPACE_XS)
                    .child(
                        div()
                            .text_color(tokens.text_muted)
                            .child(t!(cx, "save-query-name")),
                    )
                    .child(
                        Input::new(&self.name)
                            .id("save-query-name")
                            .aria_label(t!(cx, "save-query-name")),
                    ),
            )
            .when(self.name_missing, |form| {
                let message = t!(cx, "save-query-name-missing");
                form.child(
                    div()
                        .id("save-query-name-missing")
                        .test_support()
                        .role(Role::Alert)
                        .aria_label(message.clone())
                        .text_color(tokens.status_danger)
                        .child(message),
                )
            })
            .child(
                v_flex()
                    .gap(scale::SPACE_XS)
                    .child(
                        div()
                            .text_color(tokens.text_muted)
                            .child(t!(cx, "save-query-tags")),
                    )
                    .child(
                        Input::new(&self.tags)
                            .id("save-query-tags")
                            .aria_label(t!(cx, "save-query-tags")),
                    ),
            )
            .child(
                h_flex()
                    .gap(scale::SPACE_SM)
                    .justify_end()
                    .child(
                        Button::new("save-query-cancel")
                            .label(t!(cx, "save-query-cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("save-query-save")
                            .primary()
                            .label(t!(cx, "save-query-save"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save(window, cx);
                            })),
                    ),
            )
    }
}

/// Opens the dialog for `purpose` over `window`, with the name field focused and selected.
pub fn open(purpose: Purpose, window: &mut Window, cx: &mut App) -> Entity<SaveQueryDialog> {
    let title = match &purpose {
        Purpose::Save { .. } => t!(cx, "save-query-title"),
        Purpose::Edit(_) => t!(cx, "edit-query-title"),
    };
    let dialog = cx.new(|cx| SaveQueryDialog::new(purpose, window, cx));
    let focus_first = Cell::new(true);
    let shown = dialog.clone();
    window.open_dialog(cx, move |modal, window, cx| {
        if focus_first.replace(false) {
            let name = shown.read(cx).name.clone();
            name.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
        let saving = shown.clone();
        modal
            .w(scale::SIZE_DIALOG_PROMPT)
            .title(title.clone())
            .child(shown.clone())
            // Enter saves; with an empty name the dialog stays open.
            .on_ok(move |_, window, cx| {
                saving.update(cx, |dialog, cx| dialog.save(window, cx));
                false
            })
    });
    dialog
}
