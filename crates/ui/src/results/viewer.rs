//! The value dialog: shows one value in full, with JSON laid out for reading, and edits it
//! when the cell can be edited. `Enter`, a double-click and `Shift+F2` all open it.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Entity, Focusable as _, InteractiveElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    TestSupportExt as _, Window, div, prelude::FluentBuilder as _,
};
use sextant_core::edit::{NewValue, RowState};
use sextant_core::query::Column;
use sextant_core::results::pretty_json;
use sextant_core::value::{DisplayContext, TimeZone, Value};

use super::selection::Cell;
use super::set::{ResultSet, StagedCell};
use crate::theme::{ActiveTokens as _, scale};

/// The most characters the dialog shows. Longer values are cut, can't be edited in it, and its
/// copy button still copies all of it.
pub const VIEWER_MAX_CHARS: usize = 1_000_000;

/// What the dialog shows for a value it can't edit: the text, and whether it was cut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewerText {
    /// The text to show: the value's text form, JSON re-indented.
    pub text: String,
    /// Whether the value is longer than `text`.
    pub truncated: bool,
}

impl ViewerText {
    /// The text the dialog shows for `value`, or `None` for `NULL`.
    pub fn of(value: &Value, time_zone: &TimeZone) -> Option<ViewerText> {
        if value.is_null() {
            return None;
        }
        let rendered =
            value.display(&DisplayContext::new(time_zone.clone()).with_max_chars(VIEWER_MAX_CHARS));
        let text = match value {
            Value::Json(_) | Value::Jsonb(_) if !rendered.truncated => pretty_json(&rendered.text),
            _ => rendered.text,
        };
        Some(ViewerText {
            text,
            truncated: rendered.truncated,
        })
    }
}

/// Why the dialog can't save a new value for a cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lock {
    /// The result can't be edited, for this reason in words.
    Result(SharedString),
    /// The column can't be written: it is computed, generated or shown twice.
    Column,
    /// The row is marked deleted.
    DeletedRow,
    /// The value is longer than [`VIEWER_MAX_CHARS`]: saving the part shown would drop the rest.
    TooLong,
}

impl Lock {
    /// Why `cell` of `set` can't be edited, if it can't. `result_reason` is why the whole result
    /// can't be, as [`super::editing::Editability::reason`] says. A value too long for the
    /// dialog is not checked here.
    pub fn of(set: &ResultSet, cell: Cell, result_reason: Option<SharedString>) -> Option<Lock> {
        if let Some(reason) = result_reason {
            return Some(Lock::Result(reason));
        }
        if set.row_state(cell.row) == RowState::Deleted {
            return Some(Lock::DeletedRow);
        }
        (!set.can_edit(cell)).then_some(Lock::Column)
    }

    /// The lock in words, for the dialog or a notification.
    pub fn message(&self, cx: &App) -> SharedString {
        match self {
            Lock::Result(reason) => {
                crate::t!(cx, "results-edit-unavailable", reason = reason.to_string())
            }
            Lock::Column => crate::t!(cx, "results-edit-cell-read-only"),
            Lock::DeletedRow => crate::t!(cx, "results-edit-row-deleted"),
            Lock::TooLong => crate::t!(cx, "results-viewer-too-long"),
        }
    }
}

/// What the dialog opens with for one cell. Built headlessly; [`open`] shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValueDialog {
    /// The cell's column, for the title.
    pub column: Column,
    /// The text the dialog starts with. When the cell can be edited, it is the text `F2`
    /// edits: the staged value, else the fetched one, empty for `NULL`. Otherwise it is the
    /// value laid out for reading. `None` shows a `NULL` that can't be edited.
    pub text: Option<String>,
    /// Whether `text` is cut at [`VIEWER_MAX_CHARS`].
    pub truncated: bool,
    /// What "Copy value" copies while the text can't be edited: the whole value. `None` for
    /// `NULL`.
    pub full: Option<String>,
    /// Whether the cell holds `NULL`, fetched or staged.
    pub null: bool,
    /// Why the dialog can't save a new value; `None` when it can.
    pub lock: Option<Lock>,
}

impl ValueDialog {
    /// The dialog for `cell` of `set`, or `None` when there is no such cell. `result_reason`
    /// is why the result can't be edited, if it can't.
    pub fn new(
        set: &ResultSet,
        cell: Cell,
        time_zone: &TimeZone,
        result_reason: Option<SharedString>,
    ) -> Option<ValueDialog> {
        let column = set.columns().get(cell.column)?.clone();
        match Lock::of(set, cell, result_reason) {
            None => {
                set.row_id(cell.row)?;
                let null = match set.staged(cell) {
                    Some(StagedCell::Value(value)) => matches!(value, NewValue::Null),
                    Some(StagedCell::Default) => false,
                    None => set.value(cell).is_none_or(Value::is_null),
                };
                let text = set.edit_text(cell, time_zone);
                if text.chars().count() > VIEWER_MAX_CHARS {
                    let mut shown: String = text.chars().take(VIEWER_MAX_CHARS).collect();
                    shown.push('…');
                    return Some(ValueDialog {
                        column,
                        text: Some(shown),
                        truncated: true,
                        full: Some(text),
                        null,
                        lock: Some(Lock::TooLong),
                    });
                }
                Some(ValueDialog {
                    column,
                    full: (!null).then(|| text.clone()),
                    text: Some(text),
                    truncated: false,
                    null,
                    lock: None,
                })
            }
            Some(lock) => {
                let value = set.value(cell)?;
                let shown = ViewerText::of(value, time_zone);
                Some(ValueDialog {
                    column,
                    truncated: shown.as_ref().is_some_and(|shown| shown.truncated),
                    text: shown.map(|shown| shown.text),
                    full: (!value.is_null()).then(|| value.to_text(time_zone)),
                    null: value.is_null(),
                    lock: Some(lock),
                })
            }
        }
    }

    /// Whether the dialog can save a new value.
    pub fn editable(&self) -> bool {
        self.lock.is_none()
    }

    /// The value saving stages when the dialog holds `text`: `None` when it can't save, or the
    /// text is the one it opened with.
    pub fn new_value(&self, text: &str) -> Option<NewValue> {
        (self.editable() && self.text.as_deref() != Some(text))
            .then(|| NewValue::Text(text.to_owned()))
    }
}

/// What the dialog's Save button and `secondary-enter` run.
type SaveFn = Rc<dyn Fn(&mut Window, &mut App)>;

/// Opens the dialog. Saving calls `on_save` with the value to stage, if the text changed, and
/// closes the dialog; `escape` closes it without saving.
pub fn open(
    dialog: ValueDialog,
    on_save: impl Fn(NewValue, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let title: SharedString = crate::t!(
        cx,
        "results-viewer-title",
        column = dialog.column.name.clone(),
        type = dialog.column.type_name.clone()
    );
    let editable = dialog.editable();
    let state: Option<Entity<TextareaState>> = dialog.text.clone().map(|text| {
        cx.new(|cx| {
            TextareaState::new(window, cx)
                .soft_wrap(true)
                .default_value(text)
        })
    });
    let dialog = Rc::new(dialog);
    let save: Option<SaveFn> = state.clone().filter(|_| editable).map(|state| {
        let dialog = dialog.clone();
        Rc::new(move |window: &mut Window, cx: &mut App| {
            let text = state.read(cx).value().to_string();
            if let Some(value) = dialog.new_value(&text) {
                on_save(value, window, cx);
            }
            window.close_dialog(cx);
        }) as SaveFn
    });
    // `secondary-enter` in the text saves; plain enter starts a new line. The dialog holds
    // the subscription, so it ends when the dialog goes.
    let submit: Option<Subscription> = state.as_ref().zip(save.clone()).map(|(state, save)| {
        window.subscribe(state, cx, move |_, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter {
                secondary: true, ..
            } = event
            {
                save(window, cx);
            }
        })
    });
    let focus = state.as_ref().map(|state| state.read(cx).focus_handle(cx));
    window.open_dialog(cx, move |modal, _, cx| {
        // Held for as long as the dialog is.
        let _submit = &submit;
        let tokens = *cx.tokens();
        let dialog = dialog.clone();
        let empty = state
            .as_ref()
            .is_none_or(|state| state.read(cx).value().is_empty());
        let copy_disabled = if editable {
            empty
        } else {
            dialog.full.is_none()
        };
        let copy_state = state.clone().filter(|_| editable);
        let copy_dialog = dialog.clone();
        modal
            .title(title.clone())
            .w(scale::SIZE_VIEWER_WIDTH)
            .child(
                v_flex()
                    .id("results-viewer")
                    .test_support()
                    .gap(scale::SPACE_SM)
                    .when_some(state.as_ref(), |this, state| {
                        this.child(
                            Textarea::new(state)
                                .readonly(!editable)
                                .accessibility_id("results-viewer-text")
                                .h(scale::SIZE_VIEWER_HEIGHT),
                        )
                    })
                    .when(state.is_none(), |this| {
                        this.child(
                            div()
                                .italic()
                                .text_color(tokens.grid_null)
                                .child(crate::t!(cx, "results-viewer-null")),
                        )
                    })
                    .when(editable && dialog.null && empty, |this| {
                        let note = crate::t!(cx, "results-viewer-null-editable");
                        this.child(
                            div()
                                .id("results-viewer-null")
                                .test_support()
                                .aria_label(note.clone())
                                .italic()
                                .text_color(tokens.grid_null)
                                .child(note),
                        )
                    })
                    .when(dialog.truncated, |this| {
                        this.child(div().text_color(tokens.text_muted).child(crate::t!(
                            cx,
                            "results-viewer-truncated",
                            chars = VIEWER_MAX_CHARS
                        )))
                    })
                    .when_some(dialog.lock.as_ref(), |this, lock| {
                        let message = lock.message(cx);
                        this.child(
                            div()
                                .id("results-viewer-lock")
                                .test_support()
                                .aria_label(message.clone())
                                .text_color(tokens.text_muted)
                                .child(message),
                        )
                    })
                    .when(editable, |this| {
                        this.child(
                            div()
                                .text_color(tokens.text_muted)
                                .child(crate::t!(cx, "results-viewer-hint")),
                        )
                    }),
            )
            .footer(
                h_flex()
                    .gap(scale::SPACE_SM)
                    .justify_end()
                    .child(
                        Button::new("results-viewer-copy")
                            .label(crate::t!(cx, "results-viewer-copy"))
                            .small()
                            .when(!editable, |button| button.primary())
                            .disabled(copy_disabled)
                            .on_click(move |_, _, cx| {
                                let text = match &copy_state {
                                    Some(state) => Some(state.read(cx).value().to_string()),
                                    None => copy_dialog.full.clone(),
                                };
                                if let Some(text) = text {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                }
                            }),
                    )
                    .when_some(save.clone(), |footer, save| {
                        footer.child(
                            Button::new("results-viewer-save")
                                .label(crate::t!(cx, "results-viewer-save"))
                                .small()
                                .primary()
                                .on_click(move |_, window, cx| save(window, cx)),
                        )
                    }),
            )
    });
    // After opening, so closing the dialog brings focus back to the grid.
    if let Some(focus) = focus {
        window.focus(&focus, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::results::set::tests::editable_rows;

    #[test]
    fn json_is_laid_out_and_other_values_are_shown_as_they_are() {
        let json = Value::Jsonb(r#"{"a": [1, 2]}"#.into());
        assert_eq!(
            ViewerText::of(&json, &TimeZone::UTC),
            Some(ViewerText {
                text: "{\n  \"a\": [\n    1,\n    2\n  ]\n}".into(),
                truncated: false
            })
        );
        let text = Value::Text("line 1\nline 2".into());
        assert_eq!(
            ViewerText::of(&text, &TimeZone::UTC).map(|shown| shown.text),
            Some("line 1\nline 2".into())
        );
        assert_eq!(ViewerText::of(&Value::Null, &TimeZone::UTC), None);
    }

    #[test]
    fn huge_values_are_cut() {
        let huge = Value::Text("x".repeat(VIEWER_MAX_CHARS + 10));
        let shown = ViewerText::of(&huge, &TimeZone::UTC).unwrap();
        assert!(shown.truncated);
        assert_eq!(
            shown.text.chars().count(),
            VIEWER_MAX_CHARS + 1,
            "with the ellipsis"
        );
        // Cut JSON is shown as it is, not re-indented.
        let json = Value::Json(format!("[{}]", "1,".repeat(VIEWER_MAX_CHARS)));
        let shown = ViewerText::of(&json, &TimeZone::UTC).unwrap();
        assert!(shown.truncated);
        assert!(!shown.text.contains('\n'));
    }

    fn row(id: i32, name: Value) -> Vec<Value> {
        vec![Value::Int4(id), name]
    }

    #[test]
    fn an_editable_cell_opens_with_the_text_f2_edits() {
        let utc = TimeZone::UTC;
        let json = r#"{"a": [1, 2]}"#;
        let mut set = editable_rows(vec![row(1, Value::Jsonb(json.into())), row(2, Value::Null)]);
        let dialog = ValueDialog::new(&set, Cell::new(0, 1), &utc, None).unwrap();
        assert!(dialog.editable());
        assert_eq!(dialog.column.name, "name");
        assert_eq!(dialog.text.as_deref(), Some(json), "not re-indented");
        assert_eq!(dialog.full.as_deref(), Some(json));
        assert!(!dialog.null && !dialog.truncated);
        assert_eq!(
            dialog.new_value(json),
            None,
            "unchanged text stages nothing"
        );
        assert_eq!(dialog.new_value("{}"), Some(NewValue::Text("{}".into())));

        // NULL opens empty; typed text replaces it, and empty text stays NULL.
        let null = ValueDialog::new(&set, Cell::new(1, 1), &utc, None).unwrap();
        assert!(null.editable() && null.null);
        assert_eq!(null.text.as_deref(), Some(""));
        assert_eq!(null.full, None);
        assert_eq!(null.new_value(""), None);
        assert_eq!(null.new_value("Ann"), Some(NewValue::Text("Ann".into())));

        // A staged value is what the dialog edits; a staged NULL opens as NULL.
        assert!(set.stage(Cell::new(0, 1), NewValue::Text("[]".into()), &utc));
        assert!(set.stage(Cell::new(1, 0), NewValue::Null, &utc));
        let staged = ValueDialog::new(&set, Cell::new(0, 1), &utc, None).unwrap();
        assert_eq!(staged.text.as_deref(), Some("[]"));
        assert_eq!(staged.new_value("[]"), None);
        let staged_null = ValueDialog::new(&set, Cell::new(1, 0), &utc, None).unwrap();
        assert!(staged_null.null);
        assert_eq!(staged_null.text.as_deref(), Some(""));

        // A new row's cell opens empty, without NULL.
        let new = set.add_row().unwrap();
        let default = ValueDialog::new(&set, Cell::new(new, 1), &utc, None).unwrap();
        assert!(default.editable() && !default.null);
        assert_eq!(default.text.as_deref(), Some(""));
        assert_eq!(
            ValueDialog::new(&set, Cell::new(new + 1, 1), &utc, None),
            None
        );
    }

    #[test]
    fn a_cell_that_cant_be_edited_opens_read_only_with_the_reason() {
        let utc = TimeZone::UTC;
        let json = r#"{"a": [1, 2]}"#;
        let mut set = editable_rows(vec![row(1, Value::Jsonb(json.into())), row(2, Value::Null)]);
        let reason = SharedString::from("The connection is read-only.");
        let locked = ValueDialog::new(&set, Cell::new(0, 1), &utc, Some(reason.clone())).unwrap();
        assert_eq!(locked.lock, Some(Lock::Result(reason.clone())));
        assert!(!locked.editable());
        assert_eq!(
            locked.text.as_deref(),
            Some("{\n  \"a\": [\n    1,\n    2\n  ]\n}"),
            "laid out for reading"
        );
        assert_eq!(locked.full.as_deref(), Some(json));
        assert_eq!(locked.new_value("{}"), None);

        let null = ValueDialog::new(&set, Cell::new(1, 1), &utc, Some(reason)).unwrap();
        assert!(null.null);
        assert_eq!((null.text, null.full), (None, None));

        assert!(set.delete_rows([1]));
        let deleted = ValueDialog::new(&set, Cell::new(1, 0), &utc, None).unwrap();
        assert_eq!(deleted.lock, Some(Lock::DeletedRow));
        assert_eq!(deleted.text.as_deref(), Some("2"));
    }

    #[test]
    fn a_value_too_long_for_the_dialog_cant_be_saved() {
        let utc = TimeZone::UTC;
        let long = "x".repeat(VIEWER_MAX_CHARS + 1);
        let set = editable_rows(vec![row(1, Value::Text(long.clone()))]);
        let dialog = ValueDialog::new(&set, Cell::new(0, 1), &utc, None).unwrap();
        assert_eq!(dialog.lock, Some(Lock::TooLong));
        assert!(dialog.truncated);
        assert_eq!(
            dialog.text.as_ref().map(|text| text.chars().count()),
            Some(VIEWER_MAX_CHARS + 1),
            "with the ellipsis"
        );
        assert_eq!(dialog.full.as_deref(), Some(long.as_str()));
        assert_eq!(dialog.new_value("x"), None);

        // Exactly the limit still fits.
        let fits = "x".repeat(VIEWER_MAX_CHARS);
        let set = editable_rows(vec![row(1, Value::Text(fits.clone()))]);
        let dialog = ValueDialog::new(&set, Cell::new(0, 1), &utc, None).unwrap();
        assert!(dialog.editable());
        assert_eq!(dialog.text, Some(fits));
    }
}
