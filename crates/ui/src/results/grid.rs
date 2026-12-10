//! The grid of one result: draws a [`ResultSet`] through gpui-kit's virtualized table.
//!
//! The table draws only the rows and columns in view, so a million rows cost what a screenful
//! does. Selection and the keyboard are Sextant's own (see [`super::selection`]); the table
//! provides scrolling, column resizing and sort clicks on the headers.
//!
//! gpui-kit draws a table's scrollbars over the edges of its rows and takes no room from them,
//! so the end of a result could stay under them. The grid keeps room for both (see
//! [`render_grid`]): the last column and the last row can always be scrolled clear of the
//! scrollbars, and moving the cursor reveals its cell clear of them.

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::table::{Column, ColumnSort, DataTable, TableDelegate, TableState};
use gpui_kit::component::{ActiveTheme as _, FocusableExt as _, h_flex, v_flex};
use gpui_kit::{
    App, Context, ElementId, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use sextant_core::edit::{NewValue, RowState};
use sextant_core::results::{SortDirection, SortKey};
use sextant_core::value::{DisplayContext, TimeZone, Value};

use super::OpenCellViewer;
use super::selection::Cell;
use super::set::{ResultSet, StagedCell};
use crate::theme::{ActiveTokens as _, scale};

/// How many characters of a value a cell formats. Wider cells are rare; the cell viewer shows
/// the whole value.
const CELL_MAX_CHARS: usize = 256;
/// How many rows are measured to size the columns when the first rows arrive.
const SAMPLE_ROWS: usize = 100;

/// The id of the element that holds the table, by which tests find its bounds.
pub(super) const GRID_TABLE: &str = "results-table";
/// The id of the strip below the table that holds its horizontal scrollbar.
pub(super) const GRID_HSCROLL: &str = "results-hscroll";

/// Types whose values are numbers, right-aligned so their digits line up.
const NUMERIC_TYPES: &[&str] = &[
    "int2", "int4", "int8", "float4", "float8", "numeric", "oid", "money",
];

/// The [`TableDelegate`] of a results grid: the result, the column widths, and how values
/// are shown.
pub struct ResultGrid {
    set: ResultSet,
    /// The width of each column of the result.
    widths: Vec<Pixels>,
    /// Whether the widths were measured from the first rows yet.
    widths_measured: bool,
    /// The width of one character of the data font.
    char_width: Pixels,
    display: DisplayContext,
    /// The results panel's focus, which clicks in the grid move to.
    focus: FocusHandle,
    /// Set while the pointer drags a range out from a cell.
    dragging: bool,
    /// The cell being edited in place, and its input.
    editor: Option<(Cell, Entity<InputState>)>,
}

/// How a cell's text is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CellStyle {
    /// A value.
    #[default]
    Value,
    /// `NULL`, fetched or staged.
    Null,
    /// A new row's cell that gets the column's default.
    Default,
}

impl ResultGrid {
    /// A grid for `set`, whose values are shown in `time_zone`. `char_width` is the width of
    /// a character of the data font, used to size columns; clicks in the grid focus `focus`.
    pub fn new(
        set: ResultSet,
        char_width: Pixels,
        time_zone: TimeZone,
        focus: FocusHandle,
    ) -> Self {
        let mut grid = ResultGrid {
            set,
            widths: Vec::new(),
            widths_measured: false,
            char_width,
            display: DisplayContext::new(time_zone).with_max_chars(CELL_MAX_CHARS),
            focus,
            dragging: false,
            editor: None,
        };
        grid.widths = (0..grid.set.columns().len())
            .map(|column| grid.content_width(column, 0))
            .collect();
        grid
    }

    /// The result.
    pub fn set(&self) -> &ResultSet {
        &self.set
    }

    /// The result, to change it.
    pub fn set_mut(&mut self) -> &mut ResultSet {
        &mut self.set
    }

    /// How values are shown.
    pub fn display(&self) -> &DisplayContext {
        &self.display
    }

    /// The cell being edited in place, and its input.
    pub fn editor(&self) -> Option<&(Cell, Entity<InputState>)> {
        self.editor.as_ref()
    }

    /// Shows `input` in place of `cell`, or no input.
    pub fn set_editor(&mut self, editor: Option<(Cell, Entity<InputState>)>) {
        self.editor = editor;
    }

    /// The width of each column.
    pub fn widths(&self) -> &[Pixels] {
        &self.widths
    }

    /// Takes the widths the table reports after the user dragged a column edge. The first
    /// width is the row numbers'.
    pub fn set_table_widths(&mut self, widths: &[Pixels]) {
        for (width, new) in self.widths.iter_mut().zip(widths.iter().skip(1)) {
            *width = *new;
        }
        self.widths_measured = true;
    }

    /// Sizes the columns to their first rows, once there are rows. Returns whether the widths
    /// changed, which needs a table refresh.
    pub fn measure_widths(&mut self) -> bool {
        if self.widths_measured || self.set.fetched() == 0 {
            return false;
        }
        self.widths_measured = true;
        let sample = self.set.fetched().min(SAMPLE_ROWS);
        self.widths = (0..self.set.columns().len())
            .map(|column| self.content_width(column, sample))
            .collect();
        true
    }

    /// Makes `column` wider by `delta` (narrower when negative), within the column limits.
    pub fn resize_column(&mut self, column: usize, delta: Pixels) {
        if let Some(width) = self.widths.get_mut(column) {
            *width =
                (*width + delta).clamp(scale::SIZE_GRID_COLUMN_MIN, scale::SIZE_GRID_COLUMN_MAX);
            self.widths_measured = true;
        }
    }

    /// The width that shows `column`'s header and the values of its first `rows` shown rows
    /// whole, within the column limits.
    pub fn content_width(&self, column: usize, rows: usize) -> Pixels {
        let header = self
            .set
            .columns()
            .get(column)
            .map_or(0, |c| c.name.chars().count());
        let widest = (0..rows.min(self.set.shown()))
            .filter_map(|row| self.set.value(Cell::new(row, column)))
            .map(|value| cell_chars(value, &self.display))
            .max()
            .unwrap_or(0)
            .max(header);
        // Room for the sort icon next to the header.
        let chars = widest as f32 + 2.;
        // Whole pixels: the table lays out each header cell rounded but places the cells of the
        // rows at the sum of the exact widths, so fractions would drift the rows out of line
        // with the header and the end of the scroll range, across many columns.
        (self.char_width * chars + scale::SPACE_SM * 2.)
            .ceil()
            .clamp(scale::SIZE_GRID_COLUMN_MIN, scale::SIZE_GRID_COLUMN_MAX)
    }

    /// The width of the row number column, for the largest row number.
    fn row_number_width(&self) -> Pixels {
        let digits = self.set.shown().max(1).to_string().len().max(3);
        // Whole pixels, as the columns (see `content_width`).
        (self.char_width * digits as f32 + scale::SPACE_SM * 2.).ceil()
    }

    fn is_numeric(&self, column: usize) -> bool {
        self.set
            .columns()
            .get(column)
            .is_some_and(|c| NUMERIC_TYPES.contains(&c.type_name.as_str()))
    }

    /// The text a cell shows, and whether the value is `NULL`.
    pub fn cell_text(&self, cell: Cell, cx: &App) -> Option<(SharedString, bool)> {
        self.styled_text(cell, cx)
            .map(|(text, style)| (text, style == CellStyle::Null))
    }

    /// The text a cell shows, staged changes included, and how it is shown.
    pub fn styled_text(&self, cell: Cell, cx: &App) -> Option<(SharedString, CellStyle)> {
        match self.set.staged(cell) {
            Some(StagedCell::Value(NewValue::Null)) => {
                return Some(("NULL".into(), CellStyle::Null));
            }
            Some(StagedCell::Value(NewValue::Text(text))) => {
                let text: String = text.chars().take(CELL_MAX_CHARS).collect();
                return Some((single_line(text).into(), CellStyle::Value));
            }
            Some(StagedCell::Default) => {
                return Some((crate::t!(cx, "results-cell-default"), CellStyle::Default));
            }
            None => {}
        }
        let value = self.set.value(cell)?;
        if value.is_null() {
            return Some(("NULL".into(), CellStyle::Null));
        }
        let rendered = value.display(&self.display);
        let text = single_line(rendered.text);
        Some(match rendered.byte_len {
            Some(bytes) => (
                crate::t!(cx, "results-cell-bytes", value = text, bytes = bytes),
                CellStyle::Value,
            ),
            None => (text.into(), CellStyle::Value),
        })
    }

    /// What assistive technology reads for a cell: its text, and what is staged on it.
    fn cell_description(&self, cell: Cell, cx: &App) -> Option<SharedString> {
        let (text, _) = self.styled_text(cell, cx)?;
        let text = text.to_string();
        Some(
            match (self.set.row_state(cell.row), self.set.staged(cell)) {
                (RowState::Deleted, _) => crate::t!(cx, "results-cell-label-deleted", value = text),
                (RowState::New, _) => crate::t!(cx, "results-cell-label-new", value = text),
                (_, Some(_)) => crate::t!(cx, "results-cell-label-changed", value = text),
                _ => text.into(),
            },
        )
    }

    fn render_value(
        &self,
        cell: Cell,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> gpui_kit::AnyElement {
        let tokens = *cx.tokens();
        let (rows, columns) = (self.set.shown(), self.set.columns().len());
        let selection = self.set.selection().clamped(rows, columns);
        let is_cursor = selection.cursor() == cell;
        let is_selected = !selection.is_single_cell() && selection.contains(cell, rows, columns);
        let focused = self.focus.is_focused(window);
        let (text, style) = self.styled_text(cell, cx).unwrap_or_default();
        let faint = style != CellStyle::Value;
        let null_color = if is_selected || is_cursor {
            tokens.text_muted
        } else {
            tokens.grid_null
        };
        let row_state = self.set.row_state(cell.row);
        let background = match row_state {
            RowState::Deleted => Some(tokens.grid_deleted),
            RowState::New => Some(tokens.grid_added),
            _ if self.set.staged(cell).is_some() => Some(tokens.grid_edited),
            _ => None,
        };
        let editor = self
            .editor
            .as_ref()
            .filter(|(editing, _)| *editing == cell)
            .map(|(_, input)| input.clone());
        if let Some(input) = editor {
            return div()
                .id(cell_id(cell))
                .test_support()
                .size_full()
                .flex()
                .items_center()
                .border(scale::SIZE_BORDER)
                .border_color(tokens.border_focus)
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(scale::TEXT_MONO)
                .child(
                    Input::new(&input)
                        .appearance(false)
                        .accessibility_id("results-cell-editor"),
                )
                .into_any_element();
        }
        div()
            .id(cell_id(cell))
            .test_support()
            .size_full()
            .flex()
            .items_center()
            .px(scale::SPACE_SM)
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(scale::TEXT_MONO)
            .when(self.is_numeric(cell.column), |this| this.justify_end())
            .when_some(background, |this, background| this.bg(background))
            .when(row_state == RowState::Deleted, |this| this.line_through())
            .when(is_selected, |this| this.bg(tokens.state_selection))
            .when(is_cursor, |this| {
                this.border(scale::SIZE_BORDER).border_color(if focused {
                    tokens.border_focus
                } else {
                    tokens.border_strong
                })
            })
            .when(faint, |this| this.italic().text_color(null_color))
            .child(text)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |table, event: &MouseDownEvent, window, cx| {
                    let grid = table.delegate_mut();
                    grid.set.selection_mut().click(cell, event.modifiers.shift);
                    grid.dragging = true;
                    grid.focus.focus(window, cx);
                    // Keep the table from taking focus: the panel handles the keys.
                    window.prevent_default();
                    if event.click_count == 2 {
                        window.dispatch_action(Box::new(OpenCellViewer), cx);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |table, event: &MouseMoveEvent, _, cx| {
                let grid = table.delegate_mut();
                if event.pressed_button != Some(MouseButton::Left) {
                    grid.dragging = false;
                } else if grid.dragging && grid.set.selection().cursor() != cell {
                    grid.set.selection_mut().click(cell, true);
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    fn render_row_number(
        &self,
        row: usize,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let tokens = *cx.tokens();
        let failed = self
            .set
            .failure()
            .and_then(|failure| failure.row)
            .is_some_and(|failed| self.set.row_id(row) == Some(failed));
        let (marker, background) = match self.set.row_state(row) {
            RowState::New => ("+", Some(tokens.grid_added)),
            RowState::Deleted => ("−", Some(tokens.grid_deleted)),
            RowState::Edited => ("•", Some(tokens.grid_edited)),
            RowState::Unchanged => ("", None),
        };
        let background = if failed {
            Some(tokens.status_danger_soft)
        } else {
            background
        };
        div()
            .id(row_id(row))
            .test_support()
            .size_full()
            .flex()
            .items_center()
            .justify_end()
            .px(scale::SPACE_SM)
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(scale::TEXT_MONO)
            .text_color(if failed {
                tokens.status_danger
            } else {
                tokens.text_faint
            })
            .when_some(background, |this, background| this.bg(background))
            .child(format!("{marker}{}", row + 1))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |table, event: &MouseDownEvent, window, cx| {
                    let grid = table.delegate_mut();
                    grid.set
                        .selection_mut()
                        .click_row(row, event.modifiers.shift);
                    grid.focus.focus(window, cx);
                    window.prevent_default();
                    cx.notify();
                }),
            )
    }
}

impl TableDelegate for ResultGrid {
    fn columns_count(&self, _: &App) -> usize {
        self.set.columns().len() + 1
    }

    fn rows_count(&self, _: &App) -> usize {
        self.set.shown()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let Some(column) = col_ix.checked_sub(1) else {
            return Column::new("#", "")
                .width(self.row_number_width())
                .fixed_left()
                .resizable(false)
                .movable(false)
                .p_0();
        };
        let name = self
            .set
            .columns()
            .get(column)
            .map_or_else(String::new, |c| c.name.clone());
        let sort = match self.set.sort() {
            Some(SortKey {
                column: sorted,
                direction,
            }) if sorted == column => match direction {
                SortDirection::Ascending => ColumnSort::Ascending,
                SortDirection::Descending => ColumnSort::Descending,
            },
            _ => ColumnSort::Default,
        };
        let width = self
            .widths
            .get(column)
            .copied()
            .unwrap_or(scale::SIZE_GRID_COLUMN_MIN);
        Column::new(SharedString::from(format!("c{column}")), name)
            .width(width)
            .min_width(scale::SIZE_GRID_COLUMN_MIN)
            .max_width(scale::SIZE_GRID_COLUMN_MAX)
            .movable(false)
            .sort(sort)
            .p_0()
            .when(self.is_numeric(column), Column::text_right)
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let name = col_ix
            .checked_sub(1)
            .and_then(|column| self.set.columns().get(column))
            .map_or_else(String::new, |c| c.name.clone());
        div()
            .id(col_ix
                .checked_sub(1)
                .map_or_else(|| ElementId::from("results-header-rows"), header_id))
            .test_support()
            .w_full()
            .px(scale::SPACE_SM)
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(cx.tokens().text_muted)
            .child(name)
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        _: ColumnSort,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        // Sextant's own cycle (ascending, descending, none) rather than the table's, so the
        // header and the keyboard agree; the header icons follow on the next refresh.
        if let Some(column) = col_ix.checked_sub(1) {
            self.set.cycle_sort(column);
            let table = cx.entity();
            cx.defer(move |cx| table.update(cx, |table, cx| table.refresh(cx)));
        }
    }

    fn fit_column(
        &mut self,
        col_ix: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> Option<Pixels> {
        let column = col_ix.checked_sub(1)?;
        Some(self.content_width(column, SAMPLE_ROWS * 10))
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        match col_ix.checked_sub(1) {
            None => self.render_row_number(row_ix, cx).into_any_element(),
            Some(column) => self
                .render_value(Cell::new(row_ix, column), window, cx)
                .into_any_element(),
        }
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, cx: &App) -> Option<SharedString> {
        match col_ix.checked_sub(1) {
            None => Some((row_ix + 1).to_string().into()),
            Some(column) => self.cell_description(Cell::new(row_ix, column), cx),
        }
    }

    /// The room after the last column, as wide as the vertical scrollbar that gpui-kit draws
    /// over the trailing edge of the rows, so the last column and the end of the header can be
    /// scrolled clear of it.
    fn render_last_empty_col(
        &mut self,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        h_flex().w(scale::SIZE_SCROLLBAR).h_full().flex_shrink_0()
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let text = if self.set.filter().is_some() {
            crate::t!(cx, "results-no-matching-rows")
        } else {
            crate::t!(cx, "results-no-rows")
        };
        div()
            .id("results-no-rows")
            .test_support()
            .role(Role::Status)
            .aria_label(text.clone())
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(cx.tokens().text_muted)
            .child(text)
    }
}

/// The results grid of `table`, labeled `label` for assistive technology: the table, and
/// below it the table's horizontal scrollbar.
///
/// gpui-kit draws a table's horizontal scrollbar over the bottom edge of its rows, where it
/// would cover the last row at the end of a tall result. The grid draws that scrollbar itself,
/// in a strip of its own below the rows, so no row is ever under it. The strip is kept whether
/// or not the result is wider than the panel, so nothing moves when it becomes so. The
/// vertical scrollbar is gpui-kit's, over the trailing edge of the rows; the room the grid keeps
/// after the last column (`render_last_empty_col`) is as wide as it.
pub(super) fn render_grid(
    table: &Entity<TableState<ResultGrid>>,
    label: SharedString,
    cx: &App,
) -> impl IntoElement {
    let state = table.read(cx);
    // The scrollbar spans the scrolling columns, after the fixed row numbers, as gpui-kit's.
    let row_numbers = state.col_width(0).unwrap_or_default();
    let scroll = state.horizontal_scroll_handle.clone();
    v_flex()
        .size_full()
        .child(
            div()
                .id(GRID_TABLE)
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(
                    DataTable::new(table)
                        .stripe(true)
                        .bordered(false)
                        .focus_ring(false)
                        .scrollbar_visible(true, false)
                        .accessibility_label(label),
                ),
        )
        .child(
            div()
                .id(GRID_HSCROLL)
                .test_support()
                .relative()
                .flex_shrink_0()
                .w_full()
                .h(scale::SIZE_SCROLLBAR)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(row_numbers)
                        .right_0()
                        .child(Scrollbar::horizontal(&scroll).viewport_from_layout()),
                ),
        )
}

/// Scrolls `table` back, when needed, so its column `col_ix` (0 is the row numbers) ends
/// before the vertical scrollbar, which gpui-kit draws over the trailing edge of the rows. Its
/// `scroll_to_col` reveals a column at the edge of the rows, under the scrollbar. A column too
/// wide for the room keeps its start in view.
pub(super) fn clear_vertical_scrollbar(table: &mut TableState<ResultGrid>, col_ix: usize) {
    let viewport = table.horizontal_scroll_handle.bounds().size.width;
    let (Some(width), true) = (table.col_width(col_ix), viewport > px(0.)) else {
        // Before the first layout the table reveals the column itself once it knows its width.
        return;
    };
    // The row numbers are fixed; the scrolling columns start at 1.
    let left = (1..col_ix)
        .filter_map(|ix| table.col_width(ix))
        .fold(px(0.), |left, width| left + width);
    let right = left + width;
    let room = viewport - scale::SIZE_SCROLLBAR;
    let mut offset = table.horizontal_scroll_handle.offset();
    if right + offset.x > room {
        offset.x = (room - right).max(-left);
        table.horizontal_scroll_handle.set_offset(offset);
    }
}

/// How many characters a value takes in a cell.
fn cell_chars(value: &Value, display: &DisplayContext) -> usize {
    if value.is_null() {
        return 4;
    }
    value.display(display).text.chars().count()
}

/// Text on one line: line breaks become `↵` and tabs spaces, so a cell never grows taller.
fn single_line(text: String) -> String {
    if !text.contains(['\n', '\r', '\t']) {
        return text;
    }
    text.chars()
        .filter(|&c| c != '\r')
        .map(|c| match c {
            '\n' => '↵',
            '\t' => ' ',
            c => c,
        })
        .collect()
}

/// The element id of a cell, unique in the grid.
pub(super) fn cell_id(cell: Cell) -> ElementId {
    ElementId::NamedInteger(
        "results-cell".into(),
        ((cell.row as u64) << 16) | cell.column as u64,
    )
}

/// The element id of a column's header, unique in the grid.
pub(super) fn header_id(column: usize) -> ElementId {
    ElementId::NamedInteger("results-header".into(), column as u64)
}

/// The element id of a row's number, unique in the grid.
pub(super) fn row_id(row: usize) -> ElementId {
    ElementId::NamedInteger("results-row".into(), row as u64)
}
