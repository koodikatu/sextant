//! Turning catalog rows into the schema model. The column order matches the queries in
//! [`super::catalog`].

use sextant_core::edit::{RelationKind, UniqueKey};
use sextant_core::schema::{
    Column, Constraint, ConstraintKind, DataType, Database, Domain, ForeignKey, Function,
    FunctionKind, Generated, GeneratedKind, Identity, Index, MatchType, MaterializedView, ObjectId,
    Oid, Persistence, QualifiedName, ReferentialAction, Schema, Sequence, SequenceOwner, Table,
    TableKind, TypeKind, View, Volatility,
};
use tokio_postgres::Row;

/// Why a catalog row could not be loaded.
#[derive(Debug)]
pub(crate) enum LoadError {
    /// The query failed.
    Driver(tokio_postgres::Error),
    /// The catalogs hold something this version of Sextant does not know, such as a new kind
    /// of constraint. Holds the column and value, never names or data.
    Unexpected(String),
}

impl From<tokio_postgres::Error> for LoadError {
    fn from(err: tokio_postgres::Error) -> Self {
        Self::Driver(err)
    }
}

fn unexpected(column: &str, code: &str) -> LoadError {
    LoadError::Unexpected(format!("{column} `{code}`"))
}

/// The object id in the first two columns, with the owner and comment in the next two, as every
/// paged query has them.
fn head(row: &Row) -> Result<(ObjectId, String, Option<String>), LoadError> {
    Ok((
        ObjectId::new(row.try_get(0)?, row.try_get::<_, String>(1)?),
        row.try_get(2)?,
        row.try_get(3)?,
    ))
}

pub(crate) fn database(row: &Row) -> Result<Database, LoadError> {
    Ok(Database {
        id: ObjectId::new(row.try_get(0)?, row.try_get::<_, String>(1)?),
        owner: row.try_get(2)?,
        encoding: row.try_get(3)?,
        is_template: row.try_get(4)?,
        allows_connections: row.try_get(5)?,
        can_connect: row.try_get(6)?,
        is_current: row.try_get(7)?,
        comment: row.try_get(8)?,
    })
}

pub(crate) fn schema(row: &Row) -> Result<Schema, LoadError> {
    Ok(Schema {
        id: ObjectId::new(row.try_get(0)?, row.try_get::<_, String>(1)?),
        owner: row.try_get(2)?,
        is_system: row.try_get(3)?,
        comment: row.try_get(4)?,
    })
}

pub(crate) fn table(row: &Row, schema: Oid) -> Result<Table, LoadError> {
    let (id, owner, comment) = head(row)?;
    let reltuples: f64 = row.try_get(7)?;
    Ok(Table {
        id,
        schema,
        kind: table_kind(&row.try_get::<_, String>(4)?)?,
        persistence: persistence(&row.try_get::<_, String>(5)?)?,
        is_partition: row.try_get(6)?,
        // -1 until the table is first vacuumed or analyzed.
        estimated_rows: (reltuples >= 0.0).then_some(reltuples),
        owner,
        comment,
    })
}

pub(crate) fn view(row: &Row, schema: Oid) -> Result<View, LoadError> {
    let (id, owner, comment) = head(row)?;
    Ok(View {
        id,
        schema,
        owner,
        comment,
    })
}

pub(crate) fn materialized_view(row: &Row, schema: Oid) -> Result<MaterializedView, LoadError> {
    let (id, owner, comment) = head(row)?;
    Ok(MaterializedView {
        id,
        schema,
        is_populated: row.try_get(4)?,
        owner,
        comment,
    })
}

pub(crate) fn sequence(row: &Row, schema: Oid) -> Result<Sequence, LoadError> {
    let (id, owner, comment) = head(row)?;
    let owner_schema: Option<String> = row.try_get(11)?;
    let owner_table: Option<String> = row.try_get(12)?;
    let owner_column: Option<String> = row.try_get(13)?;
    let owned_by = match (owner_schema, owner_table, owner_column) {
        (Some(schema), Some(name), Some(column)) => Some(SequenceOwner {
            table: QualifiedName { schema, name },
            column,
        }),
        _ => None,
    };
    Ok(Sequence {
        id,
        schema,
        data_type: row.try_get(4)?,
        start: row.try_get(5)?,
        increment: row.try_get(6)?,
        min: row.try_get(7)?,
        max: row.try_get(8)?,
        cache: row.try_get(9)?,
        cycles: row.try_get(10)?,
        owned_by,
        owner,
        comment,
    })
}

pub(crate) fn function(row: &Row, schema: Oid) -> Result<Function, LoadError> {
    let (id, owner, comment) = head(row)?;
    Ok(Function {
        id,
        schema,
        kind: function_kind(&row.try_get::<_, String>(4)?)?,
        arguments: row.try_get(5)?,
        result: row.try_get(6)?,
        language: row.try_get(7)?,
        volatility: volatility(&row.try_get::<_, String>(8)?)?,
        security_definer: row.try_get(9)?,
        owner,
        comment,
    })
}

pub(crate) fn data_type(row: &Row, schema: Oid) -> Result<DataType, LoadError> {
    let (id, owner, comment) = head(row)?;
    let code: String = row.try_get(4)?;
    let kind = match code.as_str() {
        "b" => TypeKind::Base,
        "c" => TypeKind::Composite {
            relation: Oid(row.try_get(5)?),
        },
        "d" => TypeKind::Domain(Domain {
            base_type: row
                .try_get::<_, Option<String>>(6)?
                .ok_or_else(|| unexpected("domain base type", "NULL"))?,
            not_null: row.try_get(7)?,
            default: row.try_get(8)?,
            checks: row
                .try_get::<_, Option<Vec<String>>>(9)?
                .unwrap_or_default(),
        }),
        "e" => TypeKind::Enum {
            labels: row
                .try_get::<_, Option<Vec<String>>>(10)?
                .unwrap_or_default(),
        },
        "r" => TypeKind::Range {
            subtype: row
                .try_get::<_, Option<String>>(11)?
                .ok_or_else(|| unexpected("range subtype", "NULL"))?,
        },
        "p" => TypeKind::Pseudo,
        other => return Err(unexpected("typtype", other)),
    };
    Ok(DataType {
        id,
        schema,
        kind,
        owner,
        comment,
    })
}

pub(crate) fn column(row: &Row) -> Result<Column, LoadError> {
    let generated = match generated_kind(&row.try_get::<_, String>(7)?)? {
        Some(kind) => Some(Generated {
            kind,
            expression: row
                .try_get::<_, Option<String>>(8)?
                .ok_or_else(|| unexpected("generation expression", "NULL"))?,
        }),
        None => None,
    };
    Ok(Column {
        position: row.try_get(0)?,
        name: row.try_get(1)?,
        data_type: row.try_get(2)?,
        type_oid: Oid(row.try_get(3)?),
        nullable: row.try_get(4)?,
        default: row.try_get(5)?,
        identity: identity(&row.try_get::<_, String>(6)?)?,
        generated,
        collation: row.try_get(9)?,
        comment: row.try_get(10)?,
    })
}

pub(crate) fn index(row: &Row, table: Oid) -> Result<Index, LoadError> {
    Ok(Index {
        id: ObjectId::new(row.try_get(0)?, row.try_get::<_, String>(1)?),
        table,
        method: row.try_get(2)?,
        is_unique: row.try_get(3)?,
        is_primary: row.try_get(4)?,
        is_valid: row.try_get(5)?,
        nulls_not_distinct: row.try_get(6)?,
        key_columns: row.try_get(7)?,
        included_columns: row.try_get(8)?,
        predicate: row.try_get(9)?,
        definition: row.try_get(10)?,
        comment: row.try_get(11)?,
    })
}

/// The kind, schema and name of a relation, from [`super::catalog::Query::EditRelation`].
pub(crate) fn edit_relation(row: &Row) -> Result<(RelationKind, String, String), LoadError> {
    let kind = match row.try_get::<_, String>(0)?.as_str() {
        "r" => RelationKind::Table,
        "p" => RelationKind::PartitionedTable,
        "v" => RelationKind::View,
        "m" => RelationKind::MaterializedView,
        "f" => RelationKind::ForeignTable,
        _ => RelationKind::Other,
    };
    Ok((kind, row.try_get(1)?, row.try_get(2)?))
}

/// A unique key, from [`super::catalog::Query::EditKeys`].
pub(crate) fn edit_key(row: &Row) -> Result<UniqueKey, LoadError> {
    Ok(UniqueKey {
        name: row.try_get(0)?,
        primary: row.try_get(1)?,
        columns: row.try_get(2)?,
    })
}

pub(crate) fn constraint(row: &Row, table: Oid) -> Result<Constraint, LoadError> {
    let kind = constraint_kind(&row.try_get::<_, String>(2)?)?;
    let foreign_key = if kind == ConstraintKind::ForeignKey {
        let schema: Option<String> = row.try_get(10)?;
        let name: Option<String> = row.try_get(11)?;
        let (Some(schema), Some(name)) = (schema, name) else {
            return Err(unexpected("referenced table", "NULL"));
        };
        Some(ForeignKey {
            table: QualifiedName { schema, name },
            table_oid: Oid(row.try_get(9)?),
            columns: row.try_get(12)?,
            on_update: referential_action(&row.try_get::<_, String>(13)?)?,
            on_delete: referential_action(&row.try_get::<_, String>(14)?)?,
            match_type: match_type(&row.try_get::<_, String>(15)?)?,
        })
    } else {
        None
    };
    Ok(Constraint {
        id: ObjectId::new(row.try_get(0)?, row.try_get::<_, String>(1)?),
        table,
        kind,
        columns: row.try_get(3)?,
        definition: row.try_get(4)?,
        deferrable: row.try_get(5)?,
        initially_deferred: row.try_get(6)?,
        validated: row.try_get(7)?,
        enforced: row.try_get(8)?,
        foreign_key,
        comment: row.try_get(16)?,
    })
}

fn table_kind(code: &str) -> Result<TableKind, LoadError> {
    match code {
        "r" => Ok(TableKind::Ordinary),
        "p" => Ok(TableKind::Partitioned),
        "f" => Ok(TableKind::Foreign),
        other => Err(unexpected("relkind", other)),
    }
}

fn persistence(code: &str) -> Result<Persistence, LoadError> {
    match code {
        "p" => Ok(Persistence::Permanent),
        "u" => Ok(Persistence::Unlogged),
        "t" => Ok(Persistence::Temporary),
        other => Err(unexpected("relpersistence", other)),
    }
}

fn function_kind(code: &str) -> Result<FunctionKind, LoadError> {
    match code {
        "f" => Ok(FunctionKind::Function),
        "p" => Ok(FunctionKind::Procedure),
        "a" => Ok(FunctionKind::Aggregate),
        "w" => Ok(FunctionKind::Window),
        other => Err(unexpected("prokind", other)),
    }
}

fn volatility(code: &str) -> Result<Volatility, LoadError> {
    match code {
        "i" => Ok(Volatility::Immutable),
        "s" => Ok(Volatility::Stable),
        "v" => Ok(Volatility::Volatile),
        other => Err(unexpected("provolatile", other)),
    }
}

fn identity(code: &str) -> Result<Option<Identity>, LoadError> {
    match code {
        "" => Ok(None),
        "a" => Ok(Some(Identity::Always)),
        "d" => Ok(Some(Identity::ByDefault)),
        other => Err(unexpected("attidentity", other)),
    }
}

fn generated_kind(code: &str) -> Result<Option<GeneratedKind>, LoadError> {
    match code {
        "" => Ok(None),
        "s" => Ok(Some(GeneratedKind::Stored)),
        "v" => Ok(Some(GeneratedKind::Virtual)),
        other => Err(unexpected("attgenerated", other)),
    }
}

fn constraint_kind(code: &str) -> Result<ConstraintKind, LoadError> {
    match code {
        "p" => Ok(ConstraintKind::PrimaryKey),
        "u" => Ok(ConstraintKind::Unique),
        "f" => Ok(ConstraintKind::ForeignKey),
        "c" => Ok(ConstraintKind::Check),
        "x" => Ok(ConstraintKind::Exclusion),
        other => Err(unexpected("contype", other)),
    }
}

fn referential_action(code: &str) -> Result<ReferentialAction, LoadError> {
    match code {
        "a" => Ok(ReferentialAction::NoAction),
        "r" => Ok(ReferentialAction::Restrict),
        "c" => Ok(ReferentialAction::Cascade),
        "n" => Ok(ReferentialAction::SetNull),
        "d" => Ok(ReferentialAction::SetDefault),
        other => Err(unexpected("referential action", other)),
    }
}

fn match_type(code: &str) -> Result<MatchType, LoadError> {
    match code {
        "s" => Ok(MatchType::Simple),
        "f" => Ok(MatchType::Full),
        "p" => Ok(MatchType::Partial),
        other => Err(unexpected("confmatchtype", other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(err: LoadError) -> String {
        match err {
            LoadError::Unexpected(what) => what,
            LoadError::Driver(err) => format!("driver: {err}"),
        }
    }

    #[test]
    fn catalog_codes_map_to_the_model() {
        assert_eq!(table_kind("p").ok(), Some(TableKind::Partitioned));
        assert_eq!(table_kind("f").ok(), Some(TableKind::Foreign));
        assert_eq!(persistence("u").ok(), Some(Persistence::Unlogged));
        assert_eq!(persistence("t").ok(), Some(Persistence::Temporary));
        assert_eq!(function_kind("p").ok(), Some(FunctionKind::Procedure));
        assert_eq!(function_kind("a").ok(), Some(FunctionKind::Aggregate));
        assert_eq!(function_kind("w").ok(), Some(FunctionKind::Window));
        assert_eq!(volatility("i").ok(), Some(Volatility::Immutable));
        assert_eq!(volatility("s").ok(), Some(Volatility::Stable));
        assert_eq!(identity("").ok(), Some(None));
        assert_eq!(identity("a").ok(), Some(Some(Identity::Always)));
        assert_eq!(identity("d").ok(), Some(Some(Identity::ByDefault)));
        assert_eq!(generated_kind("v").ok(), Some(Some(GeneratedKind::Virtual)));
        assert_eq!(constraint_kind("x").ok(), Some(ConstraintKind::Exclusion));
        assert_eq!(
            referential_action("r").ok(),
            Some(ReferentialAction::Restrict)
        );
        assert_eq!(
            referential_action("d").ok(),
            Some(ReferentialAction::SetDefault)
        );
        assert_eq!(match_type("f").ok(), Some(MatchType::Full));
        assert_eq!(match_type("p").ok(), Some(MatchType::Partial));
    }

    #[test]
    fn unknown_catalog_codes_are_errors_that_name_the_column() {
        let errors = [
            table_kind("v").err(),
            persistence("x").err(),
            function_kind("x").err(),
            volatility("x").err(),
            identity("x").err(),
            generated_kind("x").err(),
            constraint_kind("n").err(),
            referential_action("x").err(),
            match_type("x").err(),
        ];
        let messages: Vec<_> = errors
            .into_iter()
            .map(|err| err.map(message).unwrap_or_default())
            .collect();
        assert_eq!(
            messages,
            [
                "relkind `v`",
                "relpersistence `x`",
                "prokind `x`",
                "provolatile `x`",
                "attidentity `x`",
                "attgenerated `x`",
                "contype `n`",
                "referential action `x`",
                "confmatchtype `x`",
            ]
        );
    }
}
