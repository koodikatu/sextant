//! Inline row editing: which table a result's rows come from, and the changes staged on them
//! before they are applied.
//!
//! A result can be edited when its columns come straight from one table that has a primary key,
//! or a unique key over `NOT NULL` columns, and the result shows every column of that key: the
//! key is what finds each row again. [`EditTarget`] describes the table as the catalogs have it;
//! [`Mapping`] ties a result's columns to it, or says why it can't ([`NotEditable`]).
//!
//! [`PendingEdits`] holds the staged changes: new cell values, new rows and deleted rows. Nothing
//! here runs SQL: `sextant-pg` turns the changes into statements and applies them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::query::Column;
use crate::schema::{Column as TableColumn, Identity, Oid};
use crate::value::{TimeZone, Value};

/// What kind of relation a result's columns come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RelationKind {
    /// An ordinary table.
    Table,
    /// A partitioned table: rows are written through it to its partitions.
    PartitionedTable,
    /// A view.
    View,
    /// A materialized view.
    MaterializedView,
    /// A foreign table.
    ForeignTable,
    /// Anything else, such as a composite type's relation.
    Other,
}

impl RelationKind {
    /// Whether rows of this kind of relation can be edited: tables and partitioned tables.
    pub fn is_table(self) -> bool {
        matches!(self, RelationKind::Table | RelationKind::PartitionedTable)
    }
}

/// A unique key of a table: its primary key, or a unique index on plain columns without a
/// condition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UniqueKey {
    /// The name of the key's index.
    pub name: String,
    /// Whether it is the primary key.
    pub primary: bool,
    /// The key's columns, by their position in the table ([`TableColumn::position`]).
    pub columns: Vec<i16>,
}

/// The table behind a result, as editing needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditTarget {
    /// The table's OID.
    pub oid: Oid,
    /// The schema it is in.
    pub schema: String,
    /// Its name.
    pub name: String,
    /// What kind of relation it is.
    pub kind: RelationKind,
    /// Its columns, in order.
    pub columns: Vec<TableColumn>,
    /// Its unique keys: the primary key first, then unique indexes with the fewest columns.
    pub keys: Vec<UniqueKey>,
}

impl EditTarget {
    /// The table's name with its schema, for messages: `schema.name`, unquoted.
    pub fn display_name(&self) -> String {
        format!("{}.{}", self.schema, self.name)
    }

    /// The column at `position` in the table.
    pub fn column(&self, position: i16) -> Option<&TableColumn> {
        self.columns
            .iter()
            .find(|column| column.position == position)
    }

    /// Whether every column of `key` exists and is `NOT NULL`, so the key finds exactly one row.
    fn identifies_rows(&self, key: &UniqueKey) -> bool {
        !key.columns.is_empty()
            && key
                .columns
                .iter()
                .all(|&position| self.column(position).is_some_and(|c| !c.nullable))
    }
}

/// Why a result can't be edited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotEditable {
    /// No column of the result comes straight from a table: every one is computed.
    NoTable,
    /// The columns come from more than one table, as in a join.
    SeveralTables,
    /// The table no longer exists.
    TableGone,
    /// The columns come from a relation that is not a table, such as a view.
    NotATable {
        /// The relation, as `schema.name`.
        table: String,
        /// What it is.
        kind: RelationKind,
    },
    /// The table has no primary key and no unique key on `NOT NULL` columns, so a row can't
    /// be found again for sure.
    NoKey {
        /// The table, as `schema.name`.
        table: String,
    },
    /// The result doesn't show every column of the table's key.
    KeyNotShown {
        /// The table, as `schema.name`.
        table: String,
        /// The key's columns, by name.
        columns: Vec<String>,
    },
}

/// The one table the columns of a result come from: its OID. Fails when no column comes
/// straight from a table, or when they come from more than one.
pub fn source_table(columns: &[Column]) -> Result<u32, NotEditable> {
    let mut tables = columns
        .iter()
        .filter_map(|column| column.table_oid)
        .filter(|&oid| oid != 0);
    let first = tables.next().ok_or(NotEditable::NoTable)?;
    if tables.any(|oid| oid != first) {
        return Err(NotEditable::SeveralTables);
    }
    Ok(first)
}

/// How a result's columns map onto the table they come from, and the key that finds its rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mapping {
    target: Arc<EditTarget>,
    /// The index of the key used, in [`EditTarget::keys`].
    key: usize,
    /// For each result column, the index of the table column it shows, in
    /// [`EditTarget::columns`].
    columns: Vec<Option<usize>>,
    /// For each result column, whether a new value can be given for it.
    editable: Vec<bool>,
    /// The result column that shows each column of the key, in key order.
    key_columns: Vec<usize>,
}

impl Mapping {
    /// Maps a result with `columns` onto `target`, the table [`source_table`] named, as loaded
    /// from the catalogs: `None` when it no longer exists.
    ///
    /// The key is the primary key when the result shows all its columns, otherwise the first
    /// unique key on `NOT NULL` columns it shows. A column can be given new values when it is a
    /// plain column of the table: not generated, not `GENERATED ALWAYS AS IDENTITY`, and not
    /// shown twice (only its first occurrence is editable).
    pub fn new(columns: &[Column], target: Option<EditTarget>) -> Result<Mapping, NotEditable> {
        let target = target.ok_or(NotEditable::TableGone)?;
        let table = target.display_name();
        if !target.kind.is_table() {
            return Err(NotEditable::NotATable {
                table,
                kind: target.kind,
            });
        }
        let mapped: Vec<Option<usize>> = columns
            .iter()
            .map(|column| {
                if column.table_oid != Some(target.oid.0) {
                    return None;
                }
                let position = column.column_id?;
                target.columns.iter().position(|c| c.position == position)
            })
            .collect();
        let shown = |position: i16| {
            let index = target.columns.iter().position(|c| c.position == position)?;
            mapped.iter().position(|&m| m == Some(index))
        };
        let usable: Vec<(usize, &UniqueKey)> = target
            .keys
            .iter()
            .enumerate()
            .filter(|(_, key)| target.identifies_rows(key))
            .collect();
        let Some(&(_, first)) = usable.first() else {
            return Err(NotEditable::NoKey { table });
        };
        let chosen = usable.iter().find_map(|&(index, key)| {
            let key_columns: Option<Vec<usize>> = key
                .columns
                .iter()
                .map(|&position| shown(position))
                .collect();
            key_columns.map(|key_columns| (index, key_columns))
        });
        let Some((key, key_columns)) = chosen else {
            return Err(NotEditable::KeyNotShown {
                columns: first
                    .columns
                    .iter()
                    .filter_map(|&position| target.column(position))
                    .map(|column| column.name.clone())
                    .collect(),
                table,
            });
        };
        // Only the first result column showing a table column is editable.
        let editable = mapped
            .iter()
            .enumerate()
            .map(|(index, &column)| {
                column.is_some_and(|column| {
                    !mapped[..index].contains(&Some(column))
                        && target.columns.get(column).is_some_and(is_writable)
                })
            })
            .collect();
        Ok(Mapping {
            target: Arc::new(target),
            key,
            columns: mapped,
            editable,
            key_columns,
        })
    }

    /// The table.
    pub fn target(&self) -> &EditTarget {
        &self.target
    }

    /// The key that finds each row.
    pub fn key(&self) -> &UniqueKey {
        &self.target.keys[self.key]
    }

    /// The result columns that show the key's columns, in key order.
    pub fn key_columns(&self) -> &[usize] {
        &self.key_columns
    }

    /// The table column that result column `column` shows, if it shows one.
    pub fn table_column(&self, column: usize) -> Option<&TableColumn> {
        let index = (*self.columns.get(column)?)?;
        self.target.columns.get(index)
    }

    /// Whether a new value can be given for result column `column`.
    pub fn is_editable(&self, column: usize) -> bool {
        self.editable.get(column).copied().unwrap_or(false)
    }

    /// The table columns the result shows, each once, in the order the result first shows
    /// them, with the result column of that first occurrence.
    pub fn shown_columns(&self) -> impl Iterator<Item = (usize, &TableColumn)> + '_ {
        self.columns
            .iter()
            .enumerate()
            .filter(|&(index, mapped)| mapped.is_some() && !self.columns[..index].contains(mapped))
            .filter_map(|(index, mapped)| Some((index, self.target.columns.get((*mapped)?)?)))
    }

    /// Every result column that shows the same table column as result column `column`,
    /// itself included, so a new value shows in all of them. Empty for a computed column.
    pub fn same_column(&self, column: usize) -> Vec<usize> {
        let Some(Some(table_column)) = self.columns.get(column) else {
            return Vec::new();
        };
        self.columns
            .iter()
            .enumerate()
            .filter(|(_, mapped)| **mapped == Some(*table_column))
            .map(|(index, _)| index)
            .collect()
    }
}

/// Whether a value can be written to `column`: generated columns and identity columns that
/// always generate their value can't be given one.
fn is_writable(column: &TableColumn) -> bool {
    column.generated.is_none() && column.identity != Some(Identity::Always)
}

/// A value staged for a cell: `NULL`, or text that the server reads with the column type's
/// input function, as if typed in SQL.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum NewValue {
    /// `NULL`.
    Null,
    /// The value's text form, such as `42`, `2024-05-01` or `{1,2}`.
    Text(String),
}

impl NewValue {
    /// Whether this is the value `original` already has, in the text form `time_zone` gives.
    pub fn is_same_as(&self, original: &Value, time_zone: &TimeZone) -> bool {
        match self {
            NewValue::Null => original.is_null(),
            NewValue::Text(text) => !original.is_null() && original.to_text(time_zone) == *text,
        }
    }
}

/// A row of an edited result: a fetched row, by its index in the result's row buffer, or a new
/// row, by its index among the new rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RowId {
    /// A row the query returned.
    Fetched(usize),
    /// A row added in the grid, not yet inserted.
    New(usize),
}

/// What is staged for a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowState {
    /// Nothing.
    Unchanged,
    /// New values for some of its cells.
    Edited,
    /// The row is deleted.
    Deleted,
    /// The row is new.
    New,
}

/// How many rows each kind of change touches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct EditCounts {
    /// Fetched rows with new values.
    pub updated: usize,
    /// New rows.
    pub inserted: usize,
    /// Deleted rows.
    pub deleted: usize,
}

impl EditCounts {
    /// How many rows change in all.
    pub fn total(&self) -> usize {
        self.updated + self.inserted + self.deleted
    }
}

/// The changes staged on a result, waiting to be reviewed and applied.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PendingEdits {
    /// New cell values of fetched rows, by row, then by result column.
    updates: BTreeMap<usize, BTreeMap<usize, NewValue>>,
    /// Fetched rows to delete.
    deleted: BTreeSet<usize>,
    /// The values given for each new row, by result column. Columns without one get their
    /// default.
    new_rows: Vec<BTreeMap<usize, NewValue>>,
}

impl PendingEdits {
    /// Whether nothing is staged.
    pub fn is_empty(&self) -> bool {
        self.updates.is_empty() && self.deleted.is_empty() && self.new_rows.is_empty()
    }

    /// How many rows each kind of change touches.
    pub fn counts(&self) -> EditCounts {
        EditCounts {
            updated: self.updates.len(),
            inserted: self.new_rows.len(),
            deleted: self.deleted.len(),
        }
    }

    /// How many new rows there are.
    pub fn new_row_count(&self) -> usize {
        self.new_rows.len()
    }

    /// The value staged for `column` of `row`, if any.
    pub fn value(&self, row: RowId, column: usize) -> Option<&NewValue> {
        match row {
            RowId::Fetched(row) => self.updates.get(&row)?.get(&column),
            RowId::New(row) => self.new_rows.get(row)?.get(&column),
        }
    }

    /// What is staged for `row`.
    pub fn row_state(&self, row: RowId) -> RowState {
        match row {
            RowId::Fetched(row) if self.deleted.contains(&row) => RowState::Deleted,
            RowId::Fetched(row) if self.updates.contains_key(&row) => RowState::Edited,
            RowId::Fetched(_) => RowState::Unchanged,
            RowId::New(_) => RowState::New,
        }
    }

    /// Stages `value` for `column` of `row`. For a fetched row, a value that is the cell's
    /// `original` value (in the text form `time_zone` gives) drops the cell's change instead.
    /// Deleted rows and rows that don't exist are left alone. Returns whether anything changed.
    pub fn set(
        &mut self,
        row: RowId,
        column: usize,
        value: NewValue,
        original: Option<&Value>,
        time_zone: &TimeZone,
    ) -> bool {
        match row {
            RowId::Fetched(index) => {
                if self.deleted.contains(&index) {
                    return false;
                }
                if original.is_some_and(|original| value.is_same_as(original, time_zone)) {
                    let Some(cells) = self.updates.get_mut(&index) else {
                        return false;
                    };
                    let removed = cells.remove(&column).is_some();
                    if cells.is_empty() {
                        self.updates.remove(&index);
                    }
                    return removed;
                }
                let cells = self.updates.entry(index).or_default();
                cells.insert(column, value.clone()) != Some(value)
            }
            RowId::New(index) => match self.new_rows.get_mut(index) {
                Some(cells) => cells.insert(column, value.clone()) != Some(value),
                None => false,
            },
        }
    }

    /// Drops the value staged for `column` of `row`, so it keeps its value (or, in a new row,
    /// gets its default). Returns whether there was one.
    pub fn clear(&mut self, row: RowId, column: usize) -> bool {
        match row {
            RowId::Fetched(index) => {
                let Some(cells) = self.updates.get_mut(&index) else {
                    return false;
                };
                let removed = cells.remove(&column).is_some();
                if cells.is_empty() {
                    self.updates.remove(&index);
                }
                removed
            }
            RowId::New(index) => self
                .new_rows
                .get_mut(index)
                .is_some_and(|cells| cells.remove(&column).is_some()),
        }
    }

    /// Adds a new row, with every column at its default, and returns it.
    pub fn add_row(&mut self) -> RowId {
        self.new_rows.push(BTreeMap::new());
        RowId::New(self.new_rows.len() - 1)
    }

    /// Deletes `rows`: fetched rows are marked deleted, dropping their new values, and new rows
    /// are removed. The new rows after a removed one move up. Returns whether anything changed.
    pub fn delete(&mut self, rows: impl IntoIterator<Item = RowId>) -> bool {
        let mut new_rows = Vec::new();
        let mut changed = false;
        for row in rows {
            match row {
                RowId::Fetched(index) => {
                    self.updates.remove(&index);
                    changed |= self.deleted.insert(index);
                }
                RowId::New(index) => new_rows.push(index),
            }
        }
        changed | self.remove_new_rows(new_rows)
    }

    /// Drops every change staged for `rows`: fetched rows get back their values and are no
    /// longer deleted, and new rows are removed. Returns whether anything changed.
    pub fn discard(&mut self, rows: impl IntoIterator<Item = RowId>) -> bool {
        let mut new_rows = Vec::new();
        let mut changed = false;
        for row in rows {
            match row {
                RowId::Fetched(index) => {
                    changed |= self.updates.remove(&index).is_some();
                    changed |= self.deleted.remove(&index);
                }
                RowId::New(index) => new_rows.push(index),
            }
        }
        changed | self.remove_new_rows(new_rows)
    }

    /// Drops every staged change.
    pub fn discard_all(&mut self) {
        *self = PendingEdits::default();
    }

    fn remove_new_rows(&mut self, mut rows: Vec<usize>) -> bool {
        rows.sort_unstable();
        rows.dedup();
        let mut changed = false;
        for index in rows.into_iter().rev() {
            if index < self.new_rows.len() {
                self.new_rows.remove(index);
                changed = true;
            }
        }
        changed
    }

    /// The new values of fetched rows, by row in buffer order, then by result column.
    pub fn updates(&self) -> impl Iterator<Item = (usize, &BTreeMap<usize, NewValue>)> + '_ {
        self.updates.iter().map(|(row, cells)| (*row, cells))
    }

    /// The fetched rows to delete, in buffer order.
    pub fn deleted(&self) -> impl Iterator<Item = usize> + '_ {
        self.deleted.iter().copied()
    }

    /// The values given for each new row, in order.
    pub fn new_rows(&self) -> impl Iterator<Item = &BTreeMap<usize, NewValue>> + '_ {
        self.new_rows.iter()
    }
}

#[cfg(test)]
mod tests;
