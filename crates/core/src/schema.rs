//! The schema model: what a database contains, as Sextant shows it.
//!
//! The model is loaded lazily, one node at a time, by `sextant-pg` on the metadata session: the
//! databases of the server, the schemas of the current database, each kind of object in a schema
//! (a page at a time, see [`Page`]), and the columns, indexes and constraints of a relation.
//!
//! # Identity
//!
//! Every object carries an [`ObjectId`]: its PostgreSQL OID plus its name. The OID stays the same
//! while the object exists, also across a rename, so a reload can tell a renamed object from a new
//! one. The name is what users see and search for. An object that is dropped and created again
//! gets a new OID, and is a new object. Columns have no OID; they are identified by their
//! relation's OID and their [`Column::position`].
//!
//! Text the server formats, such as data types, defaults and definitions, is kept as PostgreSQL
//! prints it, with names qualified unless they are in `pg_catalog`.

use std::fmt;

/// The number of objects in a page unless asked otherwise.
pub const DEFAULT_PAGE_SIZE: u32 = 1000;

/// The most objects one page may hold.
pub const MAX_PAGE_SIZE: u32 = 10_000;

/// A PostgreSQL object identifier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Oid(pub u32);

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Identifies a database object: its OID and its name.
///
/// Two ids are equal when both the OID and the name are equal. Use [`ObjectId::oid`] to follow
/// an object across a rename.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectId {
    /// The object's OID.
    pub oid: Oid,
    /// The object's name, unquoted and without its schema. For a function, only the name, not
    /// the arguments.
    pub name: String,
}

impl ObjectId {
    /// An id from an OID and a name.
    pub fn new(oid: u32, name: impl Into<String>) -> Self {
        Self {
            oid: Oid(oid),
            name: name.into(),
        }
    }
}

/// A name qualified by its schema, both unquoted.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct QualifiedName {
    /// The schema.
    pub schema: String,
    /// The object's name in the schema.
    pub name: String,
}

/// A database on the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Database {
    /// The database.
    pub id: ObjectId,
    /// The role that owns it.
    pub owner: String,
    /// The character encoding, such as `UTF8`.
    pub encoding: String,
    /// Whether it is a template for new databases, like `template1`.
    pub is_template: bool,
    /// Whether it accepts connections.
    pub allows_connections: bool,
    /// Whether the user has the `CONNECT` privilege on it.
    pub can_connect: bool,
    /// Whether this is the database the connection is open on. Only its schemas can be loaded.
    pub is_current: bool,
    /// The comment on the database.
    pub comment: Option<String>,
}

impl Database {
    /// Whether a user could open it to browse: it accepts connections, the user may connect
    /// to it, and it isn't a template. The current database always can.
    pub fn can_be_opened(&self) -> bool {
        self.is_current || (self.allows_connections && self.can_connect && !self.is_template)
    }
}

/// A schema in the current database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schema {
    /// The schema.
    pub id: ObjectId,
    /// The role that owns it.
    pub owner: String,
    /// Whether PostgreSQL provides it: `pg_catalog` and `information_schema`.
    pub is_system: bool,
    /// The comment on the schema.
    pub comment: Option<String>,
}

/// The kinds of object a schema contains, each loaded separately.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SchemaObjectKind {
    /// Tables, including partitioned and foreign tables.
    Table,
    /// Views.
    View,
    /// Materialized views.
    MaterializedView,
    /// Sequences.
    Sequence,
    /// Functions, procedures and aggregates.
    Function,
    /// Data types.
    Type,
}

/// What kind of table a [`Table`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TableKind {
    /// An ordinary table.
    Ordinary,
    /// A partitioned table: its rows live in its partitions.
    Partitioned,
    /// A foreign table, whose rows live outside the database.
    Foreign,
}

/// How long a relation's contents live.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Persistence {
    /// An ordinary, crash-safe relation.
    Permanent,
    /// Not written to the write-ahead log: fast, but emptied after a crash.
    Unlogged,
    /// Temporary: dropped at the end of its session.
    Temporary,
}

/// A table.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    /// The table.
    pub id: ObjectId,
    /// The OID of its schema.
    pub schema: Oid,
    /// Ordinary, partitioned or foreign.
    pub kind: TableKind,
    /// Permanent, unlogged or temporary.
    pub persistence: Persistence,
    /// Whether it is a partition of a partitioned table.
    pub is_partition: bool,
    /// The planner's estimate of the number of rows, from the last `VACUUM` or `ANALYZE`; `None`
    /// if the table has never been analyzed.
    pub estimated_rows: Option<f64>,
    /// The role that owns it.
    pub owner: String,
    /// The comment on the table.
    pub comment: Option<String>,
}

/// A view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    /// The view.
    pub id: ObjectId,
    /// The OID of its schema.
    pub schema: Oid,
    /// The role that owns it.
    pub owner: String,
    /// The comment on the view.
    pub comment: Option<String>,
}

/// A materialized view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaterializedView {
    /// The materialized view.
    pub id: ObjectId,
    /// The OID of its schema.
    pub schema: Oid,
    /// Whether it holds data. Created `WITH NO DATA` and never refreshed, it can't be queried.
    pub is_populated: bool,
    /// The role that owns it.
    pub owner: String,
    /// The comment on the materialized view.
    pub comment: Option<String>,
}

/// The column a sequence belongs to: dropping the column drops the sequence. Set for `serial`
/// and identity columns, and by `ALTER SEQUENCE … OWNED BY`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SequenceOwner {
    /// The table.
    pub table: QualifiedName,
    /// The column.
    pub column: String,
}

/// A sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sequence {
    /// The sequence.
    pub id: ObjectId,
    /// The OID of its schema.
    pub schema: Oid,
    /// Its data type: `smallint`, `integer` or `bigint`.
    pub data_type: String,
    /// The first value.
    pub start: i64,
    /// The step between values.
    pub increment: i64,
    /// The smallest value.
    pub min: i64,
    /// The largest value.
    pub max: i64,
    /// How many values each session preallocates.
    pub cache: i64,
    /// Whether it starts over after reaching its limit.
    pub cycles: bool,
    /// The column it belongs to, if any.
    pub owned_by: Option<SequenceOwner>,
    /// The role that owns it.
    pub owner: String,
    /// The comment on the sequence.
    pub comment: Option<String>,
}

/// What kind of routine a [`Function`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FunctionKind {
    /// An ordinary function.
    Function,
    /// A procedure, run with `CALL`.
    Procedure,
    /// An aggregate function.
    Aggregate,
    /// A window function.
    Window,
}

/// What a function promises about its results (`IMMUTABLE`, `STABLE` or `VOLATILE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Volatility {
    /// Always the same result for the same arguments.
    Immutable,
    /// The same result within one statement.
    Stable,
    /// Can return anything, and may have side effects.
    Volatile,
}

/// A function, procedure or aggregate. Overloads share a name and differ in their arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Function {
    /// The function. Its name is the bare name, without arguments.
    pub id: ObjectId,
    /// The OID of its schema.
    pub schema: Oid,
    /// Function, procedure, aggregate or window function.
    pub kind: FunctionKind,
    /// The arguments that identify it among its overloads, such as `a integer, b text`.
    pub arguments: String,
    /// What it returns, such as `integer` or `SETOF record`; `None` for a procedure.
    pub result: Option<String>,
    /// The language it is written in, such as `sql` or `plpgsql`.
    pub language: String,
    /// Its volatility.
    pub volatility: Volatility,
    /// Whether it runs with its owner's privileges (`SECURITY DEFINER`).
    pub security_definer: bool,
    /// The role that owns it.
    pub owner: String,
    /// The comment on the function.
    pub comment: Option<String>,
}

/// A domain: a data type with constraints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Domain {
    /// The type it is based on, such as `numeric(10,2)`.
    pub base_type: String,
    /// Whether it rejects `NULL`.
    pub not_null: bool,
    /// Its default value, as an SQL expression.
    pub default: Option<String>,
    /// Its check constraints, such as `CHECK (VALUE > 0)`, ordered by constraint name.
    pub checks: Vec<String>,
}

/// What kind of data type a [`DataType`] is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeKind {
    /// A base type, implemented in C, such as `integer`.
    Base,
    /// A composite type made with `CREATE TYPE … AS (…)`. Its attributes load like a table's
    /// columns, from `relation`.
    Composite {
        /// The relation that holds the attributes.
        relation: Oid,
    },
    /// A domain.
    Domain(Domain),
    /// An enum, with its labels in order.
    Enum {
        /// The labels, in sort order.
        labels: Vec<String>,
    },
    /// A range type.
    Range {
        /// The type of the range's bounds.
        subtype: String,
    },
    /// A pseudo-type, such as `anyelement`.
    Pseudo,
}

/// A data type in a schema. Array types, the row types of tables and views, and the multirange
/// types PostgreSQL creates for each range type are not listed: they come with the object they
/// belong to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataType {
    /// The type.
    pub id: ObjectId,
    /// The OID of its schema.
    pub schema: Oid,
    /// What kind of type it is, with the details of that kind.
    pub kind: TypeKind,
    /// The role that owns it.
    pub owner: String,
    /// The comment on the type.
    pub comment: Option<String>,
}

/// How an identity column generates values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Identity {
    /// `GENERATED ALWAYS AS IDENTITY`: values can only be given with `OVERRIDING SYSTEM VALUE`.
    Always,
    /// `GENERATED BY DEFAULT AS IDENTITY`: a given value wins.
    ByDefault,
}

/// When a generated column is computed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GeneratedKind {
    /// Computed when the row is written, and stored.
    Stored,
    /// Computed when the row is read (PostgreSQL 18 and later).
    Virtual,
}

/// A generated column's expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Generated {
    /// Stored or virtual.
    pub kind: GeneratedKind,
    /// The expression that computes the value.
    pub expression: String,
}

/// A column of a table, view, materialized view or composite type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    /// The column's number in its relation, from 1. Stays the same when other columns are
    /// dropped, so numbers can have gaps.
    pub position: i16,
    /// The column's name.
    pub name: String,
    /// Its data type, with modifiers, such as `character varying(40)`.
    pub data_type: String,
    /// The OID of its data type.
    pub type_oid: Oid,
    /// Whether it accepts `NULL`.
    pub nullable: bool,
    /// Its default value, as an SQL expression.
    pub default: Option<String>,
    /// Whether, and how, it is an identity column.
    pub identity: Option<Identity>,
    /// Whether, and how, it is a generated column.
    pub generated: Option<Generated>,
    /// Its collation, when it differs from its data type's.
    pub collation: Option<String>,
    /// The comment on the column.
    pub comment: Option<String>,
}

/// An index on a table or materialized view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Index {
    /// The index.
    pub id: ObjectId,
    /// The OID of the table it indexes.
    pub table: Oid,
    /// The access method, such as `btree` or `gin`.
    pub method: String,
    /// Whether it enforces uniqueness.
    pub is_unique: bool,
    /// Whether it is the table's primary key.
    pub is_primary: bool,
    /// Whether it can be used. False after a failed `CREATE INDEX CONCURRENTLY`.
    pub is_valid: bool,
    /// Whether `NULL`s count as equal for uniqueness (`NULLS NOT DISTINCT`).
    pub nulls_not_distinct: bool,
    /// The key columns or expressions, in order.
    pub key_columns: Vec<String>,
    /// The non-key columns added with `INCLUDE`.
    pub included_columns: Vec<String>,
    /// The condition of a partial index.
    pub predicate: Option<String>,
    /// The `CREATE INDEX` statement that makes it.
    pub definition: String,
    /// The comment on the index.
    pub comment: Option<String>,
}

/// What kind of constraint a [`Constraint`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConstraintKind {
    /// `PRIMARY KEY`.
    PrimaryKey,
    /// `UNIQUE`.
    Unique,
    /// `FOREIGN KEY`.
    ForeignKey,
    /// `CHECK`.
    Check,
    /// `EXCLUDE`.
    Exclusion,
}

/// What a foreign key does when the referenced row changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReferentialAction {
    /// `NO ACTION`: fail, possibly at the end of the transaction.
    NoAction,
    /// `RESTRICT`: fail at once.
    Restrict,
    /// `CASCADE`: update or delete the referencing rows too.
    Cascade,
    /// `SET NULL`.
    SetNull,
    /// `SET DEFAULT`.
    SetDefault,
}

/// How a multi-column foreign key treats `NULL`s.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MatchType {
    /// `MATCH SIMPLE`, the default: a row with any `NULL` key column is not checked.
    Simple,
    /// `MATCH FULL`: the key columns are all `NULL` or all set.
    Full,
    /// `MATCH PARTIAL`.
    Partial,
}

/// What a foreign key references, and what it does on changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignKey {
    /// The referenced table.
    pub table: QualifiedName,
    /// The OID of the referenced table.
    pub table_oid: Oid,
    /// The referenced columns, in the order of the constraint's columns.
    pub columns: Vec<String>,
    /// What happens when a referenced key is updated.
    pub on_update: ReferentialAction,
    /// What happens when a referenced row is deleted.
    pub on_delete: ReferentialAction,
    /// How `NULL`s in the key are treated.
    pub match_type: MatchType,
}

/// A constraint on a table. `NOT NULL` is not listed here: it is [`Column::nullable`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Constraint {
    /// The constraint.
    pub id: ObjectId,
    /// The OID of its table.
    pub table: Oid,
    /// What kind of constraint it is.
    pub kind: ConstraintKind,
    /// The constrained columns, in order. For a check constraint, the columns it mentions.
    pub columns: Vec<String>,
    /// The constraint as SQL, such as `PRIMARY KEY (id)` or `CHECK (price > 0)`.
    pub definition: String,
    /// Whether checking can be deferred to the end of the transaction.
    pub deferrable: bool,
    /// Whether checking is deferred unless the transaction says otherwise.
    pub initially_deferred: bool,
    /// Whether the existing rows have been checked. False for `NOT VALID` until validated.
    pub validated: bool,
    /// Whether it is checked at all. False for `NOT ENFORCED` (PostgreSQL 18 and later).
    pub enforced: bool,
    /// For a foreign key, what it references.
    pub foreign_key: Option<ForeignKey>,
    /// The comment on the constraint.
    pub comment: Option<String>,
}

/// Any object a schema lists, of one of the [`SchemaObjectKind`]s.
#[derive(Clone, Debug, PartialEq)]
pub enum SchemaObject {
    /// A table.
    Table(Table),
    /// A view.
    View(View),
    /// A materialized view.
    MaterializedView(MaterializedView),
    /// A sequence.
    Sequence(Sequence),
    /// A function, procedure or aggregate.
    Function(Function),
    /// A data type.
    Type(DataType),
}

impl SchemaObject {
    /// The object's id.
    pub fn id(&self) -> &ObjectId {
        match self {
            Self::Table(o) => &o.id,
            Self::View(o) => &o.id,
            Self::MaterializedView(o) => &o.id,
            Self::Sequence(o) => &o.id,
            Self::Function(o) => &o.id,
            Self::Type(o) => &o.id,
        }
    }

    /// The OID of the object's schema.
    pub fn schema(&self) -> Oid {
        match self {
            Self::Table(o) => o.schema,
            Self::View(o) => o.schema,
            Self::MaterializedView(o) => o.schema,
            Self::Sequence(o) => o.schema,
            Self::Function(o) => o.schema,
            Self::Type(o) => o.schema,
        }
    }

    /// Which kind of object it is.
    pub fn kind(&self) -> SchemaObjectKind {
        match self {
            Self::Table(_) => SchemaObjectKind::Table,
            Self::View(_) => SchemaObjectKind::View,
            Self::MaterializedView(_) => SchemaObjectKind::MaterializedView,
            Self::Sequence(_) => SchemaObjectKind::Sequence,
            Self::Function(_) => SchemaObjectKind::Function,
            Self::Type(_) => SchemaObjectKind::Type,
        }
    }

    /// The comment on the object.
    pub fn comment(&self) -> Option<&str> {
        match self {
            Self::Table(o) => o.comment.as_deref(),
            Self::View(o) => o.comment.as_deref(),
            Self::MaterializedView(o) => o.comment.as_deref(),
            Self::Sequence(o) => o.comment.as_deref(),
            Self::Function(o) => o.comment.as_deref(),
            Self::Type(o) => o.comment.as_deref(),
        }
    }

    /// Whether the object has rows that `SELECT * FROM` it can read: a table, a view, or a
    /// materialized view that holds data.
    pub fn has_rows(&self) -> bool {
        match self {
            Self::Table(_) | Self::View(_) => true,
            Self::MaterializedView(view) => view.is_populated,
            Self::Sequence(_) | Self::Function(_) | Self::Type(_) => false,
        }
    }

    /// Whether the object is a relation, with columns: a table, view, materialized view or
    /// composite type. Its columns load from [`SchemaObject::relation`].
    pub fn relation(&self) -> Option<Oid> {
        match self {
            Self::Table(o) => Some(o.id.oid),
            Self::View(o) => Some(o.id.oid),
            Self::MaterializedView(o) => Some(o.id.oid),
            Self::Type(DataType {
                kind: TypeKind::Composite { relation },
                ..
            }) => Some(*relation),
            Self::Sequence(_) | Self::Function(_) | Self::Type(_) => None,
        }
    }
}

/// Where a page of objects starts: after the object with this name and OID.
///
/// Objects are ordered by name, then OID, so the order is stable and a page never repeats or
/// skips an object that existed before and after it was loaded. Names compare byte by byte, as
/// PostgreSQL compares the `name` type.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PageCursor {
    /// The name of the last object of the previous page.
    pub name: String,
    /// Its OID.
    pub oid: Oid,
}

impl PageCursor {
    /// The cursor after `id`.
    pub fn after(id: &ObjectId) -> Self {
        Self {
            name: id.name.clone(),
            oid: id.oid,
        }
    }

    /// Whether an object with this name and OID comes after the cursor.
    pub fn precedes(&self, name: &str, oid: Oid) -> bool {
        (self.name.as_bytes(), self.oid) < (name.as_bytes(), oid)
    }
}

/// Which page of objects to load.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PageRequest {
    /// Load the objects after this cursor; `None` for the first page.
    pub after: Option<PageCursor>,
    /// The most objects to load, between 1 and [`MAX_PAGE_SIZE`].
    pub limit: u32,
}

impl PageRequest {
    /// The first page, with up to `limit` objects (clamped to `1..=MAX_PAGE_SIZE`).
    pub fn first(limit: u32) -> Self {
        Self {
            after: None,
            limit: limit.clamp(1, MAX_PAGE_SIZE),
        }
    }

    /// The page after `cursor`, with up to `limit` objects (clamped to `1..=MAX_PAGE_SIZE`).
    pub fn after(cursor: PageCursor, limit: u32) -> Self {
        Self {
            after: Some(cursor),
            limit: limit.clamp(1, MAX_PAGE_SIZE),
        }
    }

    /// The limit, clamped to `1..=MAX_PAGE_SIZE` even if the field was set out of range.
    pub fn effective_limit(&self) -> u32 {
        self.limit.clamp(1, MAX_PAGE_SIZE)
    }
}

impl Default for PageRequest {
    fn default() -> Self {
        Self::first(DEFAULT_PAGE_SIZE)
    }
}

/// One page of objects, in order.
#[derive(Clone, Debug, PartialEq)]
pub struct Page<T> {
    /// The objects.
    pub items: Vec<T>,
    /// Where the next page starts; `None` if this is the last page.
    pub next: Option<PageCursor>,
}

impl<T> Page<T> {
    /// Builds a page from up to `limit + 1` objects loaded in order: the extra object only shows
    /// that there is a next page, and is dropped. `id` gives each object's identity.
    pub fn from_overfetch(mut items: Vec<T>, limit: u32, id: impl Fn(&T) -> &ObjectId) -> Self {
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        if items.len() <= limit {
            return Self { items, next: None };
        }
        items.truncate(limit);
        let next = items.last().map(|last| PageCursor::after(id(last)));
        Self { items, next }
    }

    /// The request for the next page, with the same limit; `None` after the last page.
    pub fn next_request(&self, limit: u32) -> Option<PageRequest> {
        self.next
            .clone()
            .map(|cursor| PageRequest::after(cursor, limit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn ids_compare_oid_and_name() {
        let id = ObjectId::new(16_384, "orders");
        assert_eq!(id, ObjectId::new(16_384, "orders"));
        assert_ne!(id, ObjectId::new(16_384, "orders_old"), "renamed");
        assert_ne!(
            id,
            ObjectId::new(16_999, "orders"),
            "dropped and created again"
        );
        assert_eq!(id.oid.to_string(), "16384");
    }

    #[test]
    fn only_databases_the_user_can_connect_to_can_be_opened() {
        let database = Database {
            id: ObjectId::new(16_384, "shop"),
            owner: "app".into(),
            encoding: "UTF8".into(),
            is_template: false,
            allows_connections: true,
            can_connect: true,
            is_current: false,
            comment: None,
        };
        assert!(database.can_be_opened());
        let template = Database {
            is_template: true,
            ..database.clone()
        };
        assert!(!template.can_be_opened(), "a template");
        let closed = Database {
            allows_connections: false,
            ..database.clone()
        };
        assert!(!closed.can_be_opened(), "connections not allowed");
        let forbidden = Database {
            can_connect: false,
            ..database.clone()
        };
        assert!(!forbidden.can_be_opened(), "no CONNECT privilege");
        let current = Database {
            is_current: true,
            ..forbidden
        };
        assert!(
            current.can_be_opened(),
            "the current database is open already"
        );
    }

    fn view(populated: bool) -> SchemaObject {
        SchemaObject::MaterializedView(MaterializedView {
            id: ObjectId::new(3, "totals"),
            schema: Oid(9),
            is_populated: populated,
            owner: "app".into(),
            comment: Some("Totals".into()),
        })
    }

    #[test]
    fn schema_objects_tell_their_kind_and_whether_they_have_rows() {
        let table = SchemaObject::Table(Table {
            id: ObjectId::new(1, "orders"),
            schema: Oid(9),
            kind: TableKind::Ordinary,
            persistence: Persistence::Permanent,
            is_partition: false,
            estimated_rows: None,
            owner: "app".into(),
            comment: None,
        });
        assert_eq!(table.kind(), SchemaObjectKind::Table);
        assert_eq!(table.id().name, "orders");
        assert_eq!(table.schema(), Oid(9));
        assert_eq!(table.relation(), Some(Oid(1)));
        assert!(table.has_rows());
        assert_eq!(table.comment(), None);

        assert!(view(true).has_rows());
        assert!(!view(false).has_rows(), "not populated");
        assert_eq!(view(true).kind(), SchemaObjectKind::MaterializedView);
        assert_eq!(view(true).comment(), Some("Totals"));

        let composite = SchemaObject::Type(DataType {
            id: ObjectId::new(5, "address"),
            schema: Oid(9),
            kind: TypeKind::Composite { relation: Oid(6) },
            owner: "app".into(),
            comment: None,
        });
        assert_eq!(composite.relation(), Some(Oid(6)));
        assert!(!composite.has_rows());
        let function = SchemaObject::Function(Function {
            id: ObjectId::new(7, "add"),
            schema: Oid(9),
            kind: FunctionKind::Function,
            arguments: "a integer".into(),
            result: Some("integer".into()),
            language: "sql".into(),
            volatility: Volatility::Immutable,
            security_definer: false,
            owner: "app".into(),
            comment: None,
        });
        assert_eq!(function.relation(), None);
        assert_eq!(function.kind(), SchemaObjectKind::Function);
    }

    #[test]
    fn page_requests_clamp_their_limit() {
        assert_eq!(PageRequest::first(0).limit, 1);
        assert_eq!(PageRequest::first(50_000).limit, MAX_PAGE_SIZE);
        assert_eq!(PageRequest::default().limit, DEFAULT_PAGE_SIZE);
        let request = PageRequest {
            after: None,
            limit: 0,
        };
        assert_eq!(request.effective_limit(), 1);
        let cursor = PageCursor::after(&ObjectId::new(7, "b"));
        assert_eq!(
            PageRequest::after(cursor.clone(), 20),
            PageRequest {
                after: Some(cursor),
                limit: 20
            }
        );
    }

    #[test]
    fn a_short_load_is_the_last_page() {
        let ids = vec![ObjectId::new(1, "a"), ObjectId::new(2, "b")];
        let page = Page::from_overfetch(ids.clone(), 2, |id| id);
        assert_eq!(page.items, ids);
        assert_eq!(page.next, None);
        assert_eq!(page.next_request(2), None);
    }

    #[test]
    fn an_overfetched_load_has_a_next_page() {
        let ids = vec![
            ObjectId::new(1, "a"),
            ObjectId::new(2, "b"),
            ObjectId::new(3, "c"),
        ];
        let page = Page::from_overfetch(ids, 2, |id| id);
        assert_eq!(page.items.len(), 2);
        let cursor = PageCursor {
            name: "b".into(),
            oid: Oid(2),
        };
        assert_eq!(page.next, Some(cursor.clone()));
        assert_eq!(page.next_request(2), Some(PageRequest::after(cursor, 2)));
    }

    #[test]
    fn cursors_order_by_name_bytes_then_oid() {
        let cursor = PageCursor {
            name: "b".into(),
            oid: Oid(5),
        };
        assert!(cursor.precedes("b", Oid(6)));
        assert!(cursor.precedes("c", Oid(1)));
        assert!(cursor.precedes("bb", Oid(1)));
        assert!(!cursor.precedes("b", Oid(5)));
        assert!(!cursor.precedes("a", Oid(9)));
        // Byte order, like PostgreSQL's `name` type: upper case sorts before lower case.
        assert!(!cursor.precedes("Z", Oid(9)));
        assert!(PageCursor::default().precedes("", Oid(1)));
    }

    /// What the catalog query does: the objects after the cursor, in order, `limit + 1` of them.
    fn load(all: &[ObjectId], request: &PageRequest) -> Vec<ObjectId> {
        let after = request.after.clone().unwrap_or_default();
        let mut rows: Vec<_> = all
            .iter()
            .filter(|id| after.precedes(&id.name, id.oid))
            .cloned()
            .collect();
        rows.sort_by(|a, b| (a.name.as_bytes(), a.oid).cmp(&(b.name.as_bytes(), b.oid)));
        rows.truncate(request.effective_limit() as usize + 1);
        rows
    }

    proptest! {
        #[test]
        fn paging_yields_every_object_once_in_order(
            objects in proptest::collection::btree_set(("[a-cA-C_]{0,3}", 1u32..40), 0..60),
            limit in 1u32..12,
        ) {
            let all: Vec<_> = objects
                .iter()
                .map(|(name, oid)| ObjectId::new(*oid, name.clone()))
                .collect();
            let mut expected = all.clone();
            expected.sort_by(|a, b| (a.name.as_bytes(), a.oid).cmp(&(b.name.as_bytes(), b.oid)));

            let mut seen = Vec::new();
            let mut request = Some(PageRequest::first(limit));
            let mut pages = 0;
            while let Some(current) = request {
                let page = Page::from_overfetch(load(&all, &current), limit, |id| id);
                prop_assert!(page.items.len() <= limit as usize);
                seen.extend(page.items.iter().cloned());
                request = page.next_request(limit);
                pages += 1;
                prop_assert!(pages <= all.len() + 1, "paging does not end");
            }
            prop_assert_eq!(seen, expected);
        }
    }
}
