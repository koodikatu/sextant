//! The columnar row buffer.

use std::sync::Arc;

use crate::query::{Column, Row};
use crate::value::Value;

/// The fetched rows of one result, stored by column in chunks.
///
/// Rows arrive in batches; each batch becomes one chunk that holds a vector per column, so a
/// column's values sit together and appending never moves what is already stored. Chunks are
/// shared: cloning a buffer is cheap (it copies one pointer per chunk), which lets sorting and
/// filtering work on a snapshot in the background while more rows arrive.
#[derive(Clone, Debug)]
pub struct RowBuffer {
    columns: Arc<[Column]>,
    chunks: Vec<Arc<Chunk>>,
    /// The index of the first row of each chunk.
    starts: Vec<usize>,
    len: usize,
}

/// One batch of rows: a vector of values per column.
#[derive(Clone, Debug)]
struct Chunk {
    columns: Box<[Box<[Value]>]>,
    len: usize,
}

impl RowBuffer {
    /// An empty buffer for rows with `columns`.
    pub fn new(columns: Arc<[Column]>) -> RowBuffer {
        RowBuffer {
            columns,
            chunks: Vec::new(),
            starts: Vec::new(),
            len: 0,
        }
    }

    /// The columns of the result.
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// The columns, shared.
    pub fn shared_columns(&self) -> Arc<[Column]> {
        self.columns.clone()
    }

    /// How many rows the buffer holds.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the buffer holds no rows.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Appends `rows` as one chunk. A row with fewer values than there are columns is padded
    /// with `NULL`; extra values are dropped. The query engine never sends either.
    pub fn push(&mut self, rows: Vec<Row>) {
        if rows.is_empty() {
            return;
        }
        let count = rows.len();
        let mut columns: Vec<Vec<Value>> = (0..self.columns.len())
            .map(|_| Vec::with_capacity(count))
            .collect();
        for row in rows {
            let mut values = row.into_iter();
            for column in &mut columns {
                column.push(values.next().unwrap_or(Value::Null));
            }
        }
        self.starts.push(self.len);
        self.chunks.push(Arc::new(Chunk {
            columns: columns.into_iter().map(Vec::into_boxed_slice).collect(),
            len: count,
        }));
        self.len += count;
    }

    /// Row `index`, or `None` past the end. Finding a row costs a binary search over the
    /// chunks; read all of a row's values through the one [`RowRef`].
    pub fn row(&self, index: usize) -> Option<RowRef<'_>> {
        if index >= self.len {
            return None;
        }
        let chunk = self.starts.partition_point(|&start| start <= index) - 1;
        Some(RowRef {
            chunk: &self.chunks[chunk],
            offset: index - self.starts[chunk],
        })
    }

    /// The value in row `row` and column `column`, or `None` outside the buffer.
    pub fn value(&self, row: usize, column: usize) -> Option<&Value> {
        self.row(row)?.value(column)
    }

    /// Every value of `column`, in row order.
    pub fn column_values(&self, column: usize) -> impl Iterator<Item = &Value> + '_ {
        self.chunks
            .iter()
            .filter_map(move |chunk| chunk.columns.get(column))
            .flat_map(|values| values.iter())
    }

    /// Every row, in order.
    pub fn rows(&self) -> impl Iterator<Item = RowRef<'_>> + '_ {
        self.chunks
            .iter()
            .flat_map(|chunk| (0..chunk.len).map(move |offset| RowRef { chunk, offset }))
    }

    /// Replaces the value in row `row` and column `column`. Returns whether the cell exists.
    ///
    /// Snapshots taken before keep the old value: the row's chunk is copied if a snapshot
    /// shares it.
    pub fn set_value(&mut self, row: usize, column: usize, value: Value) -> bool {
        if row >= self.len || column >= self.columns.len() {
            return false;
        }
        let chunk = self.starts.partition_point(|&start| start <= row) - 1;
        let offset = row - self.starts[chunk];
        let chunk = Arc::make_mut(&mut self.chunks[chunk]);
        match chunk
            .columns
            .get_mut(column)
            .and_then(|values| values.get_mut(offset))
        {
            Some(cell) => {
                *cell = value;
                true
            }
            None => false,
        }
    }

    /// Removes the rows whose indexes `remove` returns true for; the rows after them move up.
    /// Rebuilds the buffer, keeping its rows' order. Returns how many rows were removed.
    pub fn remove_rows(&mut self, mut remove: impl FnMut(usize) -> bool) -> usize {
        let kept: Vec<Row> = self
            .rows()
            .enumerate()
            .filter(|(index, _)| !remove(*index))
            .map(|(_, row)| {
                (0..self.columns.len())
                    .map(|column| row.value(column).cloned().unwrap_or(Value::Null))
                    .collect()
            })
            .collect();
        let removed = self.len - kept.len();
        if removed > 0 {
            let mut rebuilt = RowBuffer::new(self.columns.clone());
            rebuilt.push(kept);
            *self = rebuilt;
        }
        removed
    }
}

/// One row of a [`RowBuffer`].
#[derive(Clone, Copy, Debug)]
pub struct RowRef<'a> {
    chunk: &'a Chunk,
    offset: usize,
}

impl<'a> RowRef<'a> {
    /// The value in `column`, or `None` past the last column.
    pub fn value(&self, column: usize) -> Option<&'a Value> {
        self.chunk.columns.get(column)?.get(self.offset)
    }

    /// The row's values, in column order.
    pub fn values(self) -> impl Iterator<Item = &'a Value> + 'a {
        let offset = self.offset;
        self.chunk
            .columns
            .iter()
            .filter_map(move |values| values.get(offset))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn columns(count: usize) -> Arc<[Column]> {
        (0..count)
            .map(|i| Column {
                name: format!("c{i}"),
                type_oid: 23,
                type_name: "int4".into(),
                table_oid: None,
                column_id: None,
                enum_labels: None,
            })
            .collect()
    }

    fn rows(range: std::ops::Range<i32>, width: usize) -> Vec<Row> {
        range
            .map(|i| (0..width).map(|c| Value::Int4(i * 10 + c as i32)).collect())
            .collect()
    }

    #[test]
    fn rows_are_read_back_across_chunks() {
        let mut buffer = RowBuffer::new(columns(2));
        assert!(buffer.is_empty());
        assert!(buffer.row(0).is_none());
        buffer.push(rows(0..3, 2));
        buffer.push(Vec::new());
        buffer.push(rows(3..4, 2));
        buffer.push(rows(4..10, 2));
        assert_eq!(buffer.len(), 10);
        assert!(!buffer.is_empty());
        assert_eq!(buffer.columns().len(), 2);
        assert_eq!(buffer.shared_columns().len(), 2);

        for i in 0..10 {
            assert_eq!(buffer.value(i, 0), Some(&Value::Int4(i as i32 * 10)));
            assert_eq!(buffer.value(i, 1), Some(&Value::Int4(i as i32 * 10 + 1)));
        }
        assert_eq!(buffer.value(10, 0), None);
        assert_eq!(buffer.value(3, 2), None);
        let row: Vec<_> = buffer.row(4).unwrap().values().cloned().collect();
        assert_eq!(row, [Value::Int4(40), Value::Int4(41)]);
        let column: Vec<_> = buffer.column_values(1).cloned().collect();
        assert_eq!(column.len(), 10);
        assert_eq!(column[9], Value::Int4(91));
        assert_eq!(buffer.rows().count(), 10);
    }

    #[test]
    fn short_rows_are_padded_and_long_rows_cut() {
        let mut buffer = RowBuffer::new(columns(2));
        buffer.push(vec![
            vec![Value::Int4(1)],
            vec![Value::Int4(2), Value::Int4(3), Value::Int4(4)],
        ]);
        assert_eq!(buffer.value(0, 1), Some(&Value::Null));
        assert_eq!(buffer.value(1, 1), Some(&Value::Int4(3)));
        assert_eq!(buffer.value(1, 2), None);
    }

    #[test]
    fn a_clone_is_a_snapshot_that_new_rows_do_not_change() {
        let mut buffer = RowBuffer::new(columns(1));
        buffer.push(rows(0..2, 1));
        let snapshot = buffer.clone();
        buffer.push(rows(2..5, 1));
        assert_eq!(snapshot.len(), 2);
        assert_eq!(buffer.len(), 5);
        assert_eq!(snapshot.value(1, 0), buffer.value(1, 0));
    }

    #[test]
    fn values_are_replaced_without_changing_snapshots() {
        let mut buffer = RowBuffer::new(columns(2));
        buffer.push(rows(0..2, 2));
        buffer.push(rows(2..4, 2));
        let snapshot = buffer.clone();
        assert!(buffer.set_value(3, 1, Value::Null));
        assert_eq!(buffer.value(3, 1), Some(&Value::Null));
        assert_eq!(snapshot.value(3, 1), Some(&Value::Int4(31)));
        assert_eq!(buffer.value(3, 0), Some(&Value::Int4(30)));
        assert!(!buffer.set_value(4, 0, Value::Null), "past the last row");
        assert!(!buffer.set_value(0, 2, Value::Null), "past the last column");
    }

    #[test]
    fn removing_rows_moves_the_rest_up() {
        let mut buffer = RowBuffer::new(columns(1));
        buffer.push(rows(0..3, 1));
        buffer.push(rows(3..6, 1));
        assert_eq!(buffer.remove_rows(|index| index == 99), 0);
        assert_eq!(buffer.remove_rows(|index| index % 2 == 1), 3);
        let left: Vec<_> = buffer.column_values(0).cloned().collect();
        assert_eq!(left, [Value::Int4(0), Value::Int4(20), Value::Int4(40)]);
        assert_eq!(buffer.remove_rows(|_| true), 3);
        assert!(buffer.is_empty());
        assert_eq!(buffer.columns().len(), 1);
    }

    #[test]
    fn results_without_columns_still_count_rows() {
        let mut buffer = RowBuffer::new(columns(0));
        buffer.push(vec![Vec::new(), Vec::new()]);
        assert_eq!(buffer.len(), 2);
        assert_eq!(buffer.row(1).unwrap().values().count(), 0);
        assert_eq!(buffer.value(0, 0), None);
        assert_eq!(buffer.rows().count(), 2);
    }

    proptest! {
        #[test]
        fn any_batching_reads_back_the_same_rows(batches in proptest::collection::vec(0usize..20, 0..12)) {
            let mut buffer = RowBuffer::new(columns(3));
            let mut expected = Vec::new();
            let mut next = 0;
            for size in batches {
                let batch = rows(next..next + size as i32, 3);
                next += size as i32;
                expected.extend(batch.clone());
                buffer.push(batch);
            }
            prop_assert_eq!(buffer.len(), expected.len());
            for (i, row) in expected.iter().enumerate() {
                let stored: Vec<_> = buffer.row(i).unwrap().values().cloned().collect();
                prop_assert_eq!(&stored, row);
            }
            let walked: Vec<Vec<Value>> = buffer.rows().map(|r| r.values().cloned().collect()).collect();
            prop_assert_eq!(walked, expected);
        }
    }
}
