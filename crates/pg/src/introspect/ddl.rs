//! Loading what `pg_dump` reads about a relation, function or data type, for [`crate::ddl`].
//! The column order matches the DDL queries in [`super::catalog`].

mod data_type;
mod routine;

pub(super) use data_type::load as load_type;
pub(super) use routine::load as load_function;

use sextant_core::schema::{Identity, Oid};
use tokio::sync::OnceCell;
use tokio_postgres::{Client, Row};

use super::catalog::{Catalog, Query};
use super::decode::LoadError;
use super::{Args, fetch};
use crate::ddl::{
    ColumnDef, ConstraintDef, Ddl, IndexDef, Keywords, PartitionOf, PolicyDef, Relation,
    RelationKind, RuleDef, SequenceDef, SequenceOwnerDef, StatisticsDef, TableDef, TableStorage,
    TriggerDef, Unsupported, render,
};

/// The DDL of relation `oid`; `None` if it doesn't exist (any more).
pub(super) async fn load(
    client: &Client,
    catalog: &OnceCell<Catalog>,
    oid: Oid,
) -> Result<Option<Ddl>, LoadError> {
    let args = Args::Object(oid);
    let rows = fetch(client, catalog, Query::DdlRelation, &args).await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let Some(kind) = relation_kind(row)? else {
        return Ok(Some(Ddl::Unsupported(Unsupported::OtherRelation)));
    };
    let major = catalog
        .get()
        .ok_or_else(|| LoadError::Unexpected("no server version".into()))?
        .major();
    let keywords = keywords(&fetch(client, catalog, Query::Keywords, &Args::None).await?)?;
    let is_table = matches!(kind, RelationKind::Table(_));
    let is_view = matches!(kind, RelationKind::View { .. });
    let is_materialized = matches!(kind, RelationKind::MaterializedView { .. });
    let columns = if matches!(kind, RelationKind::Sequence) {
        Vec::new()
    } else {
        let rows = fetch(client, catalog, Query::DdlColumns, &args).await?;
        rows.iter().map(column).collect::<Result<_, _>>()?
    };
    let constraints = if is_table {
        let rows = fetch(client, catalog, Query::DdlConstraints, &args).await?;
        rows.iter().map(constraint).collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let indexes = if is_table || is_materialized {
        let rows = fetch(client, catalog, Query::DdlIndexes, &args).await?;
        rows.iter().map(index).collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let statistics = if is_table || is_materialized {
        let rows = fetch(client, catalog, Query::DdlStatistics, &args).await?;
        rows.iter().map(statistics).collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let (rules, triggers) = if is_table || is_view {
        let rules = fetch(client, catalog, Query::DdlRules, &args).await?;
        let triggers = fetch(client, catalog, Query::DdlTriggers, &args).await?;
        (
            rules.iter().map(rule).collect::<Result<_, _>>()?,
            triggers.iter().map(trigger).collect::<Result<_, _>>()?,
        )
    } else {
        (Vec::new(), Vec::new())
    };
    let policies = if is_table {
        let rows = fetch(client, catalog, Query::DdlPolicies, &args).await?;
        rows.iter().map(policy).collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let sequences = if is_table || matches!(kind, RelationKind::Sequence) {
        let rows = fetch(client, catalog, Query::DdlSequences, &args).await?;
        rows.iter().map(sequence).collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let relation = Relation {
        major,
        schema: row.try_get(0)?,
        name: row.try_get(1)?,
        kind,
        options: row.try_get(5)?,
        toast_options: row.try_get(6)?,
        comment: row.try_get(9)?,
        columns,
        constraints,
        indexes,
        sequences,
        replica_identity: row.try_get(17)?,
        row_security: row.try_get(18)?,
        force_row_security: row.try_get(19)?,
        statistics,
        rules,
        triggers,
        policies,
    };
    Ok(Some(Ddl::Sql(render(&relation, &keywords))))
}

/// The keywords from [`Query::Keywords`].
pub(super) fn keywords(rows: &[Row]) -> Result<Keywords, LoadError> {
    let words = rows
        .iter()
        .map(|row| row.try_get::<_, String>(0))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Keywords::new(words))
}

/// The kind of relation in a [`Query::DdlRelation`] row; `None` if its DDL isn't generated.
fn relation_kind(row: &Row) -> Result<Option<RelationKind>, LoadError> {
    let relkind: String = row.try_get(2)?;
    let definition = || -> Result<String, LoadError> {
        row.try_get::<_, Option<String>>(8)?
            .ok_or_else(|| LoadError::Unexpected("view without a definition".into()))
    };
    Ok(Some(match relkind.as_str() {
        "r" | "p" | "f" => RelationKind::Table(table(row, &relkind)?),
        "v" => RelationKind::View {
            definition: definition()?,
            check_option: row.try_get(7)?,
        },
        "m" => RelationKind::MaterializedView {
            definition: definition()?,
        },
        "S" => RelationKind::Sequence,
        _ => return Ok(None),
    }))
}

/// What a [`Query::DdlRelation`] row says about a table of `relkind` `r`, `p` or `f`.
fn table(row: &Row, relkind: &str) -> Result<TableDef, LoadError> {
    let persistence: String = row.try_get(3)?;
    let is_partition: bool = row.try_get(4)?;
    let parent_schemas: Vec<String> = row.try_get(13)?;
    let parent_names: Vec<String> = row.try_get(14)?;
    let mut parents: Vec<(String, String)> = parent_schemas.into_iter().zip(parent_names).collect();
    let storage = match relkind {
        "p" => TableStorage::Partitioned {
            key: row
                .try_get::<_, Option<String>>(11)?
                .ok_or_else(|| LoadError::Unexpected("partitioned table without a key".into()))?,
        },
        "f" => TableStorage::Foreign {
            server: row
                .try_get::<_, Option<String>>(15)?
                .ok_or_else(|| LoadError::Unexpected("foreign table without a server".into()))?,
            options: row.try_get::<_, Option<String>>(16)?.unwrap_or_default(),
        },
        _ => TableStorage::Heap,
    };
    let partition_of = if is_partition {
        let bound: Option<String> = row.try_get(12)?;
        let parent = (parents.len() == 1).then(|| parents.pop()).flatten();
        match (parent, bound) {
            (Some((schema, name)), Some(bound)) => Some(PartitionOf {
                schema,
                name,
                bound,
            }),
            _ => {
                return Err(LoadError::Unexpected(
                    "partition without one parent and a bound".into(),
                ));
            }
        }
    } else {
        None
    };
    Ok(TableDef {
        unlogged: persistence == "u",
        storage,
        of_type: row.try_get(10)?,
        inherits: parents,
        partition_of,
    })
}

fn column(row: &Row) -> Result<ColumnDef, LoadError> {
    let collation_schema: Option<String> = row.try_get(7)?;
    let collation_name: Option<String> = row.try_get(8)?;
    Ok(ColumnDef {
        name: row.try_get(0)?,
        data_type: row.try_get(1)?,
        local: row.try_get(10)?,
        not_null: row.try_get(2)?,
        not_null_name: row.try_get(3)?,
        not_null_local: row.try_get(11)?,
        not_null_no_inherit: row.try_get(17)?,
        not_null_comment: row.try_get(18)?,
        parent_not_null: row.try_get(12)?,
        parent_default: row.try_get(13)?,
        parent_generated_same: row.try_get(14)?,
        parent_generated_differs: row.try_get(15)?,
        fdw_options: row.try_get::<_, Option<String>>(16)?.unwrap_or_default(),
        default: row.try_get(4)?,
        default_is_separate: row.try_get(5)?,
        generated: row.try_get(6)?,
        collation: collation_schema.zip(collation_name),
        comment: row.try_get(9)?,
        statistics: row.try_get(19)?,
        storage: row.try_get(20)?,
        compression: row.try_get(21)?,
        options: row.try_get::<_, Option<String>>(22)?.unwrap_or_default(),
    })
}

fn constraint(row: &Row) -> Result<ConstraintDef, LoadError> {
    let code: String = row.try_get(1)?;
    let kind = match code.as_str() {
        "p" | "u" | "f" | "c" | "x" | "n" => code.chars().next().unwrap_or('c'),
        other => return Err(LoadError::Unexpected(format!("contype `{other}`"))),
    };
    Ok(ConstraintDef {
        name: row.try_get(0)?,
        kind,
        definition: row.try_get(2)?,
        validated: row.try_get(3)?,
        local: row.try_get(5)?,
        has_parent: row.try_get(6)?,
        comment: row.try_get(4)?,
        clustered: row.try_get(7)?,
        replica_identity: row.try_get(8)?,
    })
}

fn index(row: &Row) -> Result<IndexDef, LoadError> {
    let parent_schema: Option<String> = row.try_get(4)?;
    let parent_name: Option<String> = row.try_get(5)?;
    Ok(IndexDef {
        name: row.try_get(0)?,
        definition: row.try_get(1)?,
        of_constraint: row.try_get(3)?,
        parent: parent_schema.zip(parent_name),
        comment: row.try_get(2)?,
        clustered: row.try_get(6)?,
        replica_identity: row.try_get(7)?,
        statistics: {
            let columns: Vec<i32> = row.try_get(8)?;
            let targets: Vec<i32> = row.try_get(9)?;
            columns.into_iter().zip(targets).collect()
        },
    })
}

fn statistics(row: &Row) -> Result<StatisticsDef, LoadError> {
    Ok(StatisticsDef {
        schema: row.try_get(0)?,
        name: row.try_get(1)?,
        definition: row.try_get(2)?,
        target: row.try_get(3)?,
        comment: row.try_get(4)?,
    })
}

fn rule(row: &Row) -> Result<RuleDef, LoadError> {
    Ok(RuleDef {
        name: row.try_get(0)?,
        definition: row.try_get(1)?,
        firing: row.try_get(2)?,
        comment: row.try_get(3)?,
    })
}

fn trigger(row: &Row) -> Result<TriggerDef, LoadError> {
    Ok(TriggerDef {
        name: row.try_get(0)?,
        definition: row.try_get(1)?,
        firing: row.try_get(2)?,
        inherited: row.try_get(3)?,
        comment: row.try_get(4)?,
    })
}

fn policy(row: &Row) -> Result<PolicyDef, LoadError> {
    Ok(PolicyDef {
        name: row.try_get(0)?,
        command: row.try_get(1)?,
        permissive: row.try_get(2)?,
        roles: row.try_get(3)?,
        using: row.try_get(4)?,
        check: row.try_get(5)?,
        comment: row.try_get(6)?,
    })
}

fn sequence(row: &Row) -> Result<SequenceDef, LoadError> {
    let owner_schema: Option<String> = row.try_get(10)?;
    let owner_table: Option<String> = row.try_get(11)?;
    let owner_column: Option<String> = row.try_get(12)?;
    let attidentity: Option<String> = row.try_get(13)?;
    let deptype: Option<String> = row.try_get(14)?;
    let identity = match (deptype.as_deref(), attidentity.as_deref()) {
        (Some("i"), Some("a")) => Some(Identity::Always),
        (Some("i"), Some("d")) => Some(Identity::ByDefault),
        (Some("i"), other) => {
            return Err(LoadError::Unexpected(format!(
                "attidentity `{}`",
                other.unwrap_or_default()
            )));
        }
        _ => None,
    };
    let owner = match (owner_schema, owner_table, owner_column) {
        (Some(table_schema), Some(table), Some(column)) => Some(SequenceOwnerDef {
            table_schema,
            table,
            column,
            identity,
        }),
        _ => None,
    };
    Ok(SequenceDef {
        schema: row.try_get(0)?,
        name: row.try_get(1)?,
        data_type: row.try_get(2)?,
        start: row.try_get(3)?,
        increment: row.try_get(4)?,
        min: row.try_get(5)?,
        max: row.try_get(6)?,
        cache: row.try_get(7)?,
        cycles: row.try_get(8)?,
        unlogged: row.try_get(9)?,
        owner,
        comment: row.try_get(15)?,
    })
}
