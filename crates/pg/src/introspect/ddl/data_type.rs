//! Loading what `pg_dump` reads about a data type.

use sextant_core::schema::Oid;
use tokio::sync::OnceCell;
use tokio_postgres::{Client, Row};

use super::super::catalog::{Catalog, Query};
use super::super::decode::LoadError;
use super::super::{Args, fetch};
use super::keywords;
use super::routine::code;
use crate::ddl::{
    AttributeDef, BaseDef, Ddl, DomainConstraintDef, DomainDef, RangeDef, TypeDef, TypeDefKind,
    Unsupported, quote_literal, render_type,
};

/// The DDL of data type `oid`; `None` if it doesn't exist (any more).
pub(in crate::introspect) async fn load(
    client: &Client,
    catalog: &OnceCell<Catalog>,
    oid: Oid,
) -> Result<Option<Ddl>, LoadError> {
    let args = Args::Object(oid);
    let rows = fetch(client, catalog, Query::DdlType, &args).await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let typtype = code(row, 2)?;
    let defined: bool = row.try_get(3)?;
    let dependent: bool = row.try_get(4)?;
    // What each kind needs besides the name: one more query, two for a domain.
    let one = |query| first_row(client, catalog, query, oid);
    let kind = match typtype {
        _ if dependent => None,
        'e' => Some(TypeDefKind::Enum {
            labels: row.try_get(6)?,
        }),
        'c' => {
            let rows = fetch(client, catalog, Query::DdlCompositeAttributes, &args).await?;
            Some(TypeDefKind::Composite {
                attributes: rows.iter().map(attribute).collect::<Result<_, _>>()?,
            })
        }
        'd' => match one(Query::DdlDomain).await? {
            Some(domain_row) => {
                let constraints = fetch(client, catalog, Query::DdlDomainConstraints, &args)
                    .await?
                    .iter()
                    .map(domain_constraint)
                    .collect::<Result<_, _>>()?;
                Some(TypeDefKind::Domain(domain(&domain_row, constraints)?))
            }
            None => return Ok(None),
        },
        'r' => match one(Query::DdlRange).await? {
            Some(range_row) => Some(TypeDefKind::Range(range(&range_row)?)),
            None => return Ok(None),
        },
        'b' => match one(Query::DdlBase).await? {
            Some(base_row) => Some(TypeDefKind::Base(base(&base_row)?)),
            None => return Ok(None),
        },
        'p' if !defined => Some(TypeDefKind::Shell),
        _ => None,
    };
    let Some(kind) = kind else {
        return Ok(Some(Ddl::Unsupported(Unsupported::DependentType)));
    };
    let keywords = keywords(&fetch(client, catalog, Query::Keywords, &Args::None).await?)?;
    let ty = TypeDef {
        schema: row.try_get(0)?,
        name: row.try_get(1)?,
        kind,
        comment: row.try_get(5)?,
    };
    Ok(Some(Ddl::Sql(render_type(&ty, &keywords))))
}

async fn first_row(
    client: &Client,
    catalog: &OnceCell<Catalog>,
    query: Query,
    oid: Oid,
) -> Result<Option<Row>, LoadError> {
    let rows = fetch(client, catalog, query, &Args::Object(oid)).await?;
    Ok(rows.into_iter().next())
}

/// A schema and a name read from two nullable columns, when both are there.
fn qualified(row: &Row, schema: usize, name: usize) -> Result<Option<(String, String)>, LoadError> {
    let schema: Option<String> = row.try_get(schema)?;
    let name: Option<String> = row.try_get(name)?;
    Ok(schema.zip(name))
}

/// A default as `pg_dump` writes it: the expression, or else the text as a string.
fn default(row: &Row, expression: usize, text: usize) -> Result<Option<String>, LoadError> {
    let expression: Option<String> = row.try_get(expression)?;
    let text: Option<String> = row.try_get(text)?;
    Ok(expression.or_else(|| text.map(|text| quote_literal(&text))))
}

fn attribute(row: &Row) -> Result<AttributeDef, LoadError> {
    Ok(AttributeDef {
        name: row.try_get(0)?,
        data_type: row.try_get(1)?,
        collation: qualified(row, 2, 3)?,
        comment: row.try_get(4)?,
    })
}

fn domain(row: &Row, constraints: Vec<DomainConstraintDef>) -> Result<DomainDef, LoadError> {
    Ok(DomainDef {
        base_type: row.try_get(0)?,
        collation: qualified(row, 1, 2)?,
        not_null: row.try_get(3)?,
        default: default(row, 4, 5)?,
        constraints,
    })
}

fn domain_constraint(row: &Row) -> Result<DomainConstraintDef, LoadError> {
    let kind = match code(row, 1)? {
        kind @ ('c' | 'n') => kind,
        other => return Err(LoadError::Unexpected(format!("domain contype `{other}`"))),
    };
    Ok(DomainConstraintDef {
        name: row.try_get(0)?,
        kind,
        definition: row.try_get(2)?,
        validated: row.try_get(3)?,
        comment: row.try_get(4)?,
    })
}

fn range(row: &Row) -> Result<RangeDef, LoadError> {
    let default_opclass: bool = row.try_get(2)?;
    Ok(RangeDef {
        subtype: row.try_get(0)?,
        multirange: row.try_get(1)?,
        opclass: if default_opclass {
            None
        } else {
            qualified(row, 3, 4)?
        },
        collation: qualified(row, 5, 6)?,
        canonical: row.try_get(7)?,
        subtype_diff: row.try_get(8)?,
    })
}

fn base(row: &Row) -> Result<BaseDef, LoadError> {
    Ok(BaseDef {
        length: row.try_get(0)?,
        input: row.try_get(1)?,
        output: row.try_get(2)?,
        receive: row.try_get(3)?,
        send: row.try_get(4)?,
        typmod_in: row.try_get(5)?,
        typmod_out: row.try_get(6)?,
        analyze: row.try_get(7)?,
        collatable: row.try_get(8)?,
        default: default(row, 9, 10)?,
        subscript: row.try_get(11)?,
        element: row.try_get(12)?,
        category: row.try_get(13)?,
        preferred: row.try_get(14)?,
        delimiter: row.try_get(15)?,
        align: code(row, 16)?,
        storage: code(row, 17)?,
        by_value: row.try_get(18)?,
    })
}
