//! Applying the changes staged on a result's rows (see [`sextant_core::edit`]): the SQL each
//! change becomes, and running all of it in one transaction.
//!
//! # The statements
//!
//! [`EditPlan::new`] turns the staged changes into one statement per row: deletes first, then
//! updates, then inserts, each in row order, so a deleted key can be reused by a new row. Rows
//! are found by the table's key, with the values the query returned, so changing a key column
//! works too. Every value is a parameter (`$1`, `$2`, ...) sent in text format: the server reads
//! it with the column type's own input function, exactly as if it were typed in SQL. That works
//! for every type, extension types included, and a value fetched from the server reads back as
//! the same value (ADR 0010). Updates and inserts return the row as the table now has it, so
//! defaults, triggers and the server's own formatting show in the grid.
//!
//! # Applying
//!
//! [`Session::apply_edits`] runs the statements as one operation on the user's session, in one
//! transaction: with no transaction block open, it opens one and commits it (or, with manual
//! commit, leaves it open for the user's commit). In a transaction block the user opened, it
//! works under a savepoint, so a failure takes back only its own changes. A statement that fails,
//! or that finds no row to change because it was changed or deleted since it was fetched, rolls
//! back everything and names the statement.

use std::error::Error as StdError;
use std::pin::pin;

use bytes::BytesMut;
use futures_util::TryStreamExt as _;
use sextant_core::edit::{Mapping, NewValue, PendingEdits, RowId};
use sextant_core::query::Row;
use sextant_core::results::RowBuffer;
use sextant_core::value::TimeZone;
use tokio_postgres::types::{Format, IsNull, ToSql, Type, to_sql_checked};

use crate::ddl::{Keywords, quote_literal};
use crate::error::QueryError;
use crate::operation::{self, Control, Interruption, Operation};
use crate::session::{Place, Session};
use crate::value::RowDecoder;

/// The savepoint the changes run under inside a transaction block the user opened.
const SAVEPOINT: &str = "sextant_edits";

/// What a statement does to its row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChangeKind {
    /// `UPDATE`: new values for some of a fetched row's columns.
    Update,
    /// `INSERT`: a new row.
    Insert,
    /// `DELETE`: a fetched row goes.
    Delete,
}

/// One statement of an [`EditPlan`]: the change of one row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditStatement {
    /// The row it changes.
    pub row: RowId,
    /// What it does.
    pub kind: ChangeKind,
    /// The SQL, with parameters `$1`, `$2`, ... for every value.
    pub sql: String,
    /// The parameters' values, in text form; `None` is `NULL`.
    pub params: Vec<Option<String>>,
}

impl EditStatement {
    /// The statement as the review shows it: the SQL, ended with `;`, then a comment line with
    /// each parameter's value, as an SQL literal.
    pub fn display(&self) -> String {
        let mut text = format!("{};", self.sql);
        for (index, param) in self.params.iter().enumerate() {
            let value = param
                .as_deref()
                .map_or_else(|| "NULL".to_owned(), quote_literal);
            text.push_str(&format!("\n-- ${} = {value}", index + 1));
        }
        text
    }
}

/// The statements that apply the changes staged on a result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditPlan {
    statements: Vec<EditStatement>,
    /// The result columns the rows returned by updates and inserts fill, in order.
    returning: Vec<usize>,
}

impl EditPlan {
    /// The statements for `edits`, staged on a result whose fetched rows are `rows` and whose
    /// columns `mapping` ties to their table. Names are quoted for the server's `keywords`.
    /// The fetched key values are sent in their text form, with timestamps in `time_zone`, the
    /// session's.
    ///
    /// Values staged for columns that can't be edited, and changes of rows that don't exist,
    /// are left out.
    pub fn new(
        mapping: &Mapping,
        rows: &RowBuffer,
        edits: &PendingEdits,
        keywords: &Keywords,
        time_zone: &TimeZone,
    ) -> EditPlan {
        let target = mapping.target();
        let table = keywords.qualify(&target.schema, &target.name);
        let shown: Vec<(usize, String)> = mapping
            .shown_columns()
            .map(|(index, column)| (index, keywords.quote(&column.name).into_owned()))
            .collect();
        let returning = format!(
            " RETURNING {}",
            shown
                .iter()
                .map(|(_, name)| name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        let name_of = |column: usize| {
            mapping
                .table_column(column)
                .map(|c| keywords.quote(&c.name).into_owned())
        };
        // `key = $n AND ...` for the key values of fetched row `row`, numbered from `first`.
        let find = |row: usize, first: usize| -> Option<(String, Vec<Option<String>>)> {
            let values = rows.row(row)?;
            let mut conditions = Vec::new();
            let mut params = Vec::new();
            for (offset, &column) in mapping.key_columns().iter().enumerate() {
                conditions.push(format!("{} = ${}", name_of(column)?, first + offset));
                let value = values.value(column)?;
                params.push((!value.is_null()).then(|| value.to_text(time_zone)));
            }
            Some((conditions.join(" AND "), params))
        };
        let assignments = |cells: &std::collections::BTreeMap<usize, NewValue>| {
            cells
                .iter()
                .filter(|(column, _)| mapping.is_editable(**column))
                .filter_map(|(&column, value)| Some((name_of(column)?, param(value))))
                .collect::<Vec<_>>()
        };

        let mut statements = Vec::new();
        for row in edits.deleted() {
            if let Some((condition, params)) = find(row, 1) {
                statements.push(EditStatement {
                    row: RowId::Fetched(row),
                    kind: ChangeKind::Delete,
                    sql: format!("DELETE FROM {table} WHERE {condition}"),
                    params,
                });
            }
        }
        for (row, cells) in edits.updates() {
            let set = assignments(cells);
            if set.is_empty() {
                continue;
            }
            let Some((condition, key)) = find(row, set.len() + 1) else {
                continue;
            };
            let columns = set
                .iter()
                .enumerate()
                .map(|(index, (name, _))| format!("{name} = ${}", index + 1))
                .collect::<Vec<_>>()
                .join(", ");
            let mut params: Vec<Option<String>> = set.into_iter().map(|(_, value)| value).collect();
            params.extend(key);
            statements.push(EditStatement {
                row: RowId::Fetched(row),
                kind: ChangeKind::Update,
                sql: format!("UPDATE {table} SET {columns} WHERE {condition}{returning}"),
                params,
            });
        }
        for (index, cells) in edits.new_rows().enumerate() {
            let values = assignments(cells);
            let sql = if values.is_empty() {
                format!("INSERT INTO {table} DEFAULT VALUES{returning}")
            } else {
                let names = values
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let placeholders = (1..=values.len())
                    .map(|n| format!("${n}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("INSERT INTO {table} ({names}) VALUES ({placeholders}){returning}")
            };
            statements.push(EditStatement {
                row: RowId::New(index),
                kind: ChangeKind::Insert,
                sql,
                params: values.into_iter().map(|(_, value)| value).collect(),
            });
        }
        EditPlan {
            statements,
            returning: shown.into_iter().map(|(index, _)| index).collect(),
        }
    }

    /// The statements, in the order they run.
    pub fn statements(&self) -> &[EditStatement] {
        &self.statements
    }

    /// Whether there is nothing to run.
    pub fn is_empty(&self) -> bool {
        self.statements.is_empty()
    }

    /// The result columns that the rows returned by updates and inserts
    /// ([`Applied::rows`]) fill, value by value.
    pub fn returning(&self) -> &[usize] {
        &self.returning
    }
}

/// A staged value as a parameter.
fn param(value: &NewValue) -> Option<String> {
    match value {
        NewValue::Null => None,
        NewValue::Text(text) => Some(text.clone()),
    }
}

/// How [`Session::apply_edits`] ends the transaction it opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApplyOptions {
    /// Whether to commit when no transaction block was open: true with auto-commit. With
    /// manual commit, the transaction stays open and waits for the user's commit. A block the
    /// user opened is never committed.
    pub commit: bool,
}

/// Changes that were applied.
#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    /// For each statement, the row as the table now has it, in the columns of
    /// [`EditPlan::returning`]; `None` for deletes.
    pub rows: Vec<Option<Row>>,
    /// Whether the changes are committed. False when they wait in a transaction block: one the
    /// user had open, or one left open for manual commit.
    pub committed: bool,
}

/// Why applying changes failed. Nothing was changed: everything was rolled back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditFailure {
    /// The statement that failed, by index in [`EditPlan::statements`]. `None` when the
    /// failure is not one statement's: the transaction could not start or commit, or the
    /// operation was canceled before it ran.
    pub statement: Option<usize>,
    /// What went wrong.
    pub error: EditError,
}

/// What went wrong while applying changes.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EditError {
    /// The server refused, the operation was canceled, or the connection was lost.
    #[error(transparent)]
    Query(#[from] QueryError),
    /// The statement found no row to change: the row was changed or deleted since it was
    /// fetched.
    #[error("the row no longer exists")]
    RowNotFound,
}

impl Session {
    /// Runs the statements of `plan` in one transaction, as one operation that waits for the
    /// session's turn and can be canceled. See the [module documentation](self).
    ///
    /// The SQL and the values are never logged.
    pub fn apply_edits(
        &self,
        plan: &EditPlan,
        options: ApplyOptions,
    ) -> Operation<Applied, EditFailure> {
        let control = self.control();
        let task_control = control.clone();
        let session = self.clone();
        let place = self.queue();
        let statements: Vec<(String, Vec<Option<String>>)> = plan
            .statements
            .iter()
            .map(|statement| (statement.sql.clone(), statement.params.clone()))
            .collect();
        operation::spawn_controlled(
            self.runtime(),
            control,
            async move {
                session
                    .apply(&task_control, place, &statements, options)
                    .await
            },
            interrupted,
        )
    }

    async fn apply(
        &self,
        control: &Control,
        place: Place,
        statements: &[(String, Vec<Option<String>>)],
        options: ApplyOptions,
    ) -> Result<Applied, EditFailure> {
        let turn = self
            .begin(control, place)
            .await
            .map_err(|error| EditFailure {
                statement: None,
                error: error.into(),
            })?;
        tracing::debug!(statements = statements.len(), "applying edits");
        // The previous operation's `ReadyForQuery` may still be on its way.
        self.answered().await;
        let in_block = self.transaction().is_open();
        let result = self
            .apply_in_turn(control, statements, in_block, options)
            .await;
        self.end(control, turn).await;
        tracing::debug!(applied = result.is_ok(), "edits done");
        result
    }

    async fn apply_in_turn(
        &self,
        control: &Control,
        statements: &[(String, Vec<Option<String>>)],
        in_block: bool,
        options: ApplyOptions,
    ) -> Result<Applied, EditFailure> {
        let client = self.client();
        let failed = |statement: Option<usize>, err: &tokio_postgres::Error| EditFailure {
            statement,
            error: QueryError::from_driver(err, control.is_canceled()).into(),
        };
        let open = if in_block {
            format!("SAVEPOINT {SAVEPOINT}")
        } else {
            "BEGIN".to_owned()
        };
        client
            .batch_execute(&open)
            .await
            .map_err(|err| failed(None, &err))?;
        let mut rows = Vec::with_capacity(statements.len());
        for (index, (sql, params)) in statements.iter().enumerate() {
            match run_statement(self, control, sql, params).await {
                Ok(row) => rows.push(row),
                Err(err) => {
                    let error = match err {
                        StatementError::Driver(err) => {
                            QueryError::from_driver(&err, control.is_canceled()).into()
                        }
                        StatementError::RowNotFound => EditError::RowNotFound,
                        StatementError::Canceled => QueryError::Canceled.into(),
                    };
                    self.undo(control, in_block).await;
                    return Err(EditFailure {
                        statement: Some(index),
                        error,
                    });
                }
            }
        }
        let close = if in_block {
            Some(format!("RELEASE SAVEPOINT {SAVEPOINT}"))
        } else {
            options.commit.then(|| "COMMIT".to_owned())
        };
        if let Some(close) = close
            && let Err(err) = client.batch_execute(&close).await
        {
            let failure = failed(None, &err);
            // A failed `COMMIT` has already rolled back; anything else has to be taken back.
            self.undo(control, in_block).await;
            return Err(failure);
        }
        Ok(Applied {
            rows,
            committed: !in_block && options.commit,
        })
    }

    /// Takes back what the changes did: rolls back the transaction they opened, or to their
    /// savepoint in the user's block. A cancel request still on its way is delivered first, so
    /// it can't cancel the rollback.
    async fn undo(&self, control: &Control, in_block: bool) {
        if let Some(requests) = control.finish() {
            let _ = requests.await;
        }
        // The server may not have answered the failed statement yet.
        self.answered().await;
        let sql = if in_block {
            format!("ROLLBACK TO SAVEPOINT {SAVEPOINT}; RELEASE SAVEPOINT {SAVEPOINT}")
        } else if self.transaction().is_open() {
            "ROLLBACK".to_owned()
        } else {
            return;
        };
        if self.client().batch_execute(&sql).await.is_err() {
            tracing::warn!("could not roll back the edits");
        }
    }
}

/// How one statement failed.
enum StatementError {
    Driver(tokio_postgres::Error),
    RowNotFound,
    /// The edits were canceled after the statement was prepared, before it ran.
    Canceled,
}

impl From<tokio_postgres::Error> for StatementError {
    fn from(err: tokio_postgres::Error) -> Self {
        StatementError::Driver(err)
    }
}

/// Runs one statement and returns the row it returned, if it returns rows. A statement that
/// changes no row fails.
async fn run_statement(
    session: &Session,
    control: &Control,
    sql: &str,
    params: &[Option<String>],
) -> Result<Option<Row>, StatementError> {
    let client = session.client();
    let prepared = session.prepare(control, sql).await?;
    if control.is_canceled() {
        return Err(StatementError::Canceled);
    }
    let params: Vec<TextParam<'_>> = params.iter().map(|p| TextParam(p.as_deref())).collect();
    if prepared.columns().is_empty() {
        let changed = client.execute_raw(&prepared, params.iter()).await?;
        return if changed == 0 {
            Err(StatementError::RowNotFound)
        } else {
            Ok(None)
        };
    }
    let decoder = RowDecoder::new(prepared.columns());
    let rows = client
        .query_raw_with_result_formats(&prepared, params.iter(), decoder.result_formats())
        .await?;
    let mut rows = pin!(rows);
    let mut first = None;
    while let Some(row) = rows.try_next().await? {
        if first.is_none() {
            first = Some(decoder.decode(&row));
        }
    }
    first.map(Some).ok_or(StatementError::RowNotFound)
}

fn interrupted(why: Interruption) -> EditFailure {
    let error = match why {
        Interruption::Canceled => QueryError::Canceled,
        Interruption::RuntimeStopped => QueryError::RuntimeStopped,
    };
    EditFailure {
        statement: None,
        error: error.into(),
    }
}

/// A parameter sent in text format, which the server reads with the type's input function:
/// any type accepts it.
#[derive(Debug)]
struct TextParam<'a>(Option<&'a str>);

impl ToSql for TextParam<'_> {
    fn to_sql(
        &self,
        _: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn StdError + Sync + Send>> {
        match self.0 {
            None => Ok(IsNull::Yes),
            Some(text) => {
                out.extend_from_slice(text.as_bytes());
                Ok(IsNull::No)
            }
        }
    }

    fn accepts(_: &Type) -> bool {
        true
    }

    fn encode_format(&self, _: &Type) -> Format {
        Format::Text
    }

    to_sql_checked!();
}

#[cfg(test)]
mod tests;
