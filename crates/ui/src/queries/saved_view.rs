//! The saved queries, in a tab: search them by name, tags or text, and open, insert, rename,
//! tag or delete the selected one.
//!
//! Saved queries are few, so they are searched in memory as the user types: by name and tags as
//! the command palette matches, then by the words of their text. Enter opens the selected
//! query in a new editor, on the connection it was saved for.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::{IndexPath, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, IntoElement, Render,
    Role, SharedString, Subscription, TestSupportExt as _, WeakEntity, Window, div, prelude::*,
    relative,
};
use sextant_store::queries::SavedQuery;

use super::details::{
    PREVIEW_CHARS, connection_name, fact, list_row, render_list, sql_block, time_text,
};
use super::{
    DeleteQuery, Destination, EditSavedQuery, LIST_KEY_CONTEXT, OpenQueryInNewEditor, SavedMatch,
    library, place_query, preview, rank_saved, save_dialog,
};
use crate::t;
use crate::theme::{ActiveTokens as _, scale};
use crate::workspace::{TabItem, Workspace};

/// The saved queries view's state.
pub struct SavedQueriesView {
    list: Entity<CommandState>,
    workspace: WeakEntity<Workspace>,
    focus_handle: FocusHandle,
    query: String,
    /// Every saved query, as the library has them.
    saved: Vec<SavedQuery>,
    /// The ones that match the query, best first.
    rows: Vec<SavedMatch>,
    /// The row selected in the list: the query the actions use, and the row the list
    /// highlights.
    selected: Option<usize>,
    /// Whether the rows were replaced since the list's highlight was last set to
    /// [`Self::selected`]. The list keeps its highlight on a row number, so it can point at
    /// another query until then.
    highlight_outdated: bool,
    _library: Subscription,
}

impl SavedQueriesView {
    /// Every saved query, unfiltered.
    pub fn new(
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let library = library(cx);
        let observation = cx.observe(&library, |this: &mut Self, _, cx| this.refresh(cx));
        let mut this = Self {
            list: cx.new(|cx| CommandState::new(window, cx)),
            workspace,
            focus_handle: cx.focus_handle(),
            query: String::new(),
            saved: Vec::new(),
            rows: Vec::new(),
            selected: None,
            highlight_outdated: false,
            _library: observation,
        };
        this.refresh(cx);
        this
    }

    /// The saved queries listed, best match first.
    pub fn shown(&self) -> Vec<&SavedQuery> {
        self.rows.iter().map(|row| &self.saved[row.index]).collect()
    }

    /// The names of the saved queries listed, best match first.
    pub fn names(&self) -> Vec<String> {
        self.shown()
            .into_iter()
            .map(|query| query.name.clone())
            .collect()
    }

    /// The selected saved query.
    pub fn selected_query(&self) -> Option<&SavedQuery> {
        self.selected
            .and_then(|row| self.rows.get(row))
            .map(|row| &self.saved[row.index])
    }

    /// Selects the saved query in row `row`.
    pub fn select(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        if row < self.rows.len() {
            self.list.update(cx, |list, cx| {
                list.set_selected_index(Some(IndexPath::new(row)), window, cx);
            });
            self.selected = Some(row);
            cx.notify();
        }
    }

    /// Searches the saved queries for `query`. A changed search selects its best match, the row
    /// the list highlights when its search changes.
    pub fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.query != query {
            query.clone_into(&mut self.query);
            self.selected = None;
            self.refresh(cx);
        }
    }

    /// Lists the library's saved queries that match the search again. The selection stays on
    /// its query while that is still listed, else moves to the first row.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let selected = self.selected_query().map(|query| query.id);
        self.saved = library(cx).read(cx).saved_queries().to_vec();
        self.rows = rank_saved(&self.saved, &self.query);
        self.selected = selected
            .and_then(|id| {
                self.rows
                    .iter()
                    .position(|row| self.saved[row.index].id == id)
            })
            .or((!self.rows.is_empty()).then_some(0));
        self.highlight_outdated = true;
        cx.notify();
    }

    /// Puts the selected query where `destination` says.
    pub fn place_selected(
        &mut self,
        destination: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(query) = self.selected_query().cloned() {
            if query.is_assistant_script() && destination == Destination::NewEditor {
                // An assistant's script opens in its own editor, which saves back to it.
                let workspace = self.workspace.clone();
                window.defer(cx, move |window, cx| {
                    workspace
                        .update(cx, |workspace, cx| {
                            crate::sql_editor::open_script(workspace, &query, false, window, cx);
                        })
                        .ok();
                });
                return;
            }
            place_query(
                &self.workspace,
                &query.sql,
                query.connection,
                destination,
                window,
                cx,
            );
        }
    }

    /// Opens the dialog that renames and retags the selected query.
    pub fn edit_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.selected_query().map(|query| query.id) {
            save_dialog::open(save_dialog::Purpose::Edit(id), window, cx);
        }
    }

    /// Deletes the selected query.
    pub fn delete_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.selected_query().map(|query| query.id) {
            library(cx)
                .update(cx, |library, cx| library.delete_query(id, cx))
                .detach();
        }
    }

    fn render_list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let items: Vec<CommandItem> = self
            .rows
            .iter()
            .map(|row| {
                let query = self.saved[row.index].clone();
                let highlights = row.highlights.clone();
                let label = SharedString::from(query.name.clone());
                CommandItem::new().label(label.clone()).child(move |_, cx| {
                    let tags = query
                        .tags
                        .iter()
                        .map(|tag| format!("#{tag}"))
                        .collect::<Vec<_>>()
                        .join(" ");
                    let text = preview(&query.sql, PREVIEW_CHARS);
                    let note = match &query.created_by {
                        Some(client) => t!(
                            cx,
                            "assistant-script-note",
                            client = client.clone(),
                            text = text
                        ),
                        None => t!(cx, "search-saved-note", tags = tags, text = text),
                    };
                    list_row(None, label.clone(), &highlights, note, cx)
                })
            })
            .collect();
        let on_query = cx.entity().downgrade();
        let on_select = on_query.clone();
        let on_confirm = on_query.clone();
        let list = Command::new(&self.list)
            .bordered(false)
            .filterable(false)
            .size_full()
            .max_h(relative(1.))
            .placeholder(t!(cx, "saved-search-placeholder"))
            .aria_label(t!(cx, "saved-search-label"))
            .items(items)
            .empty(|_, _, cx| {
                let message = t!(cx, "saved-empty");
                div()
                    .id("saved-empty")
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
                        this.place_selected(Destination::NewEditor, window, cx);
                    })
                    .ok();
            });
        render_list(
            list,
            &self.list,
            self.selected,
            &mut self.highlight_outdated,
            window,
            cx,
        )
    }

    fn render_details(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = *cx.tokens();
        let Some(query) = self.selected_query().cloned() else {
            return v_flex().id("saved-details").flex_1();
        };
        let connection = match &query.connection {
            Some(id) => connection_name(id, cx),
            None => t!(cx, "saved-no-connection"),
        };
        let tags = if query.tags.is_empty() {
            t!(cx, "saved-no-tags")
        } else {
            SharedString::from(query.tags.join(", "))
        };
        v_flex()
            .id("saved-details")
            .flex_1()
            .min_w_0()
            .gap(scale::SPACE_XS)
            .p(scale::SPACE_SM)
            .child(fact(
                "saved-detail-name",
                t!(cx, "save-query-name"),
                SharedString::from(query.name.clone()),
                &tokens,
            ))
            .child(fact(
                "saved-detail-tags",
                t!(cx, "save-query-tags"),
                tags,
                &tokens,
            ))
            .child(fact(
                "saved-detail-connection",
                t!(cx, "history-detail-connection"),
                connection,
                &tokens,
            ))
            .child(fact(
                "saved-detail-updated",
                t!(cx, "saved-detail-updated"),
                time_text(query.updated_at),
                &tokens,
            ))
            .child(sql_block("saved-detail-sql", &query.sql, cx))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(scale::SPACE_SM)
                    .child(
                        Button::new("saved-open")
                            .small()
                            .primary()
                            .label(t!(cx, "command-open-query-in-new-editor"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.place_selected(Destination::NewEditor, window, cx);
                            })),
                    )
                    .child(
                        Button::new("saved-insert")
                            .small()
                            .label(t!(cx, "queries-insert"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.place_selected(Destination::Editor, window, cx);
                            })),
                    )
                    .child(
                        Button::new("saved-edit")
                            .small()
                            .label(t!(cx, "command-edit-saved-query"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.edit_selected(window, cx);
                            })),
                    )
                    .child(
                        Button::new("saved-delete")
                            .small()
                            .ghost()
                            .label(t!(cx, "command-delete-query"))
                            .on_click(cx.listener(|this, _, _, cx| this.delete_selected(cx))),
                    ),
            )
    }
}

impl Focusable for SavedQueriesView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.list.read(cx).focus_handle(cx)
    }
}

impl TabItem for SavedQueriesView {
    fn tab_title(&self, cx: &App) -> SharedString {
        t!(cx, "saved-title")
    }
}

impl Render for SavedQueriesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        v_flex()
            .id("saved-queries")
            .key_context(LIST_KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .p(scale::SPACE_SM)
            .gap(scale::SPACE_SM)
            .on_action(cx.listener(|this, _: &OpenQueryInNewEditor, window, cx| {
                this.place_selected(Destination::NewEditor, window, cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteQuery, _, cx| this.delete_selected(cx)))
            .on_action(cx.listener(|this, _: &EditSavedQuery, window, cx| {
                this.edit_selected(window, cx);
            }))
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
    }
}
