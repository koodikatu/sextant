//! Where the schema model loads from: the connection's [`Introspector`], or a stand-in in
//! tests. Every load can be cancelled.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use sextant_core::schema::{
    Column, Constraint, Database, Index, Oid, Page, PageRequest, Schema, SchemaObject,
    SchemaObjectKind,
};
use sextant_pg::ddl::{Ddl, DdlObject, Keywords};
use sextant_pg::{Introspector, Operation, QueryError};

/// A load in progress: its result, and how to cancel it.
pub struct Load<T> {
    /// Resolves to the result. Awaitable on any executor.
    pub result: Pin<Box<dyn Future<Output = Result<T, QueryError>> + Send>>,
    /// Cancels the load: with a real cancel request when it is running on the server.
    pub cancel: Arc<dyn Fn() + Send + Sync>,
}

impl<T: Send + 'static> Load<T> {
    /// A load that is the operation `operation`, with its output turned into `T` by `map`.
    pub fn from_operation<U: Send + 'static>(
        operation: Operation<U, QueryError>,
        map: impl FnOnce(U) -> T + Send + 'static,
    ) -> Self {
        let handle = operation.cancel_handle();
        Self {
            result: Box::pin(async move { operation.await.map(map) }),
            cancel: Arc::new(move || handle.cancel()),
        }
    }

    /// This load, with its result turned into `U` by `map`.
    pub fn map<U: Send + 'static>(self, map: impl FnOnce(T) -> U + Send + 'static) -> Load<U> {
        let result = self.result;
        Load {
            result: Box::pin(async move { result.await.map(map) }),
            cancel: self.cancel,
        }
    }

    /// A load that is already done.
    pub fn ready(result: Result<T, QueryError>) -> Self {
        Self {
            result: Box::pin(std::future::ready(result)),
            cancel: Arc::new(|| {}),
        }
    }
}

/// What the schema model and the schema browser load. Each method starts one load.
pub trait SchemaSource: 'static {
    /// The keywords names must be quoted for.
    fn keywords(&self) -> Load<Keywords>;
    /// The schemas of the session's default search path, in order.
    fn search_path(&self) -> Load<Vec<String>>;
    /// The databases of the server.
    fn databases(&self) -> Load<Vec<Database>>;
    /// A page of the schemas.
    fn schemas(&self, page: PageRequest) -> Load<Page<Schema>>;
    /// A page of the objects of `kind` in `schema`.
    fn objects(
        &self,
        schema: Oid,
        kind: SchemaObjectKind,
        page: PageRequest,
    ) -> Load<Page<SchemaObject>>;
    /// The columns of a relation.
    fn columns(&self, relation: Oid) -> Load<Vec<Column>>;
    /// The constraints of a table.
    fn constraints(&self, table: Oid) -> Load<Vec<Constraint>>;
    /// The indexes of a table or materialized view.
    fn indexes(&self, table: Oid) -> Load<Vec<Index>>;
    /// The DDL of a relation, function or data type.
    fn ddl(&self, object: DdlObject) -> Load<Option<Ddl>>;
}

fn objects<T: Send + 'static>(
    operation: Operation<Page<T>, QueryError>,
    wrap: fn(T) -> SchemaObject,
) -> Load<Page<SchemaObject>> {
    Load::from_operation(operation, move |page: Page<T>| Page {
        items: page.items.into_iter().map(wrap).collect(),
        next: page.next,
    })
}

impl SchemaSource for Introspector {
    fn keywords(&self) -> Load<Keywords> {
        Load::from_operation(Introspector::keywords(self), |keywords| keywords)
    }

    fn search_path(&self) -> Load<Vec<String>> {
        Load::from_operation(Introspector::search_path(self), |path| path)
    }

    fn databases(&self) -> Load<Vec<Database>> {
        Load::from_operation(Introspector::databases(self), |databases| databases)
    }

    fn schemas(&self, page: PageRequest) -> Load<Page<Schema>> {
        Load::from_operation(Introspector::schemas(self, page), |page| page)
    }

    fn objects(
        &self,
        schema: Oid,
        kind: SchemaObjectKind,
        page: PageRequest,
    ) -> Load<Page<SchemaObject>> {
        match kind {
            SchemaObjectKind::Table => objects(self.tables(schema, page), SchemaObject::Table),
            SchemaObjectKind::View => objects(self.views(schema, page), SchemaObject::View),
            SchemaObjectKind::MaterializedView => objects(
                self.materialized_views(schema, page),
                SchemaObject::MaterializedView,
            ),
            SchemaObjectKind::Sequence => {
                objects(self.sequences(schema, page), SchemaObject::Sequence)
            }
            SchemaObjectKind::Function => {
                objects(self.functions(schema, page), SchemaObject::Function)
            }
            SchemaObjectKind::Type => objects(self.types(schema, page), SchemaObject::Type),
        }
    }

    fn columns(&self, relation: Oid) -> Load<Vec<Column>> {
        Load::from_operation(Introspector::columns(self, relation), |columns| columns)
    }

    fn constraints(&self, table: Oid) -> Load<Vec<Constraint>> {
        Load::from_operation(Introspector::constraints(self, table), |constraints| {
            constraints
        })
    }

    fn indexes(&self, table: Oid) -> Load<Vec<Index>> {
        Load::from_operation(Introspector::indexes(self, table), |indexes| indexes)
    }

    fn ddl(&self, object: DdlObject) -> Load<Option<Ddl>> {
        Load::from_operation(Introspector::object_ddl(self, object), |ddl| ddl)
    }
}
