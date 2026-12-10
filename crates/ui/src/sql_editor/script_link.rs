//! An editor that shows a script an AI assistant saved (ADR 0024). Its text lives in the query
//! library, not in a file: saving writes it there, and an assistant's change arrives as one
//! undoable edit.

use gpui_kit::base::input::Rope;
use gpui_kit::{
    App, Context, IntoElement, Role, SharedString, Task, TestSupportExt as _, Window, div,
    prelude::*,
};
use sextant_store::queries::{SavedQuery, SavedQueryId};
use sextant_store::script;

use super::SqlEditor;
use crate::theme::ActiveTokens as _;

/// The script an editor shows, as it was last saved or changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptLink {
    id: SavedQueryId,
    name: String,
    created_by: String,
    changed_by: Option<String>,
    revision: u64,
}

impl ScriptLink {
    /// The link to `script`, or `None` when no assistant created it.
    fn of(script: &SavedQuery) -> Option<Self> {
        Some(Self {
            id: script.id,
            name: script.name.clone(),
            created_by: script.created_by.clone()?,
            changed_by: script.changed_by.clone(),
            revision: script.revision,
        })
    }

    /// The script's id.
    pub fn id(&self) -> SavedQueryId {
        self.id
    }

    /// The script's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The assistant that created the script.
    pub fn created_by(&self) -> &str {
        &self.created_by
    }

    /// The assistant that changed it last, if the last change was an assistant's.
    pub fn changed_by(&self) -> Option<&str> {
        self.changed_by.as_deref()
    }

    /// The script's revision when the editor last saved it or took a change.
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

impl SqlEditor {
    /// An editor for `script`, which an assistant created.
    pub fn for_script(script: &SavedQuery, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = script::decode(script.sql.clone().into_bytes()).unwrap_or_default();
        let mut editor = Self::build(None, 0, text, window, cx);
        editor.script = ScriptLink::of(script);
        editor
    }

    /// The assistant's script the editor shows, if it shows one.
    pub fn script(&self) -> Option<&ScriptLink> {
        self.script.as_ref()
    }

    /// The tab title of an editor that shows `link`: the script's name and who created it.
    pub(super) fn script_title(link: &ScriptLink, cx: &App) -> SharedString {
        crate::t!(
            cx,
            "assistant-script-tab",
            name = link.name.clone(),
            client = link.created_by.clone()
        )
    }

    /// Takes `script` as the script's state in the library, after the text the user typed,
    /// `text`, was saved there.
    pub(crate) fn script_saved(&mut self, script: &SavedQuery, text: &str, cx: &mut Context<Self>) {
        self.script = ScriptLink::of(script);
        self.saved = Rope::from(text);
        self.refresh_dirty(cx);
        cx.notify();
    }

    /// Shows the change an assistant made to the script: the new text replaces the old as one
    /// step the user can undo, the cursor stays where it was as far as the text allows, and
    /// focus doesn't move. Text the user typed after it was last saved is never replaced: the
    /// editor then keeps it, marked as unsaved.
    pub(crate) fn apply_script_change(
        &mut self,
        script: &SavedQuery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.script = ScriptLink::of(script);
        let unsaved = *self.editor.read(cx).text() != self.saved;
        let current = self.editor.read(cx).text().to_string();
        if !unsaved && current != script.sql {
            let sql = script.sql.clone();
            self.editor.update(cx, |state, cx| {
                let cursor = state.cursor();
                state.replace_all(sql.clone(), window, cx);
                let mut at = cursor.min(sql.len());
                while !sql.is_char_boundary(at) {
                    at -= 1;
                }
                state.set_selected_range(at..at, cx);
            });
        }
        self.saved = Rope::from(script.sql.as_str());
        self.refresh_dirty(cx);
        cx.notify();
    }

    /// Ends the link to the script, which was deleted: the editor keeps its text, unsaved.
    pub(crate) fn unlink_script(&mut self, cx: &mut Context<Self>) {
        if self.script.take().is_some() {
            let count = cx.default_global::<super::UntitledCount>();
            count.0 += 1;
            self.untitled = count.0;
            self.saved = Rope::new();
            self.refresh_dirty(cx);
            cx.notify();
        }
    }

    /// Saves the text to the script in the library. The task resolves to whether it was saved:
    /// not when the script was deleted meanwhile.
    pub(super) fn save_script(&mut self, cx: &mut Context<Self>) -> Task<bool> {
        let Some(link) = &self.script else {
            return Task::ready(false);
        };
        let id = link.id;
        let text = self.text(cx);
        let library = crate::queries::library(cx);
        let saving = library.update(cx, |library, cx| {
            library.save_script_text(id, text.clone(), cx)
        });
        cx.spawn(async move |this, cx| {
            let Some(script) = saving.await else {
                return false;
            };
            this.update(cx, |this, cx| this.script_saved(&script, &text, cx))
                .is_ok()
        })
    }

    /// The line in the status line that says which assistant created or changed the script.
    pub(super) fn render_script_origin(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let link = self.script.as_ref()?;
        let text = match &link.changed_by {
            Some(client) => crate::t!(cx, "assistant-script-changed-by", client = client.clone()),
            None => crate::t!(
                cx,
                "assistant-script-created-by",
                client = link.created_by.clone()
            ),
        };
        Some(
            div()
                .id("sql-editor-script-origin")
                .test_support()
                .role(Role::Status)
                .aria_label(text.clone())
                .flex_none()
                .text_color(cx.tokens().text_muted)
                .child(text),
        )
    }
}
