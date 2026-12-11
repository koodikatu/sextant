//! One result of a script, as the grid shows it: its fetched rows, how far fetching got, the
//! order rows are shown in, and what is selected. A plain struct, so all of it is tested
//! without a window.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::SharedString;
use sextant_core::edit::{NewValue, PendingEdits, RowId, RowState};
use sextant_core::query::{Column, Row};
use sextant_core::results::{
    CopyFormat, RowBuffer, RowFilter, RowOrder, RowRef, SortDirection, SortKey, copy_text,
    order_rows,
};
use sextant_core::value::{TimeZone, Value};
use sextant_pg::edit::{Applied, ChangeKind, EditPlan};

use super::editing::Editability;
use super::selection::{Cell, Selection};

/// The most rows a result can hold, whatever the fetch limit: row positions are 32-bit.
pub const MAX_ROWS: usize = u32::MAX as usize;

/// How far fetching a result got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchState {
    /// Rows are arriving.
    Streaming,
    /// The fetch limit is reached. The server holds the remaining rows, and the session, until
    /// more rows are fetched or the query is canceled.
    Paused,
    /// Every row arrived.
    Complete {
        /// How long the statement took, to its last row.
        duration: Duration,
    },
    /// The query was canceled: the rows shown are all there will be.
    Canceled,
    /// The statement failed after it started returning rows.
    Failed,
}

impl FetchState {
    /// Whether more rows may still come.
    pub fn is_open(self) -> bool {
        matches!(self, FetchState::Streaming | FetchState::Paused)
    }
}

/// The fetched rows of one statement and the grid's view of them.
#[derive(Debug)]
pub struct ResultSet {
    statement: usize,
    rows: RowBuffer,
    /// Rows that arrived past the fetch limit, shown once more rows are fetched.
    held: Vec<Row>,
    limit: usize,
    fetch: FetchState,
    sort: Option<SortKey>,
    filter: Option<RowFilter>,
    order: RowOrder,
    /// The sort and filter `order` reflects, and how many rows it looked at.
    order_generation: u64,
    order_rows: usize,
    /// The sort and filter asked for; ahead of `order_generation` until the work is done.
    generation: u64,
    /// The work in progress, and the flag that abandons it.
    ordering: Option<(u64, Arc<AtomicBool>)>,
    selection: Selection,
    editability: Editability,
    /// The changes staged on the rows, waiting to be reviewed and applied.
    edits: PendingEdits,
    /// The row the last attempt to apply the changes failed on, and why.
    failure: Option<ApplyFailure>,
}

/// Why applying a result's changes failed, as the grid shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplyFailure {
    /// The row whose change failed, if the failure was one row's.
    pub row: Option<RowId>,
    /// What went wrong, in words.
    pub message: SharedString,
}

/// What a cell shows when changes are staged on its row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StagedCell {
    /// A new value.
    Value(NewValue),
    /// A new row's cell without a value: it gets the column's default.
    Default,
}

impl ResultSet {
    /// An empty result of statement `statement` with `columns`, holding at most `limit` rows
    /// until more are fetched.
    pub fn new(statement: usize, columns: Arc<[Column]>, limit: usize) -> ResultSet {
        ResultSet {
            statement,
            rows: RowBuffer::new(columns),
            held: Vec::new(),
            limit: limit.clamp(1, MAX_ROWS),
            fetch: FetchState::Streaming,
            sort: None,
            filter: None,
            order: RowOrder::Natural,
            order_generation: 0,
            order_rows: 0,
            generation: 0,
            ordering: None,
            selection: Selection::default(),
            editability: Editability::NoConnection,
            edits: PendingEdits::default(),
            failure: None,
        }
    }

    /// The index of the statement in its script.
    pub fn statement(&self) -> usize {
        self.statement
    }

    /// The result's columns.
    pub fn columns(&self) -> &[Column] {
        self.rows.columns()
    }

    /// The fetched rows, in the order they arrived.
    pub fn rows(&self) -> &RowBuffer {
        &self.rows
    }

    /// How many rows were fetched and are kept.
    pub fn fetched(&self) -> usize {
        self.rows.len()
    }

    /// How many rows arrived past the fetch limit and wait to be shown.
    pub fn held(&self) -> usize {
        self.held.len()
    }

    /// How many rows the result holds before fetching pauses.
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// How far fetching got.
    pub fn fetch_state(&self) -> FetchState {
        self.fetch
    }

    /// Adds rows that arrived. Rows past the fetch limit are held back, and fetching pauses.
    pub fn push(&mut self, mut rows: Vec<Row>) {
        if !self.fetch.is_open() {
            return;
        }
        let room = self.limit.saturating_sub(self.rows.len());
        if self.held.is_empty() && rows.len() > room {
            self.held = rows.split_off(room);
        } else if !self.held.is_empty() {
            self.held.append(&mut rows);
        }
        self.rows.push(rows);
        if !self.held.is_empty() {
            self.fetch = FetchState::Paused;
        }
    }

    /// Whether fetching is paused at the limit.
    pub fn is_paused(&self) -> bool {
        self.fetch == FetchState::Paused
    }

    /// Raises the fetch limit by `more` rows and shows the held rows that now fit. Returns
    /// whether fetching goes on; it stays paused while held rows still don't fit.
    pub fn fetch_more(&mut self, more: usize) -> bool {
        if !self.fetch.is_open() {
            return false;
        }
        self.limit = self.limit.saturating_add(more.max(1)).min(MAX_ROWS);
        let held = std::mem::take(&mut self.held);
        self.fetch = FetchState::Streaming;
        self.push(held);
        self.fetch == FetchState::Streaming
    }

    /// The statement finished: its rows are complete, or it was canceled or failed. Rows still
    /// held back are dropped.
    pub fn finish(&mut self, fetch: FetchState) {
        if self.fetch.is_open() {
            self.held = Vec::new();
            self.fetch = fetch;
        }
    }

    /// The sort, if any.
    pub fn sort(&self) -> Option<SortKey> {
        self.sort
    }

    /// The filter text, if any.
    pub fn filter(&self) -> Option<&str> {
        self.filter.as_ref().map(RowFilter::text)
    }

    /// Sorts by `sort`, or restores the order rows arrived in.
    pub fn set_sort(&mut self, sort: Option<SortKey>) {
        if sort != self.sort {
            self.sort = sort;
            self.reorder();
        }
    }

    /// Cycles the sort of `column`: ascending, then descending, then none.
    pub fn cycle_sort(&mut self, column: usize) {
        let next = match self.sort {
            Some(SortKey {
                column: sorted,
                direction: SortDirection::Ascending,
            }) if sorted == column => Some(SortDirection::Descending),
            Some(SortKey {
                column: sorted,
                direction: SortDirection::Descending,
            }) if sorted == column => None,
            _ => Some(SortDirection::Ascending),
        };
        self.set_sort(next.map(|direction| SortKey { column, direction }));
    }

    /// Shows only rows with a value containing `text`, ignoring case; empty text shows all.
    pub fn set_filter(&mut self, text: &str) {
        let filter = RowFilter::new(text);
        if filter != self.filter {
            self.filter = filter;
            self.reorder();
        }
    }

    fn reorder(&mut self) {
        self.generation += 1;
        if let Some((_, abandoned)) = self.ordering.take() {
            abandoned.store(true, Ordering::Relaxed);
        }
        if self.sort.is_none() && self.filter.is_none() {
            self.order = RowOrder::Natural;
            self.order_generation = self.generation;
        }
    }

    /// Whether the shown order is still being worked out: for a new sort or filter, or for
    /// rows that arrived since.
    pub fn is_ordering(&self) -> bool {
        self.ordering.is_some() || self.needs_order()
    }

    fn needs_order(&self) -> bool {
        (self.sort.is_some() || self.filter.is_some())
            && (self.order_generation != self.generation || self.order_rows != self.rows.len())
    }

    /// The sorting and filtering to run in the background, if the shown order is out of date
    /// and nothing is running yet. Hand the result to [`ResultSet::finish_order`].
    pub fn order_job(&mut self) -> Option<OrderJob> {
        if self.ordering.is_some() || !self.needs_order() {
            return None;
        }
        let abandoned = Arc::new(AtomicBool::new(false));
        self.ordering = Some((self.generation, abandoned.clone()));
        Some(OrderJob {
            generation: self.generation,
            rows: self.rows.clone(),
            sort: self.sort,
            filter: self.filter.clone(),
            abandoned,
        })
    }

    /// Takes the order an [`OrderJob`] worked out, unless the sort or filter changed since.
    pub fn finish_order(&mut self, done: OrderDone) {
        if self
            .ordering
            .as_ref()
            .is_some_and(|(generation, _)| *generation == done.generation)
        {
            self.ordering = None;
        }
        if done.generation != self.generation {
            return;
        }
        if let Some(order) = done.order {
            self.order = order;
            self.order_generation = done.generation;
            self.order_rows = done.rows;
            let (rows, columns) = (self.shown(), self.columns().len());
            self.selection = self.selection.clamped(rows, columns);
        }
    }

    /// How many rows are shown: the fetched rows left after filtering, then the new rows.
    pub fn shown(&self) -> usize {
        self.shown_fetched() + self.edits.new_row_count()
    }

    /// How many fetched rows are shown, after filtering. The new rows follow them.
    pub fn shown_fetched(&self) -> usize {
        self.order.len(self.rows.len())
    }

    /// The fetched row shown at `position`; `None` for a new row.
    pub fn shown_row(&self, position: usize) -> Option<RowRef<'_>> {
        self.rows.row(self.order.row(position, self.rows.len())?)
    }

    /// The fetched rows shown, as a snapshot to export away from the UI thread: the fetched
    /// rows, and the buffer indexes of the rows shown, in the order shown. Staged changes are
    /// not part of it: an export writes the data as the server returned it.
    pub fn shown_rows(&self) -> (RowBuffer, Vec<usize>) {
        let positions = (0..self.shown_fetched())
            .filter_map(|position| self.order.row(position, self.rows.len()))
            .collect();
        (self.rows.clone(), positions)
    }

    /// The row shown at `position`: a fetched row, or one of the new rows after them.
    pub fn row_id(&self, position: usize) -> Option<RowId> {
        let fetched = self.shown_fetched();
        if position < fetched {
            let index = self.order.row(position, self.rows.len())?;
            return (index < self.rows.len()).then_some(RowId::Fetched(index));
        }
        let new = position - fetched;
        (new < self.edits.new_row_count()).then_some(RowId::New(new))
    }

    /// Where `row` is shown, if it is.
    pub fn position_of(&self, row: RowId) -> Option<usize> {
        self.positions_of(&[row])[0]
    }

    /// Where each of `rows` is shown, if it is, in one pass over the shown order.
    pub fn positions_of(&self, rows: &[RowId]) -> Vec<Option<usize>> {
        let fetched = self.shown_fetched();
        let mut positions = vec![None; rows.len()];
        let mut wanted = std::collections::HashMap::new();
        for (slot, row) in rows.iter().enumerate() {
            match *row {
                RowId::Fetched(index) => match &self.order {
                    RowOrder::Natural => {
                        positions[slot] = (index < self.rows.len()).then_some(index);
                    }
                    RowOrder::Picked(_) => wanted.entry(index).or_insert_with(Vec::new).push(slot),
                },
                RowId::New(index) => {
                    positions[slot] =
                        (index < self.edits.new_row_count()).then_some(fetched + index);
                }
            }
        }
        if !wanted.is_empty() {
            for position in 0..fetched {
                let Some(index) = self.order.row(position, self.rows.len()) else {
                    continue;
                };
                if let Some(slots) = wanted.remove(&index) {
                    for slot in slots {
                        positions[slot] = Some(position);
                    }
                    if wanted.is_empty() {
                        break;
                    }
                }
            }
        }
        positions
    }

    /// The value in `cell`.
    pub fn value(&self, cell: Cell) -> Option<&Value> {
        self.shown_row(cell.row)?.value(cell.column)
    }

    /// The selection.
    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    /// The selection, to change it.
    pub fn selection_mut(&mut self) -> &mut Selection {
        &mut self.selection
    }

    /// Whether the rows can be edited, or why not.
    pub fn editability(&self) -> &Editability {
        &self.editability
    }

    /// Sets whether the rows can be edited. Staged changes stay only while they can.
    pub fn set_editability(&mut self, editability: Editability) {
        if editability.editable().is_none() {
            self.edits.discard_all();
        }
        self.editability = editability;
    }

    /// The changes staged on the rows.
    pub fn edits(&self) -> &PendingEdits {
        &self.edits
    }

    /// What is staged for the row shown at `position`.
    pub fn row_state(&self, position: usize) -> RowState {
        self.row_id(position)
            .map_or(RowState::Unchanged, |row| self.edits.row_state(row))
    }

    /// What `cell` shows instead of its fetched value, if changes are staged on it.
    pub fn staged(&self, cell: Cell) -> Option<StagedCell> {
        let row = self.row_id(cell.row)?;
        match self.edits.value(row, cell.column) {
            Some(value) => Some(StagedCell::Value(value.clone())),
            None if matches!(row, RowId::New(_)) => Some(StagedCell::Default),
            None => None,
        }
    }

    /// Whether a new value can be given for `cell`: the result can be edited, the column comes
    /// from the table and can be written, and the row is not deleted.
    pub fn can_edit(&self, cell: Cell) -> bool {
        let Some(editable) = self.editability.editable() else {
            return false;
        };
        editable.mapping.is_editable(cell.column)
            && self.row_id(cell.row).is_some()
            && self.row_state(cell.row) != RowState::Deleted
    }

    /// The text a cell editor starts with: the staged value, else the fetched value in its
    /// complete text form; empty for `NULL` and defaults.
    pub fn edit_text(&self, cell: Cell, time_zone: &TimeZone) -> String {
        match self.staged(cell) {
            Some(StagedCell::Value(NewValue::Text(text))) => text,
            Some(StagedCell::Value(NewValue::Null) | StagedCell::Default) => String::new(),
            None => self
                .value(cell)
                .filter(|value| !value.is_null())
                .map(|value| value.to_text(time_zone))
                .unwrap_or_default(),
        }
    }

    /// Stages `value` for `cell`, if it can be edited. A value equal to the fetched one drops
    /// the cell's change. Returns whether anything changed.
    pub fn stage(&mut self, cell: Cell, value: NewValue, time_zone: &TimeZone) -> bool {
        if !self.can_edit(cell) {
            return false;
        }
        let Some(row) = self.row_id(cell.row) else {
            return false;
        };
        let original = self.value(cell).cloned();
        let changed = self
            .edits
            .set(row, cell.column, value, original.as_ref(), time_zone);
        if changed {
            self.failure = None;
        }
        changed
    }

    /// Adds a new row after the others and returns where it is shown, if the rows can be
    /// edited.
    pub fn add_row(&mut self) -> Option<usize> {
        self.editability.editable()?;
        let RowId::New(index) = self.edits.add_row() else {
            return None;
        };
        self.failure = None;
        Some(self.shown_fetched() + index)
    }

    /// The rows shown at `positions`.
    fn rows_at(&self, positions: impl IntoIterator<Item = usize>) -> Vec<RowId> {
        positions
            .into_iter()
            .filter_map(|position| self.row_id(position))
            .collect()
    }

    /// Deletes the rows shown at `positions`: fetched rows are marked deleted and new rows are
    /// removed. Returns whether anything changed.
    pub fn delete_rows(&mut self, positions: impl IntoIterator<Item = usize>) -> bool {
        if self.editability.editable().is_none() {
            return false;
        }
        let rows = self.rows_at(positions);
        let changed = self.edits.delete(rows);
        if changed {
            self.failure = None;
            self.clamp_selection();
        }
        changed
    }

    /// Drops the changes staged on the rows shown at `positions`. Returns whether anything
    /// changed.
    pub fn discard_rows(&mut self, positions: impl IntoIterator<Item = usize>) -> bool {
        let rows = self.rows_at(positions);
        let changed = self.edits.discard(rows);
        if changed {
            self.failure = None;
            self.clamp_selection();
        }
        changed
    }

    /// Drops every staged change. Returns whether there was any.
    pub fn discard_all(&mut self) -> bool {
        let had = !self.edits.is_empty();
        self.edits.discard_all();
        self.failure = None;
        self.clamp_selection();
        had
    }

    fn clamp_selection(&mut self) {
        let (rows, columns) = (self.shown(), self.columns().len());
        self.selection = self.selection.clamped(rows, columns);
    }

    /// The statements that apply the staged changes, with timestamps in `time_zone`; `None`
    /// when the rows can't be edited or nothing would run.
    pub fn plan(&self, time_zone: &TimeZone) -> Option<EditPlan> {
        let editable = self.editability.editable()?;
        let plan = EditPlan::new(
            &editable.mapping,
            &self.rows,
            &self.edits,
            &editable.keywords,
            time_zone,
        );
        (!plan.is_empty()).then_some(plan)
    }

    /// The row the last attempt to apply the changes failed on, and why.
    pub fn failure(&self) -> Option<&ApplyFailure> {
        self.failure.as_ref()
    }

    /// Records why applying the changes failed. The changes stay staged.
    pub fn set_failure(&mut self, failure: ApplyFailure) {
        self.failure = Some(failure);
    }

    /// Takes in the changes `plan` applied: updated rows show the values the table now has,
    /// new rows become rows of the result after the others, and deleted rows go. Every staged
    /// change is dropped.
    pub fn applied(&mut self, plan: &EditPlan, applied: Applied) {
        let mapping = self
            .editability
            .editable()
            .map(|editable| editable.mapping.clone());
        let returning = plan.returning();
        // The result columns each returned value shows in: a column shown twice gets it twice.
        let targets: Vec<Vec<usize>> = returning
            .iter()
            .map(|&column| match &mapping {
                Some(mapping) => mapping.same_column(column),
                None => vec![column],
            })
            .collect();
        let width = self.columns().len();
        let mut removed = Vec::new();
        let mut inserted = Vec::new();
        for (statement, row) in plan.statements().iter().zip(applied.rows) {
            match (statement.kind, statement.row, row) {
                (ChangeKind::Delete, RowId::Fetched(index), _) => removed.push(index),
                (ChangeKind::Update, RowId::Fetched(index), Some(values)) => {
                    for (value, columns) in values.into_iter().zip(&targets) {
                        for &column in columns {
                            self.rows.set_value(index, column, value.clone());
                        }
                    }
                }
                (ChangeKind::Insert, _, Some(values)) => {
                    let mut row = vec![Value::Null; width];
                    for (value, columns) in values.into_iter().zip(&targets) {
                        for &column in columns {
                            if let Some(cell) = row.get_mut(column) {
                                *cell = value.clone();
                            }
                        }
                    }
                    inserted.push(row);
                }
                _ => {}
            }
        }
        removed.sort_unstable();
        removed.dedup();
        if !removed.is_empty() {
            let gone: std::collections::BTreeSet<usize> = removed.iter().copied().collect();
            self.rows.remove_rows(|index| gone.contains(&index));
            self.order = self.order.without_rows(&removed);
        }
        self.rows.push(inserted);
        self.edits.discard_all();
        self.failure = None;
        // Sorting and filtering take in the changed rows.
        self.generation += 1;
        if self.sort.is_none() && self.filter.is_none() {
            self.order_generation = self.generation;
        }
        self.clamp_selection();
    }

    /// Copies the selection in `format`, as a job to run in the background: a selection can be
    /// millions of rows. `None` when nothing is shown.
    pub fn copy_job(&self, format: CopyFormat) -> Option<CopyJob> {
        let (rows, columns) = self.selection.bounds(self.shown(), self.columns().len())?;
        let positions: Vec<usize> = rows
            .filter_map(|position| self.order.row(position, self.rows.len()))
            .collect();
        Some(CopyJob {
            format,
            rows: self.rows.clone(),
            positions,
            columns: columns.collect(),
        })
    }
}

/// Sorting and filtering a snapshot of a result's rows, away from the UI thread.
#[derive(Debug)]
pub struct OrderJob {
    generation: u64,
    rows: RowBuffer,
    sort: Option<SortKey>,
    filter: Option<RowFilter>,
    abandoned: Arc<AtomicBool>,
}

impl OrderJob {
    /// Works out the order. Stops early, with no order, if the result's sort or filter changed
    /// meanwhile.
    pub fn run(self, time_zone: &TimeZone) -> OrderDone {
        let order = order_rows(
            &self.rows,
            self.sort,
            self.filter.as_ref(),
            time_zone,
            &self.abandoned,
        );
        OrderDone {
            generation: self.generation,
            rows: self.rows.len(),
            order,
        }
    }
}

/// What an [`OrderJob`] worked out.
#[derive(Debug)]
pub struct OrderDone {
    generation: u64,
    rows: usize,
    order: Option<RowOrder>,
}

/// Copying a selection, away from the UI thread.
#[derive(Debug)]
pub struct CopyJob {
    format: CopyFormat,
    rows: RowBuffer,
    /// The buffer indexes of the selected rows, in the order they are shown.
    positions: Vec<usize>,
    columns: Vec<usize>,
}

impl CopyJob {
    /// The selected cells as text.
    pub fn run(&self, time_zone: &TimeZone) -> String {
        let names: Vec<&str> = self
            .columns
            .iter()
            .map(|&column| {
                self.rows
                    .columns()
                    .get(column)
                    .map_or("", |c| c.name.as_str())
            })
            .collect();
        let rows = self.positions.iter().filter_map(|&row| {
            let row = self.rows.row(row)?;
            Some(
                self.columns
                    .iter()
                    .filter_map(move |&column| row.value(column)),
            )
        });
        copy_text(self.format, &names, rows, time_zone)
    }

    /// How many cells are copied.
    pub fn cells(&self) -> usize {
        self.positions.len() * self.columns.len()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::results::selection::Motion;

    fn columns(names: &[&str]) -> Arc<[Column]> {
        names
            .iter()
            .map(|name| Column {
                name: (*name).to_owned(),
                type_oid: 23,
                type_name: "int4".into(),
                table_oid: None,
                column_id: None,
                enum_labels: None,
            })
            .collect()
    }

    fn rows(range: std::ops::Range<i32>) -> Vec<Row> {
        range
            .map(|i| vec![Value::Int4(i), Value::Text(format!("r{i}"))])
            .collect()
    }

    fn set(limit: usize) -> ResultSet {
        ResultSet::new(0, columns(&["id", "name"]), limit)
    }

    fn ids(set: &ResultSet) -> Vec<i32> {
        (0..set.shown())
            .map(|i| match set.value(Cell::new(i, 0)) {
                Some(Value::Int4(id)) => *id,
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    fn order_now(set: &mut ResultSet) {
        while let Some(job) = set.order_job() {
            set.finish_order(job.run(&TimeZone::UTC));
        }
    }

    /// A set of rows `0..count` of `public.t (id int PRIMARY KEY, name text)`, editable.
    fn editable(count: i32) -> ResultSet {
        editable_rows(rows(0..count))
    }

    /// A set of `rows` of `public.t (id int PRIMARY KEY, name text)`, editable.
    pub(crate) fn editable_rows(rows: Vec<Row>) -> ResultSet {
        editable_rows_with(None, rows)
    }

    /// A set of `rows` of `public.t (id int PRIMARY KEY, name ...)`, editable, where `name` is
    /// of an enum type with `labels` when they are given.
    pub(crate) fn editable_rows_with(labels: Option<Vec<String>>, rows: Vec<Row>) -> ResultSet {
        use sextant_core::edit::{EditTarget, Mapping, RelationKind, UniqueKey};
        use sextant_core::schema::{Column as TableColumn, Oid};

        let column = |name: &str, position: i16| Column {
            name: name.into(),
            type_oid: 23,
            type_name: "int4".into(),
            table_oid: Some(7),
            column_id: Some(position),
            enum_labels: (position == 2).then(|| labels.clone()).flatten(),
        };
        let table_column = |name: &str, position: i16| TableColumn {
            position,
            name: name.into(),
            data_type: "integer".into(),
            type_oid: Oid(23),
            nullable: position != 1,
            default: None,
            identity: None,
            generated: None,
            collation: None,
            comment: None,
        };
        let columns: Arc<[Column]> = vec![column("id", 1), column("name", 2)].into();
        let target = EditTarget {
            oid: Oid(7),
            schema: "public".into(),
            name: "t".into(),
            kind: RelationKind::Table,
            columns: vec![table_column("id", 1), table_column("name", 2)],
            keys: vec![UniqueKey {
                name: "t_pkey".into(),
                primary: true,
                columns: vec![1],
            }],
        };
        let mapping = Mapping::new(&columns, Some(target)).unwrap();
        let mut set = ResultSet::new(0, columns, 100);
        set.set_editability(Editability::Editable(std::rc::Rc::new(
            super::super::editing::Editable {
                mapping,
                keywords: Default::default(),
            },
        )));
        set.push(rows);
        set
    }

    #[test]
    fn applied_changes_show_in_a_sorted_result() {
        let utc = TimeZone::UTC;
        let mut set = editable(5);
        set.cycle_sort(0);
        set.cycle_sort(0);
        order_now(&mut set);
        assert_eq!(ids(&set), [4, 3, 2, 1, 0]);
        let new = set.add_row().unwrap();
        assert_eq!(new, 5);
        assert_eq!(
            set.positions_of(&[
                RowId::Fetched(0),
                RowId::Fetched(4),
                RowId::New(0),
                RowId::Fetched(99),
                RowId::New(1)
            ]),
            [Some(4), Some(0), Some(5), None, None]
        );
        assert_eq!(set.staged(Cell::new(5, 1)), Some(StagedCell::Default));
        assert!(set.stage(Cell::new(5, 0), NewValue::Text("9".into()), &utc));
        assert!(set.stage(Cell::new(0, 1), NewValue::Text("four".into()), &utc));
        assert!(set.delete_rows([2]));
        assert_eq!(set.edit_text(Cell::new(0, 1), &utc), "four");
        assert_eq!(set.edit_text(Cell::new(1, 1), &utc), "r3");

        let plan = set.plan(&utc).unwrap();
        let kinds: Vec<_> = plan.statements().iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            [ChangeKind::Delete, ChangeKind::Update, ChangeKind::Insert]
        );
        set.applied(
            &plan,
            Applied {
                rows: vec![
                    None,
                    Some(vec![Value::Int4(4), Value::Text("four".into())]),
                    Some(vec![Value::Int4(9), Value::Null]),
                ],
                committed: true,
            },
        );
        assert!(set.edits().is_empty());
        assert_eq!(set.fetched(), 5);
        // The deleted row is gone at once; the sort takes in the new row.
        assert_eq!(set.shown(), 4);
        order_now(&mut set);
        assert_eq!(ids(&set), [9, 4, 3, 1, 0]);
        assert_eq!(
            set.value(Cell::new(1, 1)),
            Some(&Value::Text("four".into()))
        );
        assert_eq!(set.value(Cell::new(0, 1)), Some(&Value::Null));
    }

    #[test]
    fn rows_that_cant_be_edited_stage_nothing() {
        let utc = TimeZone::UTC;
        let mut set = set(10);
        set.push(rows(0..2));
        assert!(!set.stage(Cell::new(0, 0), NewValue::Null, &utc));
        assert_eq!(set.add_row(), None);
        assert!(!set.delete_rows([0]));
        assert!(set.plan(&utc).is_none());

        let mut set = editable(2);
        assert!(set.stage(Cell::new(0, 1), NewValue::Null, &utc));
        set.set_failure(ApplyFailure {
            row: Some(RowId::Fetched(0)),
            message: "no".into(),
        });
        assert!(set.failure().is_some());
        // A result that becomes read-only drops its changes.
        set.set_editability(Editability::Checking);
        assert!(set.edits().is_empty());
        assert!(!set.discard_all());
    }

    #[test]
    fn rows_stream_in_until_the_limit_then_pause() {
        let mut set = set(5);
        assert_eq!(set.statement(), 0);
        assert_eq!(set.fetch_state(), FetchState::Streaming);
        set.push(rows(0..3));
        assert_eq!(set.fetched(), 3);
        assert_eq!(set.held(), 0);
        assert!(!set.is_paused());
        set.push(rows(3..8));
        assert_eq!(set.fetched(), 5, "memory stays bounded by the limit");
        assert_eq!(set.held(), 3);
        assert!(set.is_paused());
        set.push(rows(8..10));
        assert_eq!(set.fetched(), 5);
        assert_eq!(set.held(), 5);

        // Fetching more shows what was held back, then keeps going.
        assert!(!set.fetch_more(2), "three more rows still don't fit");
        assert_eq!(set.fetched(), 7);
        assert_eq!(set.held(), 3);
        assert_eq!(set.limit(), 7);
        assert!(set.fetch_more(10));
        assert_eq!(set.fetched(), 10);
        assert_eq!(set.held(), 0);
        assert_eq!(ids(&set), (0..10).collect::<Vec<_>>());
        set.push(rows(10..11));
        set.finish(FetchState::Complete {
            duration: Duration::from_millis(3),
        });
        assert_eq!(set.fetched(), 11);
        assert_eq!(
            set.fetch_state(),
            FetchState::Complete {
                duration: Duration::from_millis(3)
            }
        );
        // A finished result takes no more rows and can't fetch more.
        set.push(rows(11..12));
        assert!(!set.fetch_more(5));
        set.finish(FetchState::Failed);
        assert_eq!(set.fetched(), 11);
        assert!(!set.fetch_state().is_open());
    }

    #[test]
    fn canceling_while_paused_drops_the_held_rows() {
        let mut set = set(2);
        set.push(rows(0..4));
        assert!(set.is_paused());
        set.finish(FetchState::Canceled);
        assert_eq!(set.fetch_state(), FetchState::Canceled);
        assert_eq!(set.fetched(), 2);
        assert!(!FetchState::Canceled.is_open());
        assert!(FetchState::Paused.is_open());
    }

    #[test]
    fn a_limit_of_zero_still_shows_a_row() {
        let mut set = set(0);
        assert_eq!(set.limit(), 1);
        set.push(rows(0..2));
        assert_eq!(set.fetched(), 1);
    }

    #[test]
    fn sorting_and_filtering_reorder_the_shown_rows() {
        let mut set = set(100);
        set.push(rows(0..12));
        assert!(!set.is_ordering());
        assert!(set.order_job().is_none(), "nothing to do without a sort");

        set.cycle_sort(0);
        assert_eq!(
            set.sort(),
            Some(SortKey {
                column: 0,
                direction: SortDirection::Ascending
            })
        );
        assert!(set.is_ordering());
        order_now(&mut set);
        assert!(!set.is_ordering());
        assert_eq!(ids(&set), (0..12).collect::<Vec<_>>());

        set.cycle_sort(0);
        order_now(&mut set);
        assert_eq!(ids(&set), (0..12).rev().collect::<Vec<_>>());

        set.set_filter("r1");
        assert_eq!(set.filter(), Some("r1"));
        order_now(&mut set);
        assert_eq!(ids(&set), [11, 10, 1]);

        // Rows that arrive later are sorted and filtered too.
        set.push(rows(12..15));
        assert!(set.is_ordering());
        order_now(&mut set);
        assert_eq!(ids(&set), [14, 13, 12, 11, 10, 1]);

        set.cycle_sort(0);
        assert_eq!(set.sort(), None);
        order_now(&mut set);
        assert_eq!(ids(&set), [1, 10, 11, 12, 13, 14]);

        set.set_filter("  ");
        assert!(
            !set.is_ordering(),
            "no sort or filter: the natural order, at once"
        );
        assert_eq!(set.shown(), 15);
        set.cycle_sort(1);
        assert_eq!(set.sort().map(|sort| sort.column), Some(1));
    }

    #[test]
    fn work_for_an_old_sort_is_abandoned_and_ignored() {
        let mut set = set(100);
        set.push(rows(0..5));
        set.set_sort(Some(SortKey {
            column: 0,
            direction: SortDirection::Descending,
        }));
        let old = set.order_job().unwrap();
        assert!(set.order_job().is_none(), "one job at a time");
        set.set_sort(Some(SortKey {
            column: 0,
            direction: SortDirection::Ascending,
        }));
        let done = old.run(&TimeZone::UTC);
        assert!(done.order.is_none(), "the old job was told to stop");
        set.finish_order(done);
        assert!(set.is_ordering());
        order_now(&mut set);
        assert_eq!(ids(&set), [0, 1, 2, 3, 4]);
    }

    #[test]
    fn filtering_keeps_the_selection_inside_the_rows_left() {
        let mut set = set(100);
        set.push(rows(0..20));
        set.selection_mut().apply(Motion::Bottom, false, 20, 2);
        assert_eq!(set.selection().cursor(), Cell::new(19, 0));
        set.set_filter("r1");
        order_now(&mut set);
        assert_eq!(set.shown(), 11);
        assert_eq!(set.selection().cursor(), Cell::new(10, 0));
    }

    #[test]
    fn copying_takes_the_selected_cells_in_shown_order() {
        let mut set = set(100);
        set.push(rows(0..4));
        set.cycle_sort(0);
        set.cycle_sort(0);
        order_now(&mut set);
        // Rows 3, 2 and 1 in the second column.
        set.selection_mut().click(Cell::new(0, 1), false);
        set.selection_mut().click(Cell::new(2, 1), true);
        let job = set.copy_job(CopyFormat::TsvWithHeader).unwrap();
        assert_eq!(job.cells(), 3);
        assert_eq!(job.run(&TimeZone::UTC), "name\nr3\nr2\nr1");

        set.selection_mut().select_all();
        let job = set.copy_job(CopyFormat::Csv).unwrap();
        assert_eq!(job.run(&TimeZone::UTC), "id,name\n3,r3\n2,r2\n1,r1\n0,r0");

        let empty = ResultSet::new(1, columns(&["x"]), 10);
        assert!(empty.copy_job(CopyFormat::Tsv).is_none());
    }

    #[test]
    fn exports_take_the_rows_shown_in_shown_order() {
        let mut set = set(100);
        set.push(rows(0..12));
        let (buffer, positions) = set.shown_rows();
        assert_eq!(buffer.len(), 12);
        assert_eq!(positions, (0..12).collect::<Vec<_>>());
        set.cycle_sort(0);
        set.cycle_sort(0);
        set.set_filter("r1");
        order_now(&mut set);
        let (_, positions) = set.shown_rows();
        assert_eq!(positions, [11, 10, 1]);
    }
}
