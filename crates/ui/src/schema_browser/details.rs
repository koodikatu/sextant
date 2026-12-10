//! What the details panel shows about the selected object: its columns, keys, indexes and
//! generated DDL, loaded together as one cancellable load.

use std::sync::Arc;

use sextant_core::schema::{Column, Constraint, ConstraintKind, Index, SchemaObject, TypeKind};
use sextant_pg::QueryError;
use sextant_pg::ddl::{Ddl, DdlObject};

use crate::schema_model::{Load, SchemaSource};

/// The details of one object.
#[derive(Clone, Debug, PartialEq)]
pub struct Details {
    /// The object.
    pub object: SchemaObject,
    /// Its columns, for a table, view, materialized view or composite type.
    pub columns: Vec<Column>,
    /// Its constraints, for a table.
    pub constraints: Vec<Constraint>,
    /// Its indexes, for a table or materialized view.
    pub indexes: Vec<Index>,
    /// Its DDL; `None` for an object that is gone.
    pub ddl: Option<Ddl>,
}

impl Details {
    /// The primary key, if there is one.
    pub fn primary_key(&self) -> Option<&Constraint> {
        self.constraints
            .iter()
            .find(|c| c.kind == ConstraintKind::PrimaryKey)
    }

    /// The foreign keys, in name order.
    pub fn foreign_keys(&self) -> impl Iterator<Item = &Constraint> {
        self.constraints
            .iter()
            .filter(|c| c.kind == ConstraintKind::ForeignKey)
    }

    /// The unique, check and exclusion constraints, in name order.
    pub fn other_constraints(&self) -> impl Iterator<Item = &Constraint> {
        self.constraints.iter().filter(|c| {
            !matches!(
                c.kind,
                ConstraintKind::PrimaryKey | ConstraintKind::ForeignKey
            )
        })
    }

    /// The generated DDL text, when there is some.
    pub fn ddl_text(&self) -> Option<&str> {
        match &self.ddl {
            Some(Ddl::Sql(sql)) => Some(sql),
            _ => None,
        }
    }
}

/// Where the details of the selected object stand.
#[derive(Clone, Debug, PartialEq)]
pub enum DetailsState {
    /// Being loaded.
    Loading(SchemaObject),
    /// Loaded.
    Loaded(Box<Details>),
    /// The load failed, with this message.
    Failed(SchemaObject, String),
}

impl DetailsState {
    /// The object the details are about.
    pub fn object(&self) -> &SchemaObject {
        match self {
            Self::Loading(object) | Self::Failed(object, _) => object,
            Self::Loaded(details) => &details.object,
        }
    }
}

/// What to load for an object.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Parts {
    columns: bool,
    constraints: bool,
    indexes: bool,
    ddl: bool,
}

fn parts(object: &SchemaObject) -> Parts {
    match object {
        SchemaObject::Table(_) => Parts {
            columns: true,
            constraints: true,
            indexes: true,
            ddl: true,
        },
        SchemaObject::View(_) => Parts {
            columns: true,
            ddl: true,
            ..Parts::default()
        },
        SchemaObject::MaterializedView(_) => Parts {
            columns: true,
            indexes: true,
            ddl: true,
            ..Parts::default()
        },
        SchemaObject::Sequence(_) => Parts {
            ddl: true,
            ..Parts::default()
        },
        SchemaObject::Type(ty) => Parts {
            columns: matches!(ty.kind, TypeKind::Composite { .. }),
            ddl: true,
            ..Parts::default()
        },
        SchemaObject::Function(_) => Parts {
            ddl: true,
            ..Parts::default()
        },
    }
}

/// What to load the DDL of for `object`: relations, functions and types each have OIDs of
/// their own.
fn ddl_object(object: &SchemaObject) -> DdlObject {
    let oid = object.id().oid;
    match object {
        SchemaObject::Function(_) => DdlObject::Function(oid),
        SchemaObject::Type(_) => DdlObject::Type(oid),
        SchemaObject::Table(_)
        | SchemaObject::View(_)
        | SchemaObject::MaterializedView(_)
        | SchemaObject::Sequence(_) => DdlObject::Relation(oid),
    }
}

/// Starts loading the details of `object` from `source`. The parts start at once, one after the
/// other on the metadata session; cancelling cancels them all.
pub fn load(source: &dyn SchemaSource, object: SchemaObject) -> Load<Details> {
    let parts = parts(&object);
    let relation = object.relation();
    let oid = object.id().oid;
    let optional = |wanted: bool| wanted.then_some(()).and(relation);
    let columns = optional(parts.columns).map(|relation| source.columns(relation));
    let constraints = parts.constraints.then(|| source.constraints(oid));
    let indexes = parts.indexes.then(|| source.indexes(oid));
    let ddl = parts.ddl.then(|| source.ddl(ddl_object(&object)));
    let cancels: Vec<_> = [
        columns.as_ref().map(|l| l.cancel.clone()),
        constraints.as_ref().map(|l| l.cancel.clone()),
        indexes.as_ref().map(|l| l.cancel.clone()),
        ddl.as_ref().map(|l| l.cancel.clone()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let result = async move {
        Ok::<_, QueryError>(Details {
            columns: optional_result(columns).await?.unwrap_or_default(),
            constraints: optional_result(constraints).await?.unwrap_or_default(),
            indexes: optional_result(indexes).await?.unwrap_or_default(),
            ddl: optional_result(ddl).await?.flatten(),
            object,
        })
    };
    Load {
        result: Box::pin(result),
        cancel: Arc::new(move || cancels.iter().for_each(|cancel| cancel())),
    }
}

async fn optional_result<T>(load: Option<Load<T>>) -> Result<Option<T>, QueryError> {
    match load {
        Some(load) => load.result.await.map(Some),
        None => Ok(None),
    }
}
