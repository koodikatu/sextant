//! Schema introspection: loading the schema model from the catalogs, on the metadata session.
//!
//! An [`Introspector`] belongs to a [`Connection`] and only ever uses its metadata session, so
//! loading metadata can never touch the user's transactions or session state (development rules
//! §3). Every load is one [`Operation`] that can be cancelled with a real cancel request.
//!
//! The model loads lazily, one node at a time: the databases, a page of the schemas, a page of
//! one kind of object in a schema, or the columns, indexes or constraints of one relation.
//! Pages are ordered by name and OID, and a page starts where the previous one ended (keyset
//! pagination), so loading any page of a schema with tens of thousands of tables costs the same.
//!
//! Every load reads the catalogs afresh: refreshing a node is loading it again. Nothing is
//! cached here; the views that show the model keep what they loaded, and the [`ObjectId`]s in
//! it tell them which objects are still there after a refresh.
//!
//! [`ObjectId`]: sextant_core::schema::ObjectId

mod catalog;
mod ddl;
mod decode;

use std::sync::Arc;

use sextant_core::edit::EditTarget;
use sextant_core::schema::{
    Column, Constraint, DataType, Database, Function, Index, MaterializedView, ObjectId, Oid, Page,
    PageRequest, Schema, Sequence, Table, View,
};
use tokio::sync::OnceCell;
use tokio_postgres::types::ToSql;
use tokio_postgres::{Client, Row};

use crate::ddl::{Ddl, DdlObject, Keywords};
use crate::error::QueryError;
use crate::operation::Operation;
use crate::session::{Connection, Session, WorkError};
use catalog::{Catalog, PREPARE_SESSION, Query, SERVER_VERSION};
use decode::LoadError;

/// Loads the schema model of a connection, on its metadata session.
///
/// Cheap to clone; clones share the session. Loads run one at a time on the session, in the
/// order they were started.
#[derive(Clone, Debug)]
pub struct Introspector {
    session: Session,
    catalog: Arc<OnceCell<Catalog>>,
}

impl Connection {
    /// An introspector for this connection. It runs on the metadata session only.
    pub fn introspector(&self) -> Introspector {
        Introspector {
            session: self.metadata().clone(),
            catalog: Arc::new(OnceCell::new()),
        }
    }
}

/// What a catalog query needs besides its SQL.
enum Args {
    None,
    /// The OID of one object, as `$1`.
    Object(Oid),
    Page {
        schema: Option<Oid>,
        request: PageRequest,
    },
}

impl Introspector {
    /// The session the introspector runs on: always the connection's metadata session.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Every database on the server. Only the [current](Database::is_current) one's schemas
    /// can be loaded on this connection.
    pub fn databases(&self) -> Operation<Vec<Database>, QueryError> {
        self.rows(Query::Databases, Args::None, decode::database)
    }

    /// A page of the schemas of the current database. Other sessions' temporary schemas and the
    /// TOAST schemas are left out.
    pub fn schemas(&self, page: PageRequest) -> Operation<Page<Schema>, QueryError> {
        self.page(Query::Schemas, None, page, decode::schema, |s| &s.id)
    }

    /// A page of the tables in `schema`: ordinary, partitioned and foreign tables, and
    /// partitions.
    pub fn tables(&self, schema: Oid, page: PageRequest) -> Operation<Page<Table>, QueryError> {
        self.page(
            Query::Tables,
            Some(schema),
            page,
            move |row| decode::table(row, schema),
            |t| &t.id,
        )
    }

    /// A page of the views in `schema`.
    pub fn views(&self, schema: Oid, page: PageRequest) -> Operation<Page<View>, QueryError> {
        self.page(
            Query::Views,
            Some(schema),
            page,
            move |row| decode::view(row, schema),
            |v| &v.id,
        )
    }

    /// A page of the materialized views in `schema`.
    pub fn materialized_views(
        &self,
        schema: Oid,
        page: PageRequest,
    ) -> Operation<Page<MaterializedView>, QueryError> {
        self.page(
            Query::MaterializedViews,
            Some(schema),
            page,
            move |row| decode::materialized_view(row, schema),
            |v| &v.id,
        )
    }

    /// A page of the sequences in `schema`.
    pub fn sequences(
        &self,
        schema: Oid,
        page: PageRequest,
    ) -> Operation<Page<Sequence>, QueryError> {
        self.page(
            Query::Sequences,
            Some(schema),
            page,
            move |row| decode::sequence(row, schema),
            |s| &s.id,
        )
    }

    /// A page of the functions, procedures and aggregates in `schema`. Overloads come one after
    /// the other, ordered by OID. Functions that are part of another object, such as the
    /// constructors of a range type, are left out.
    pub fn functions(
        &self,
        schema: Oid,
        page: PageRequest,
    ) -> Operation<Page<Function>, QueryError> {
        self.page(
            Query::Functions,
            Some(schema),
            page,
            move |row| decode::function(row, schema),
            |f| &f.id,
        )
    }

    /// A page of the data types in `schema`: base, composite, domain, enum, range and pseudo
    /// types.
    pub fn types(&self, schema: Oid, page: PageRequest) -> Operation<Page<DataType>, QueryError> {
        self.page(
            Query::Types,
            Some(schema),
            page,
            move |row| decode::data_type(row, schema),
            |t| &t.id,
        )
    }

    /// The schemas the user's own sessions search for unqualified names, in order: the
    /// `search_path` that the role's or the database's settings, or the server's
    /// configuration, give a new session, with `$user` replaced by the user's name. Schemas that
    /// don't exist are listed too. `pg_catalog` is only listed where the setting puts it,
    /// although PostgreSQL searches it first otherwise.
    pub fn search_path(&self) -> Operation<Vec<String>, QueryError> {
        let catalog = self.catalog.clone();
        self.session.run(move |client| async move {
            let rows = fetch(&client, &catalog, Query::SearchPath, &Args::None).await?;
            let row = rows
                .first()
                .ok_or_else(|| LoadError::Unexpected("no search_path setting".into()))?;
            let setting: String = row.try_get(0)?;
            let user: String = row.try_get(1)?;
            Ok::<_, LoadError>(crate::complete::parse_search_path(&setting, &user))
        })
    }

    /// The columns of a table, view, materialized view or composite type, in order. Empty if
    /// the relation does not exist (any more).
    pub fn columns(&self, relation: Oid) -> Operation<Vec<Column>, QueryError> {
        self.rows(Query::Columns, Args::Object(relation), decode::column)
    }

    /// The indexes of a table or materialized view, ordered by name.
    pub fn indexes(&self, table: Oid) -> Operation<Vec<Index>, QueryError> {
        self.rows(Query::Indexes, Args::Object(table), move |row| {
            decode::index(row, table)
        })
    }

    /// The constraints of a table, ordered by name. `NOT NULL` is a property of the
    /// [`Column`] instead.
    pub fn constraints(&self, table: Oid) -> Operation<Vec<Constraint>, QueryError> {
        self.rows(Query::Constraints, Args::Object(table), move |row| {
            decode::constraint(row, table)
        })
    }

    /// What editing the rows of relation `relation` needs to know: its kind, name, columns
    /// and unique keys, all read in one operation. `None` if the relation does not exist (any
    /// more). See [`sextant_core::edit`].
    pub fn edit_target(&self, relation: Oid) -> Operation<Option<EditTarget>, QueryError> {
        let catalog = self.catalog.clone();
        self.session.run(move |client| async move {
            let args = Args::Object(relation);
            let rows = fetch(&client, &catalog, Query::EditRelation, &args).await?;
            let Some(row) = rows.first() else {
                return Ok(None);
            };
            let (kind, schema, name) = decode::edit_relation(row)?;
            let columns = fetch(&client, &catalog, Query::Columns, &args)
                .await?
                .iter()
                .map(decode::column)
                .collect::<Result<Vec<_>, _>>()?;
            let keys = fetch(&client, &catalog, Query::EditKeys, &args)
                .await?
                .iter()
                .map(decode::edit_key)
                .collect::<Result<Vec<_>, _>>()?;
            Ok::<_, LoadError>(Some(EditTarget {
                oid: relation,
                schema,
                name,
                kind,
                columns,
                keys,
            }))
        })
    }

    /// The keywords an identifier must be quoted for on this server, to quote names with
    /// [`Keywords::quote`].
    pub fn keywords(&self) -> Operation<Keywords, QueryError> {
        let catalog = self.catalog.clone();
        self.session.run(move |client| async move {
            let rows = fetch(&client, &catalog, Query::Keywords, &Args::None).await?;
            ddl::keywords(&rows)
        })
    }

    /// The DDL of a table, view, materialized view or sequence, as `pg_dump` prints it (see
    /// [`crate::ddl`]). `None` if the relation does not exist (any more).
    pub fn ddl(&self, relation: Oid) -> Operation<Option<Ddl>, QueryError> {
        let catalog = self.catalog.clone();
        self.session
            .run(move |client| async move { ddl::load(&client, &catalog, relation).await })
    }

    /// The DDL of a function, procedure or aggregate, as `pg_dump` prints it (see
    /// [`crate::ddl`]). `None` if the function does not exist (any more).
    pub fn function_ddl(&self, function: Oid) -> Operation<Option<Ddl>, QueryError> {
        let catalog = self.catalog.clone();
        self.session
            .run(move |client| async move { ddl::load_function(&client, &catalog, function).await })
    }

    /// The DDL of a data type, as `pg_dump` prints it (see [`crate::ddl`]). `None` if the type
    /// does not exist (any more).
    pub fn type_ddl(&self, ty: Oid) -> Operation<Option<Ddl>, QueryError> {
        let catalog = self.catalog.clone();
        self.session
            .run(move |client| async move { ddl::load_type(&client, &catalog, ty).await })
    }

    /// The DDL of `object`: [`Introspector::ddl`], [`Introspector::function_ddl`] or
    /// [`Introspector::type_ddl`], depending on its kind.
    pub fn object_ddl(&self, object: DdlObject) -> Operation<Option<Ddl>, QueryError> {
        match object {
            DdlObject::Relation(oid) => self.ddl(oid),
            DdlObject::Function(oid) => self.function_ddl(oid),
            DdlObject::Type(oid) => self.type_ddl(oid),
        }
    }

    fn rows<T, D>(&self, query: Query, args: Args, decode: D) -> Operation<Vec<T>, QueryError>
    where
        T: Send + 'static,
        D: Fn(&Row) -> Result<T, LoadError> + Send + 'static,
    {
        let catalog = self.catalog.clone();
        self.session.run(move |client| async move {
            let rows = fetch(&client, &catalog, query, &args).await?;
            rows.iter().map(decode).collect::<Result<Vec<_>, _>>()
        })
    }

    fn page<T, D>(
        &self,
        query: Query,
        schema: Option<Oid>,
        request: PageRequest,
        decode: D,
        id: fn(&T) -> &ObjectId,
    ) -> Operation<Page<T>, QueryError>
    where
        T: Send + 'static,
        D: Fn(&Row) -> Result<T, LoadError> + Send + 'static,
    {
        let limit = request.effective_limit();
        let catalog = self.catalog.clone();
        let args = Args::Page { schema, request };
        self.session.run(move |client| async move {
            let rows = fetch(&client, &catalog, query, &args).await?;
            let items = rows.iter().map(decode).collect::<Result<Vec<_>, _>>()?;
            Ok::<_, LoadError>(Page::from_overfetch(items, limit, id))
        })
    }
}

/// Runs `query` with `args`, after preparing the session the first time.
async fn fetch(
    client: &Client,
    catalog: &OnceCell<Catalog>,
    query: Query,
    args: &Args,
) -> Result<Vec<Row>, LoadError> {
    let catalog = catalog
        .get_or_try_init(|| async {
            client.batch_execute(PREPARE_SESSION).await?;
            let version: i32 = client.query_one(SERVER_VERSION, &[]).await?.try_get(0)?;
            let version = u32::try_from(version)
                .map_err(|_| LoadError::Unexpected(format!("server version {version}")))?;
            Ok::<_, LoadError>(Catalog::new(version))
        })
        .await?;
    let sql = catalog.sql(query);
    let rows = match args {
        Args::None => client.query(&sql, &[]).await?,
        Args::Object(oid) => client.query(&sql, &[&oid.0]).await?,
        Args::Page { schema, request } => {
            let after = request.after.clone().unwrap_or_default();
            // One more than the limit, to tell whether there is a next page.
            let limit = i64::from(request.effective_limit()) + 1;
            let mut params: Vec<&(dyn ToSql + Sync)> = Vec::with_capacity(4);
            if let Some(schema) = schema {
                params.push(&schema.0);
            }
            params.extend([&after.name as &(dyn ToSql + Sync), &after.oid.0, &limit]);
            client.query(&sql, &params).await?
        }
    };
    Ok(rows)
}

impl WorkError for LoadError {
    fn into_query_error(self, canceled: bool) -> QueryError {
        match self {
            LoadError::Driver(err) => err.into_query_error(canceled),
            LoadError::Unexpected(what) => {
                QueryError::Protocol(format!("unexpected catalog contents: {what}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unexpected_catalog_contents_are_protocol_errors() {
        let err = LoadError::Unexpected("relkind `z`".into()).into_query_error(false);
        assert_eq!(
            err,
            QueryError::Protocol("unexpected catalog contents: relkind `z`".into())
        );
    }
}
