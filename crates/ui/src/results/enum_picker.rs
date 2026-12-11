//! The enum picker: edits a cell of an enum column (or a domain over one) by picking one of the
//! type's labels, so no label is mistyped.
//!
//! `F2`, `Shift+F2`, `Enter` and a double-click open it on a cell that can be edited. It lists
//! the labels in the enum's sort order with the cell's value checked and highlighted, and
//! filters them as the user types. `Enter` picks the highlighted label, which is staged like any
//! other edit; picking the value the cell already holds stages nothing. `Escape` clears what was
//! typed, then closes the picker without changing the cell. `NULL` is not a label: "Set the
//! value to NULL" sets it, as for any column.

use std::cell::Cell as Once;
use std::rc::Rc;

use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::{IndexPath, Sizable as _, WindowExt as _};
use gpui_kit::{
    App, AppContext as _, Context, Entity, Focusable as _, IntoElement, Render, Role, SharedString,
    TestSupportExt as _, Window, div, prelude::*,
};
use sextant_core::edit::NewValue;
use sextant_core::query::Column;
use sextant_core::value::{TimeZone, Value};

use super::selection::Cell;
use super::set::{ResultSet, StagedCell};
use crate::t;
use crate::theme::{ActiveTokens as _, scale};

/// What the picker offers for one cell. Built headlessly; [`open`] shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnumChoices {
    /// The cell's column, for the title.
    pub column: Column,
    /// The enum's labels, in their sort order.
    pub labels: Vec<String>,
    /// The label the cell holds: the staged value, else the fetched one. `None` for `NULL` and
    /// for a new row's default.
    pub current: Option<String>,
}

impl EnumChoices {
    /// The choices for `cell` of `set`, when the cell can be edited and its column's type is an
    /// enum or a domain over one.
    pub fn new(set: &ResultSet, cell: Cell, time_zone: &TimeZone) -> Option<EnumChoices> {
        let column = set.columns().get(cell.column)?;
        let labels = column.enum_labels.clone()?;
        if !set.can_edit(cell) {
            return None;
        }
        let current = match set.staged(cell) {
            Some(StagedCell::Value(NewValue::Text(text))) => Some(text),
            Some(StagedCell::Value(NewValue::Null) | StagedCell::Default) => None,
            None => set
                .value(cell)
                .filter(|value| !value.is_null())
                .map(|value: &Value| value.to_text(time_zone)),
        };
        Some(EnumChoices {
            column: column.clone(),
            labels,
            current,
        })
    }

    /// The positions of the labels that have every word of `query`, ignoring case, in sort
    /// order.
    pub fn matching(&self, query: &str) -> Vec<usize> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        self.labels
            .iter()
            .enumerate()
            .filter(|(_, label)| {
                let label = label.to_lowercase();
                words.iter().all(|word| label.contains(word.as_str()))
            })
            .map(|(index, _)| index)
            .collect()
    }

    /// The position of the label the cell holds, if it is one of the labels.
    pub fn current_index(&self) -> Option<usize> {
        let current = self.current.as_deref()?;
        self.labels.iter().position(|label| label == current)
    }

    /// The value picking the label at `index` stages: `None` for the label the cell already
    /// holds, or no label.
    pub fn pick(&self, index: usize) -> Option<NewValue> {
        let label = self.labels.get(index)?;
        (self.current.as_ref() != Some(label)).then(|| NewValue::Text(label.clone()))
    }
}

/// What picking a label runs: stages the value.
type PickFn = Rc<dyn Fn(NewValue, &mut Window, &mut App)>;

/// The picker, while it is open.
pub struct EnumPicker {
    state: Entity<CommandState>,
    choices: EnumChoices,
    /// The positions of the labels shown, in order, as of the last render.
    shown: Vec<usize>,
    /// Whether the cell's label still has to be highlighted: the list only knows its items once
    /// it has been drawn.
    highlight_current: bool,
    on_pick: PickFn,
}

impl EnumPicker {
    fn new(
        choices: EnumChoices,
        on_pick: PickFn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let shown = choices.matching("");
        EnumPicker {
            state: cx.new(|cx| CommandState::new(window, cx)),
            highlight_current: choices.current_index().is_some(),
            choices,
            shown,
            on_pick,
        }
    }

    /// Picks the label shown at `index`: closes the picker and stages the label, unless the
    /// cell already holds it.
    fn pick(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&label) = self.shown.get(index) else {
            return;
        };
        window.close_dialog(cx);
        if let Some(value) = self.choices.pick(label) {
            (self.on_pick)(value, window, cx);
        }
    }
}

impl Render for EnumPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.state.read(cx).query(cx);
        self.shown = self.choices.matching(&query);
        if self.highlight_current {
            if self.state.read(cx).matched_count() > 0 {
                self.highlight_current = false;
                if let Some(current) = self.choices.current_index() {
                    self.state.update(cx, |state, cx| {
                        state.set_selected_index(Some(IndexPath::new(current)), window, cx);
                    });
                }
            } else {
                window.request_animation_frame();
            }
        }
        let current = self.choices.current_index();
        let items: Vec<CommandItem> = self
            .shown
            .iter()
            .map(|&index| {
                CommandItem::new()
                    .label(self.choices.labels[index].clone())
                    .checked(Some(index) == current)
            })
            .collect();
        let on_confirm = cx.entity().downgrade();
        let on_query = cx.entity().downgrade();
        div().id("results-enum-picker").test_support().child(
            Command::new(&self.state)
                .large()
                .bordered(false)
                .filterable(false)
                .max_h(scale::SIZE_PALETTE_LIST)
                .placeholder(t!(cx, "results-enum-picker-placeholder"))
                .aria_label(t!(
                    cx,
                    "results-enum-picker-label",
                    column = self.choices.column.name.clone()
                ))
                .items(items)
                .empty(|_, _, cx| {
                    let message = t!(cx, "results-enum-picker-empty");
                    div()
                        .id("results-enum-picker-empty")
                        .role(Role::Status)
                        .aria_label(message.clone())
                        .test_support()
                        .p(scale::SPACE_MD)
                        .text_color(cx.tokens().text_muted)
                        .child(message)
                })
                .on_query(move |_, _, cx| {
                    on_query.update(cx, |_, cx| cx.notify()).ok();
                })
                .on_confirm(move |index, window, cx| {
                    on_confirm
                        .update(cx, |picker, cx| picker.pick(index.row, window, cx))
                        .ok();
                }),
        )
    }
}

/// Opens the picker over `window`. Picking a label other than the cell's calls `on_pick` with
/// the value to stage; `Escape` closes it without staging anything.
pub fn open(
    choices: EnumChoices,
    on_pick: impl Fn(NewValue, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let title: SharedString = t!(
        cx,
        "results-viewer-title",
        column = choices.column.name.clone(),
        type = choices.column.type_name.clone()
    );
    let picker = cx.new(|cx| EnumPicker::new(choices, Rc::new(on_pick), window, cx));
    let focus_query = Once::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus_query.replace(false) {
            let query = picker.read(cx).state.focus_handle(cx);
            query.focus(window, cx);
        }
        dialog
            .title(title.clone())
            .w(scale::SIZE_PALETTE_WIDTH)
            .child(picker.clone())
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::results::set::tests::editable_rows_with;

    fn mood(name: &str) -> Value {
        Value::Enum(name.into())
    }

    fn labels() -> Vec<String> {
        ["sad", "so so", "ok", "happy"].map(String::from).to_vec()
    }

    #[test]
    fn an_editable_enum_cell_offers_the_labels_with_its_value() {
        let utc = TimeZone::UTC;
        let mut set = editable_rows_with(
            Some(labels()),
            vec![
                vec![Value::Int4(1), mood("ok")],
                vec![Value::Int4(2), Value::Null],
            ],
        );
        let choices = EnumChoices::new(&set, Cell::new(0, 1), &utc).unwrap();
        assert_eq!(choices.labels, labels());
        assert_eq!(choices.current.as_deref(), Some("ok"));
        assert_eq!(choices.current_index(), Some(2));
        assert_eq!(choices.column.name, "name");

        // The label it holds stages nothing; another one stages that label.
        assert_eq!(choices.pick(2), None);
        assert_eq!(choices.pick(3), Some(NewValue::Text("happy".into())));
        assert_eq!(choices.pick(4), None);

        // NULL holds no label.
        let null = EnumChoices::new(&set, Cell::new(1, 1), &utc).unwrap();
        assert_eq!(
            (null.current.as_deref(), null.current_index()),
            (None, None)
        );
        assert_eq!(null.pick(0), Some(NewValue::Text("sad".into())));

        // A staged label is the one it holds; a new row's default holds none.
        assert!(set.stage(Cell::new(0, 1), NewValue::Text("sad".into()), &utc));
        let staged = EnumChoices::new(&set, Cell::new(0, 1), &utc).unwrap();
        assert_eq!(staged.current_index(), Some(0));
        assert_eq!(staged.pick(0), None);
        assert_eq!(staged.pick(2), Some(NewValue::Text("ok".into())));
        assert!(set.stage(Cell::new(0, 1), NewValue::Null, &utc));
        let staged_null = EnumChoices::new(&set, Cell::new(0, 1), &utc).unwrap();
        assert_eq!(staged_null.current, None);
        let new = set.add_row().unwrap();
        let default = EnumChoices::new(&set, Cell::new(new, 1), &utc).unwrap();
        assert_eq!(default.current, None);
        assert_eq!(default.pick(2), Some(NewValue::Text("ok".into())));

        // The key column is no enum; a deleted row can't be edited.
        assert_eq!(EnumChoices::new(&set, Cell::new(0, 0), &utc), None);
        assert!(set.delete_rows([1]));
        assert_eq!(EnumChoices::new(&set, Cell::new(1, 1), &utc), None);
    }

    #[test]
    fn a_column_without_labels_has_no_choices() {
        let set = editable_rows_with(None, vec![vec![Value::Int4(1), Value::Text("ok".into())]]);
        assert_eq!(
            EnumChoices::new(&set, Cell::new(0, 1), &TimeZone::UTC),
            None
        );
    }

    #[test]
    fn typing_keeps_the_labels_that_have_every_word() {
        let choices = EnumChoices {
            column: crate::results::tests::column("feeling", "mood"),
            labels: labels(),
            current: None,
        };
        assert_eq!(choices.matching(""), [0, 1, 2, 3]);
        assert_eq!(choices.matching("  "), [0, 1, 2, 3]);
        assert_eq!(choices.matching("S"), [0, 1]);
        assert_eq!(choices.matching("so O"), [1]);
        assert_eq!(choices.matching("APP"), [3]);
        assert_eq!(choices.matching("angry"), Vec::<usize>::new());
    }
}
