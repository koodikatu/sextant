//! One result of a script, as the grid shows it: its fetched rows, how far fetching got, the
//! order rows are shown in, and what is selected. A plain struct, so all of it is tested
//! without a window.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sextant_core::query::{Column, Row};
use sextant_core::results::{
    CopyFormat, RowBuffer, RowFilter, RowOrder, RowRef, SortDirection, SortKey, copy_text,
    order_rows,
};
use sextant_core::value::{TimeZone, Value};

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

    /// How many rows are shown, after filtering.
    pub fn shown(&self) -> usize {
        self.order.len(self.rows.len())
    }

    /// The row shown at `position`.
    pub fn shown_row(&self, position: usize) -> Option<RowRef<'_>> {
        self.rows.row(self.order.row(position, self.rows.len())?)
    }

    /// The rows shown, as a snapshot to export away from the UI thread: the fetched rows, and
    /// the buffer indexes of the rows shown, in the order shown.
    pub fn shown_rows(&self) -> (RowBuffer, Vec<usize>) {
        let positions = (0..self.shown())
            .filter_map(|position| self.order.row(position, self.rows.len()))
            .collect();
        (self.rows.clone(), positions)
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
mod tests {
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

    #[test]
    fn rows_stream_in_until_the_limit_then_pause() {
        let mut set = set(5);
        assert_eq!(set.statement(), 0);
        assert_eq!(set.fetch_state(), FetchState::Streaming);
        set.push(rows(0..3));
        assert_eq!(set.fetched(), 3);
        assert!(!set.is_paused());
        set.push(rows(3..8));
        assert_eq!(set.fetched(), 5, "memory stays bounded by the limit");
        assert!(set.is_paused());
        set.push(rows(8..10));
        assert_eq!(set.fetched(), 5);

        // Fetching more shows what was held back, then keeps going.
        assert!(!set.fetch_more(2), "three more rows still don't fit");
        assert_eq!(set.fetched(), 7);
        assert_eq!(set.limit(), 7);
        assert!(set.fetch_more(10));
        assert_eq!(set.fetched(), 10);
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
