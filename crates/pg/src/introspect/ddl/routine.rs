//! Loading what `pg_dump` reads about a function, procedure or aggregate.

use sextant_core::schema::Oid;
use tokio::sync::OnceCell;
use tokio_postgres::{Client, Row};

use super::super::catalog::{Catalog, Query};
use super::super::decode::LoadError;
use super::super::{Args, fetch};
use super::keywords;
use crate::ddl::{AggregateDef, Ddl, FunctionBody, FunctionDef, render_aggregate, render_function};

/// The DDL of function `oid`; `None` if it doesn't exist (any more).
pub(in crate::introspect) async fn load(
    client: &Client,
    catalog: &OnceCell<Catalog>,
    oid: Oid,
) -> Result<Option<Ddl>, LoadError> {
    let args = Args::Object(oid);
    let rows = fetch(client, catalog, Query::DdlFunction, &args).await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let keywords = keywords(&fetch(client, catalog, Query::Keywords, &Args::None).await?)?;
    let function = function(row)?;
    if function.kind != 'a' {
        return Ok(Some(Ddl::Sql(render_function(&function, &keywords))));
    }
    let rows = fetch(client, catalog, Query::DdlAggregate, &args).await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let aggregate = aggregate(row, function)?;
    Ok(Some(Ddl::Sql(render_aggregate(&aggregate, &keywords))))
}

/// One character of a `"char"` catalog column.
pub(super) fn code(row: &Row, index: usize) -> Result<char, LoadError> {
    let text: String = row.try_get(index)?;
    text.chars()
        .next()
        .ok_or_else(|| LoadError::Unexpected(format!("empty code in column {index}")))
}

/// A [`Query::DdlFunction`] row. For an aggregate, only the name, arguments, comment and
/// argument count are used.
fn function(row: &Row) -> Result<FunctionDef, LoadError> {
    let sql_body: Option<String> = row.try_get(18)?;
    let body = match sql_body {
        Some(sql) => FunctionBody::Sql(sql),
        None => FunctionBody::Source {
            source: row.try_get(19)?,
            library: row.try_get(20)?,
        },
    };
    Ok(FunctionDef {
        schema: row.try_get(0)?,
        name: row.try_get(1)?,
        kind: code(row, 2)?,
        arguments: row.try_get(3)?,
        identity_arguments: row.try_get(4)?,
        result: row.try_get(5)?,
        language: row.try_get(6)?,
        transforms: row.try_get(7)?,
        volatility: code(row, 8)?,
        strict: row.try_get(9)?,
        security_definer: row.try_get(10)?,
        leakproof: row.try_get(11)?,
        cost: row.try_get(12)?,
        rows: row.try_get(13)?,
        returns_set: row.try_get(14)?,
        support: row.try_get(15)?,
        parallel: code(row, 16)?,
        config: row.try_get(17)?,
        body,
        comment: row.try_get(21)?,
        argument_count: row.try_get(22)?,
    })
}

/// A [`Query::DdlAggregate`] row, with what [`function`] read about the aggregate.
fn aggregate(row: &Row, function: FunctionDef) -> Result<AggregateDef, LoadError> {
    let operator_schema: Option<String> = row.try_get(19)?;
    let operator: Option<String> = row.try_get(20)?;
    Ok(AggregateDef {
        schema: function.schema,
        name: function.name,
        arguments: function.arguments,
        identity_arguments: function.identity_arguments,
        argument_count: function.argument_count,
        kind: code(row, 0)?,
        transition: row.try_get(1)?,
        state_type: row.try_get(2)?,
        state_space: row.try_get(3)?,
        initial: row.try_get(4)?,
        final_function: row.try_get(5)?,
        final_extra: row.try_get(6)?,
        final_modify: code(row, 7)?,
        combine: row.try_get(8)?,
        serial: row.try_get(9)?,
        deserial: row.try_get(10)?,
        moving_transition: row.try_get(11)?,
        moving_inverse: row.try_get(12)?,
        moving_state_type: row.try_get(13)?,
        moving_state_space: row.try_get(14)?,
        moving_initial: row.try_get(15)?,
        moving_final: row.try_get(16)?,
        moving_final_extra: row.try_get(17)?,
        moving_final_modify: code(row, 18)?,
        sort_operator: operator_schema.zip(operator),
        support: function.support,
        parallel: function.parallel,
        comment: function.comment,
    })
}
