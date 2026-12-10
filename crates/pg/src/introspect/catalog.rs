//! The catalog queries, and every difference between PostgreSQL versions that they depend on.
//!
//! This module is the one place that knows which catalog columns exist in which version. A
//! query is written once, for every supported version; where a version lacks a column, the
//! query reads a constant instead. The generated SQL is snapshot-tested for every version that
//! makes a difference.
//!
//! The queries rely on the metadata session's `search_path` being `pg_catalog, pg_temp` (see
//! [`PREPARE_SESSION`]): built-in functions and catalogs resolve to `pg_catalog` whatever the
//! user's schemas contain, and the server qualifies the names it prints unless they are in
//! `pg_catalog`, as `pg_dump` does.

/// Run once on the metadata session before the first query: no user-defined object can shadow
/// a catalog or built-in function.
pub(crate) const PREPARE_SESSION: &str = "SET search_path = pg_catalog, pg_temp";

/// Reads the server's version, as a number such as `170002` for 17.2.
pub(crate) const SERVER_VERSION: &str = "SELECT current_setting('server_version_num')::int4";

/// The catalog queries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Query {
    /// Every database on the server. No parameters.
    Databases,
    /// A page of schemas: `$1` cursor name, `$2` cursor OID, `$3` limit.
    Schemas,
    /// A page of tables: `$1` schema OID, `$2` cursor name, `$3` cursor OID, `$4` limit.
    Tables,
    /// A page of views, with the parameters of [`Query::Tables`].
    Views,
    /// A page of materialized views, with the parameters of [`Query::Tables`].
    MaterializedViews,
    /// A page of sequences, with the parameters of [`Query::Tables`].
    Sequences,
    /// A page of functions, with the parameters of [`Query::Tables`].
    Functions,
    /// A page of data types, with the parameters of [`Query::Tables`].
    Types,
    /// The columns of a relation: `$1` relation OID.
    Columns,
    /// The indexes of a table: `$1` table OID.
    Indexes,
    /// The constraints of a table: `$1` table OID.
    Constraints,
    /// The `search_path` a new session of the user gets, and the user's name. No parameters.
    SearchPath,
    /// The keywords an identifier must be quoted for. No parameters.
    Keywords,
    /// For DDL: what kind of relation `$1` is, its name, options, comment and definition.
    DdlRelation,
    /// For DDL: the columns of relation `$1`, as `pg_dump` reads them.
    DdlColumns,
    /// For DDL: the constraints of table `$1`, as `pg_dump` reads them.
    DdlConstraints,
    /// For DDL: the indexes of relation `$1` that don't belong to a constraint.
    DdlIndexes,
    /// For DDL: the sequences owned by the columns of table `$1`, or sequence `$1` itself.
    DdlSequences,
    /// For DDL: function, procedure or aggregate `$1`, as `pg_dump` reads a function.
    DdlFunction,
    /// For DDL: what `pg_dump` reads about aggregate `$1`.
    DdlAggregate,
    /// For DDL: data type `$1`: its name, kind, comment and, for an enum, its labels.
    DdlType,
    /// For DDL: the attributes of composite type `$1`.
    DdlCompositeAttributes,
    /// For DDL: domain `$1`.
    DdlDomain,
    /// For DDL: the constraints of domain `$1`, as `pg_dump` reads them.
    DdlDomainConstraints,
    /// For DDL: range type `$1`.
    DdlRange,
    /// For DDL: base type `$1`.
    DdlBase,
    /// For editing rows: what kind of relation `$1` is, its schema and its name.
    EditRelation,
    /// For editing rows: the unique keys of table `$1` that can find a row, primary key first.
    EditKeys,
}

impl Query {
    /// Every query, for tests.
    #[cfg(test)]
    pub(crate) const ALL: [Query; 28] = [
        Query::Databases,
        Query::Schemas,
        Query::Tables,
        Query::Views,
        Query::MaterializedViews,
        Query::Sequences,
        Query::Functions,
        Query::Types,
        Query::Columns,
        Query::Indexes,
        Query::Constraints,
        Query::SearchPath,
        Query::Keywords,
        Query::DdlRelation,
        Query::DdlColumns,
        Query::DdlConstraints,
        Query::DdlIndexes,
        Query::DdlSequences,
        Query::DdlFunction,
        Query::DdlAggregate,
        Query::DdlType,
        Query::DdlCompositeAttributes,
        Query::DdlDomain,
        Query::DdlDomainConstraints,
        Query::DdlRange,
        Query::DdlBase,
        Query::EditRelation,
        Query::EditKeys,
    ];
}

/// What the server's catalogs contain, by version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Catalog {
    /// `server_version_num`, such as `170002`.
    version: u32,
}

impl Catalog {
    /// The catalog of a server with this `server_version_num`.
    pub(crate) fn new(server_version_num: u32) -> Self {
        Self {
            version: server_version_num,
        }
    }

    /// The major version, such as 17.
    pub(crate) fn major(self) -> u32 {
        self.version / 10_000
    }

    /// `pg_index.indnullsnotdistinct`: PostgreSQL 15 and later.
    fn has_nulls_not_distinct(self) -> bool {
        self.major() >= 15
    }

    /// `pg_constraint.conenforced` (`NOT ENFORCED` constraints): PostgreSQL 18 and later.
    fn has_enforced_flag(self) -> bool {
        self.major() >= 18
    }

    /// Named `NOT NULL` constraints in `pg_constraint`: PostgreSQL 18 and later.
    fn has_not_null_constraints(self) -> bool {
        self.major() >= 18
    }

    /// `NOT NULL` constraints of domains in `pg_constraint`: PostgreSQL 17 and later.
    fn has_domain_not_null_constraints(self) -> bool {
        self.major() >= 17
    }

    /// The SQL of `query` for this server.
    pub(crate) fn sql(self, query: Query) -> String {
        let nulls_not_distinct = if self.has_nulls_not_distinct() {
            "i.indnullsnotdistinct"
        } else {
            "false"
        };
        let enforced = if self.has_enforced_flag() {
            "con.conenforced"
        } else {
            "true"
        };
        match query {
            Query::Databases => DATABASES.to_owned(),
            Query::Schemas => SCHEMAS.to_owned(),
            Query::Tables => relations("'r', 'p', 'f'", TABLE_COLUMNS),
            Query::Views => relations("'v'", VIEW_COLUMNS),
            Query::MaterializedViews => relations("'m'", MATERIALIZED_VIEW_COLUMNS),
            Query::Sequences => SEQUENCES.to_owned(),
            Query::Functions => FUNCTIONS.to_owned(),
            Query::Types => TYPES.to_owned(),
            Query::Columns => COLUMNS.to_owned(),
            Query::Indexes => INDEXES.replace("{nulls_not_distinct}", nulls_not_distinct),
            Query::Constraints => CONSTRAINTS.replace("{enforced}", enforced),
            Query::SearchPath => SEARCH_PATH.to_owned(),
            Query::Keywords => KEYWORDS.to_owned(),
            Query::DdlRelation => DDL_RELATION.to_owned(),
            Query::DdlColumns => {
                let not_null_name = if self.has_not_null_constraints() {
                    DDL_NOT_NULL_NAME
                } else {
                    "NULL::text"
                };
                let not_null_local = if self.has_not_null_constraints() {
                    DDL_NOT_NULL_LOCAL
                } else {
                    "false"
                };
                DDL_COLUMNS
                    .replace("{not_null_name}", not_null_name)
                    .replace("{not_null_local}", not_null_local)
            }
            Query::DdlConstraints => DDL_CONSTRAINTS.to_owned(),
            Query::DdlIndexes => DDL_INDEXES.to_owned(),
            Query::DdlSequences => DDL_SEQUENCES.to_owned(),
            Query::DdlFunction => DDL_FUNCTION.to_owned(),
            Query::DdlAggregate => DDL_AGGREGATE.to_owned(),
            Query::DdlType => DDL_TYPE.to_owned(),
            Query::DdlCompositeAttributes => DDL_COMPOSITE_ATTRIBUTES.to_owned(),
            Query::DdlDomain => DDL_DOMAIN.to_owned(),
            Query::DdlDomainConstraints => {
                let kinds = if self.has_domain_not_null_constraints() {
                    "'c', 'n'"
                } else {
                    "'c'"
                };
                DDL_DOMAIN_CONSTRAINTS.replace("{kinds}", kinds)
            }
            Query::DdlRange => DDL_RANGE.to_owned(),
            Query::DdlBase => DDL_BASE.to_owned(),
            Query::EditRelation => EDIT_RELATION.to_owned(),
            Query::EditKeys => EDIT_KEYS.to_owned(),
        }
    }
}

/// `reset_val` is the value the session started with, from the role's and the database's
/// settings or the server's configuration: what the user's own sessions use, unaffected by the
/// `SET` in [`PREPARE_SESSION`].
const SEARCH_PATH: &str = "\
SELECT reset_val, current_user::text
FROM pg_settings
WHERE name = 'search_path'";

const DATABASES: &str = "\
SELECT d.oid, d.datname::text, pg_get_userbyid(d.datdba)::text,
       pg_encoding_to_char(d.encoding)::text, d.datistemplate, d.datallowconn,
       has_database_privilege(d.oid, 'CONNECT'),
       d.datname = current_database(), shobj_description(d.oid, 'pg_database')
FROM pg_database d
ORDER BY d.datname, d.oid";

// Other sessions' temporary schemas, and the TOAST schemas, hold nothing to browse.
const SCHEMAS: &str = "\
SELECT n.oid, n.nspname::text, pg_get_userbyid(n.nspowner)::text,
       n.nspname IN ('pg_catalog', 'information_schema'), obj_description(n.oid, 'pg_namespace')
FROM pg_namespace n
WHERE n.nspname <> 'pg_toast'
  AND n.nspname NOT LIKE 'pg\\_temp\\_%'
  AND n.nspname NOT LIKE 'pg\\_toast\\_temp\\_%'
  AND (n.nspname, n.oid) > ($1, $2)
ORDER BY n.nspname, n.oid
LIMIT $3";

const TABLE_COLUMNS: &str = "c.relkind::text, c.relpersistence::text, c.relispartition, \
                             c.reltuples::float8";
const VIEW_COLUMNS: &str = "NULL::text";
const MATERIALIZED_VIEW_COLUMNS: &str = "c.relispopulated";

/// A page of the relations of the given kinds in a schema. Every row starts with the OID, the
/// name, the owner and the comment, followed by `columns`.
fn relations(kinds: &str, columns: &str) -> String {
    format!(
        "\
SELECT c.oid, c.relname::text, pg_get_userbyid(c.relowner)::text,
       obj_description(c.oid, 'pg_class'), {columns}
FROM pg_class c
WHERE c.relnamespace = $1
  AND c.relkind IN ({kinds})
  AND (c.relname, c.oid) > ($2, $3)
ORDER BY c.relname, c.oid
LIMIT $4"
    )
}

// The owning column, if any, comes from the sequence's automatic (`serial`, `OWNED BY`) or
// internal (identity column) dependency on it.
const SEQUENCES: &str = "\
SELECT c.oid, c.relname::text, pg_get_userbyid(c.relowner)::text,
       obj_description(c.oid, 'pg_class'), format_type(s.seqtypid, NULL), s.seqstart,
       s.seqincrement, s.seqmin, s.seqmax, s.seqcache, s.seqcycle, owner_ns.nspname::text,
       owner_rel.relname::text, owner_att.attname::text
FROM pg_class c
JOIN pg_sequence s ON s.seqrelid = c.oid
LEFT JOIN pg_depend d
       ON d.classid = 'pg_class'::regclass AND d.objid = c.oid AND d.objsubid = 0
      AND d.refclassid = 'pg_class'::regclass AND d.refobjsubid > 0 AND d.deptype IN ('a', 'i')
LEFT JOIN pg_class owner_rel ON owner_rel.oid = d.refobjid
LEFT JOIN pg_namespace owner_ns ON owner_ns.oid = owner_rel.relnamespace
LEFT JOIN pg_attribute owner_att
       ON owner_att.attrelid = d.refobjid AND owner_att.attnum = d.refobjsubid
WHERE c.relnamespace = $1
  AND c.relkind = 'S'
  AND (c.relname, c.oid) > ($2, $3)
ORDER BY c.relname, c.oid
LIMIT $4";

// Functions that are part of another object, such as the constructors of a range type, come
// with that object.
const FUNCTIONS: &str = "\
SELECT p.oid, p.proname::text, pg_get_userbyid(p.proowner)::text,
       obj_description(p.oid, 'pg_proc'), p.prokind::text,
       pg_get_function_identity_arguments(p.oid),
       CASE WHEN p.prokind <> 'p' THEN pg_get_function_result(p.oid) END,
       l.lanname::text, p.provolatile::text, p.prosecdef
FROM pg_proc p
JOIN pg_language l ON l.oid = p.prolang
WHERE p.pronamespace = $1
  AND NOT EXISTS (
      SELECT 1 FROM pg_depend d
      WHERE d.classid = 'pg_proc'::regclass AND d.objid = p.oid AND d.deptype = 'i')
  AND (p.proname, p.oid) > ($2, $3)
ORDER BY p.proname, p.oid
LIMIT $4";

// Array types, the row types of tables and views, and multiranges come with the object they
// belong to, so they are left out.
const TYPES: &str = "\
SELECT t.oid, t.typname::text, pg_get_userbyid(t.typowner)::text,
       obj_description(t.oid, 'pg_type'), t.typtype::text, t.typrelid,
       CASE WHEN t.typtype = 'd' THEN format_type(t.typbasetype, t.typtypmod) END,
       t.typnotnull, t.typdefault,
       CASE WHEN t.typtype = 'd' THEN ARRAY(
           SELECT pg_get_constraintdef(con.oid, true)
           FROM pg_constraint con
           WHERE con.contypid = t.oid AND con.contype = 'c'
           ORDER BY con.conname, con.oid) END,
       CASE WHEN t.typtype = 'e' THEN ARRAY(
           SELECT e.enumlabel::text
           FROM pg_enum e
           WHERE e.enumtypid = t.oid
           ORDER BY e.enumsortorder) END,
       (SELECT format_type(r.rngsubtype, NULL) FROM pg_range r WHERE r.rngtypid = t.oid)
FROM pg_type t
LEFT JOIN pg_class c ON c.oid = t.typrelid
WHERE t.typnamespace = $1
  AND t.typtype IN ('b', 'c', 'd', 'e', 'r', 'p')
  AND (t.typrelid = 0 OR c.relkind = 'c')
  AND NOT EXISTS (SELECT 1 FROM pg_type elem WHERE elem.typarray = t.oid)
  AND (t.typname, t.oid) > ($2, $3)
ORDER BY t.typname, t.oid
LIMIT $4";

// A generated column keeps its expression where other columns keep their default. The
// collation is only shown when it differs from the data type's.
const COLUMNS: &str = "\
SELECT a.attnum, a.attname::text, format_type(a.atttypid, a.atttypmod), a.atttypid,
       NOT a.attnotnull,
       CASE WHEN a.attgenerated = '' THEN pg_get_expr(d.adbin, d.adrelid, true) END,
       a.attidentity::text, a.attgenerated::text,
       CASE WHEN a.attgenerated <> '' THEN pg_get_expr(d.adbin, d.adrelid, true) END,
       CASE WHEN a.attcollation <> t.typcollation THEN coll.collname::text END,
       col_description(a.attrelid, a.attnum)
FROM pg_attribute a
JOIN pg_type t ON t.oid = a.atttypid
LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
LEFT JOIN pg_collation coll ON coll.oid = a.attcollation
WHERE a.attrelid = $1
  AND a.attnum > 0
  AND NOT a.attisdropped
ORDER BY a.attnum";

const INDEXES: &str = "\
SELECT ic.oid, ic.relname::text, am.amname::text, i.indisunique, i.indisprimary, i.indisvalid,
       {nulls_not_distinct},
       ARRAY(SELECT pg_get_indexdef(i.indexrelid, k, true)
             FROM generate_series(1, i.indnkeyatts::int4) AS k ORDER BY k),
       ARRAY(SELECT pg_get_indexdef(i.indexrelid, k, true)
             FROM generate_series(i.indnkeyatts::int4 + 1, i.indnatts::int4) AS k ORDER BY k),
       pg_get_expr(i.indpred, i.indrelid, true), pg_get_indexdef(i.indexrelid),
       obj_description(ic.oid, 'pg_class')
FROM pg_index i
JOIN pg_class ic ON ic.oid = i.indexrelid
JOIN pg_am am ON am.oid = ic.relam
WHERE i.indrelid = $1
ORDER BY ic.relname, ic.oid";

const EDIT_RELATION: &str = "\
SELECT c.relkind::text, n.nspname::text, c.relname::text
FROM pg_class c
JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE c.oid = $1";

// Only indexes that find one row by plain column values: unique, usable, without a condition
// and without expressions. `INCLUDE` columns are not part of the key. Whether the key's columns
// are `NOT NULL` is decided with the table's columns.
const EDIT_KEYS: &str = "\
SELECT ic.relname::text, i.indisprimary,
       ARRAY(SELECT i.indkey[k] FROM generate_series(0, i.indnkeyatts - 1) AS k ORDER BY k)
FROM pg_index i
JOIN pg_class ic ON ic.oid = i.indexrelid
WHERE i.indrelid = $1
  AND i.indisunique
  AND i.indisvalid
  AND i.indpred IS NULL
  AND i.indexprs IS NULL
ORDER BY i.indisprimary DESC, i.indnkeyatts, ic.relname, ic.oid";

// Left out: `NOT NULL` constraints (in `pg_constraint` from PostgreSQL 18; the column's
// nullability shows them on every version), constraint triggers, and the copies of a foreign
// key PostgreSQL keeps on the referencing table for each partition of a partitioned referenced
// table (their parent constraint is on the same table).
const CONSTRAINTS: &str = "\
SELECT con.oid, con.conname::text, con.contype::text,
       ARRAY(SELECT a.attname::text
             FROM unnest(con.conkey) WITH ORDINALITY AS k(attnum, ord)
             JOIN pg_attribute a ON a.attrelid = con.conrelid AND a.attnum = k.attnum
             ORDER BY k.ord),
       pg_get_constraintdef(con.oid, true), con.condeferrable, con.condeferred,
       con.convalidated, {enforced}, con.confrelid, ref_ns.nspname::text, ref.relname::text,
       ARRAY(SELECT a.attname::text
             FROM unnest(con.confkey) WITH ORDINALITY AS k(attnum, ord)
             JOIN pg_attribute a ON a.attrelid = con.confrelid AND a.attnum = k.attnum
             ORDER BY k.ord),
       con.confupdtype::text, con.confdeltype::text, con.confmatchtype::text,
       obj_description(con.oid, 'pg_constraint')
FROM pg_constraint con
LEFT JOIN pg_class ref ON ref.oid = con.confrelid
LEFT JOIN pg_namespace ref_ns ON ref_ns.oid = ref.relnamespace
WHERE con.conrelid = $1
  AND con.contype IN ('p', 'u', 'f', 'c', 'x')
  AND NOT EXISTS (
      SELECT 1 FROM pg_constraint parent
      WHERE parent.oid = con.conparentid AND parent.conrelid = con.conrelid)
ORDER BY con.conname, con.oid";

// Unreserved keywords can be used as names without quotes.
const KEYWORDS: &str = "SELECT word FROM pg_get_keywords() WHERE catcode <> 'U' ORDER BY word";

// The DDL queries read what `pg_dump` reads, the way it reads it: expressions and definitions
// come from the server's functions without their pretty-printing flag, as `pg_dump` calls
// them. A view's check option is kept in its options, from which `pg_dump` takes it out.
const DDL_RELATION: &str = "\
SELECT n.nspname::text, c.relname::text, c.relkind::text, c.relpersistence::text,
       c.relispartition,
       coalesce(array_remove(array_remove(c.reloptions, 'check_option=local'),
                             'check_option=cascaded'), '{}'),
       coalesce(t.reloptions, '{}'),
       CASE WHEN 'check_option=local' = ANY (c.reloptions) THEN 'LOCAL'
            WHEN 'check_option=cascaded' = ANY (c.reloptions) THEN 'CASCADED' END,
       CASE WHEN c.relkind IN ('v', 'm') THEN pg_get_viewdef(c.oid) END,
       obj_description(c.oid, 'pg_class'),
       CASE WHEN c.reloftype <> 0 THEN format_type(c.reloftype, NULL) END,
       CASE WHEN c.relkind = 'p' THEN pg_get_partkeydef(c.oid) END,
       CASE WHEN c.relispartition THEN pg_get_expr(c.relpartbound, c.oid) END,
       ARRAY(SELECT pn.nspname::text
             FROM pg_inherits i
             JOIN pg_class p ON p.oid = i.inhparent
             JOIN pg_namespace pn ON pn.oid = p.relnamespace
             WHERE i.inhrelid = c.oid
             ORDER BY i.inhseqno),
       ARRAY(SELECT p.relname::text
             FROM pg_inherits i
             JOIN pg_class p ON p.oid = i.inhparent
             WHERE i.inhrelid = c.oid
             ORDER BY i.inhseqno),
       fs.srvname::text,
       array_to_string(ARRAY(
           SELECT quote_ident(option_name) || ' ' || quote_literal(option_value)
           FROM pg_options_to_table(ft.ftoptions)
           ORDER BY option_name), E',\\n    ')
FROM pg_class c
JOIN pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_class t ON t.oid = c.reltoastrelid
LEFT JOIN pg_foreign_table ft ON ft.ftrelid = c.oid
LEFT JOIN pg_foreign_server fs ON fs.oid = ft.ftserver
WHERE c.oid = $1";

// The name of a column's `NOT NULL` constraint, when it isn't the one PostgreSQL chooses.
const DDL_NOT_NULL_NAME: &str = "\
(SELECT nn.conname::text
        FROM pg_constraint nn
        JOIN pg_class r ON r.oid = nn.conrelid
        WHERE nn.conrelid = a.attrelid AND nn.contype = 'n' AND nn.conkey[1] = a.attnum
          AND nn.conname::text <> r.relname::text || '_' || a.attname::text || '_not_null')";

// Whether the column's `NOT NULL` constraint is the table's own, not only inherited.
const DDL_NOT_NULL_LOCAL: &str = "\
coalesce((SELECT nn.conislocal
          FROM pg_constraint nn
          WHERE nn.conrelid = a.attrelid AND nn.contype = 'n' AND nn.conkey[1] = a.attnum),
         false)";

// A default that uses a sequence the table owns is set after the sequence is created. What
// the parents have for a column of the same name decides what a child leaves out, as
// `pg_dump` decides it; generation expressions are compared as text, as it compares them.
const DDL_COLUMNS: &str = "\
SELECT a.attname::text, format_type(a.atttypid, a.atttypmod), a.attnotnull,
       {not_null_name},
       pg_get_expr(d.adbin, d.adrelid),
       EXISTS (
           SELECT 1
           FROM pg_depend uses
           JOIN pg_depend owned
             ON owned.classid = 'pg_class'::regclass AND owned.objid = uses.refobjid
            AND owned.refclassid = 'pg_class'::regclass AND owned.refobjid = a.attrelid
            AND owned.deptype = 'a'
           WHERE uses.classid = 'pg_attrdef'::regclass AND uses.objid = d.oid
             AND uses.refclassid = 'pg_class'::regclass),
       a.attgenerated::text, coll_ns.nspname::text, coll.collname::text,
       col_description(a.attrelid, a.attnum),
       a.attislocal, {not_null_local},
       coalesce(parent.not_null, false), coalesce(parent.has_default, false),
       coalesce(parent.generated_same, false), coalesce(parent.generated_differs, false),
       array_to_string(ARRAY(
           SELECT quote_ident(option_name) || ' ' || quote_literal(option_value)
           FROM pg_options_to_table(a.attfdwoptions)
           ORDER BY option_name), E',\\n    ')
FROM pg_attribute a
JOIN pg_type t ON t.oid = a.atttypid
LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
LEFT JOIN pg_collation coll ON coll.oid = a.attcollation AND a.attcollation <> t.typcollation
LEFT JOIN pg_namespace coll_ns ON coll_ns.oid = coll.collnamespace
LEFT JOIN LATERAL (
    SELECT bool_or(pa.attnotnull) AS not_null,
           bool_or(pd.oid IS NOT NULL AND pa.attgenerated = '') AS has_default,
           bool_or(pa.attgenerated <> ''
                   AND pg_get_expr(pd.adbin, pd.adrelid) = pg_get_expr(d.adbin, d.adrelid))
               AS generated_same,
           bool_or(pa.attgenerated <> ''
                   AND (pd.oid IS NULL OR d.oid IS NULL
                        OR pg_get_expr(pd.adbin, pd.adrelid)
                           <> pg_get_expr(d.adbin, d.adrelid)))
               AS generated_differs
    FROM pg_inherits inh
    JOIN pg_attribute pa
      ON pa.attrelid = inh.inhparent AND pa.attname = a.attname AND NOT pa.attisdropped
    LEFT JOIN pg_attrdef pd ON pd.adrelid = pa.attrelid AND pd.adnum = pa.attnum
    WHERE inh.inhrelid = a.attrelid) parent ON true
WHERE a.attrelid = $1
  AND a.attnum > 0
  AND NOT a.attisdropped
ORDER BY a.attnum";

const DDL_CONSTRAINTS: &str = "\
SELECT con.conname::text, con.contype::text, pg_get_constraintdef(con.oid), con.convalidated,
       obj_description(con.oid, 'pg_constraint'), con.conislocal, con.conparentid <> 0
FROM pg_constraint con
WHERE con.conrelid = $1
  AND con.contype IN ('p', 'u', 'f', 'c', 'x')
ORDER BY con.conname, con.oid";

// An index of a partition is attached to its partitioned table's index, if any.
const DDL_INDEXES: &str = "\
SELECT ic.relname::text, pg_get_indexdef(i.indexrelid), obj_description(ic.oid, 'pg_class'),
       EXISTS (
           SELECT 1 FROM pg_constraint con
           WHERE con.conrelid = i.indrelid AND con.conindid = i.indexrelid
             AND con.contype IN ('p', 'u', 'x')),
       pn.nspname::text, pc.relname::text
FROM pg_index i
JOIN pg_class ic ON ic.oid = i.indexrelid
LEFT JOIN pg_inherits inh ON inh.inhrelid = i.indexrelid
LEFT JOIN pg_class pc ON pc.oid = inh.inhparent
LEFT JOIN pg_namespace pn ON pn.oid = pc.relnamespace
WHERE i.indrelid = $1
ORDER BY ic.relname, ic.oid";

const DDL_SEQUENCES: &str = "\
SELECT n.nspname::text, c.relname::text, format_type(s.seqtypid, NULL), s.seqstart,
       s.seqincrement, s.seqmin, s.seqmax, s.seqcache, s.seqcycle, c.relpersistence = 'u',
       owner_ns.nspname::text, owner_rel.relname::text, owner_att.attname::text,
       owner_att.attidentity::text, d.deptype::text, obj_description(c.oid, 'pg_class')
FROM pg_class c
JOIN pg_namespace n ON n.oid = c.relnamespace
JOIN pg_sequence s ON s.seqrelid = c.oid
LEFT JOIN pg_depend d
       ON d.classid = 'pg_class'::regclass AND d.objid = c.oid AND d.objsubid = 0
      AND d.refclassid = 'pg_class'::regclass AND d.refobjsubid > 0 AND d.deptype IN ('a', 'i')
LEFT JOIN pg_class owner_rel ON owner_rel.oid = d.refobjid
LEFT JOIN pg_namespace owner_ns ON owner_ns.oid = owner_rel.relnamespace
LEFT JOIN pg_attribute owner_att
       ON owner_att.attrelid = d.refobjid AND owner_att.attnum = d.refobjsubid
WHERE c.relkind = 'S'
  AND (c.oid = $1 OR d.refobjid = $1)
ORDER BY c.relname, c.oid";

// Functions as `pg_dump` reads them. `prosrc` and `probin` only count for a function without an
// SQL-standard body; `probin` is empty unless the function is in C.
const DDL_FUNCTION: &str = "\
SELECT n.nspname::text, p.proname::text, p.prokind::text, pg_get_function_arguments(p.oid),
       pg_get_function_identity_arguments(p.oid), pg_get_function_result(p.oid),
       l.lanname::text,
       ARRAY(SELECT format_type(tr.type, NULL)
             FROM unnest(p.protrftypes) WITH ORDINALITY AS tr(type, ord)
             ORDER BY tr.ord),
       p.provolatile::text, p.proisstrict, p.prosecdef, p.proleakproof, p.procost::text,
       p.prorows::text, p.proretset, p.prosupport::text, p.proparallel::text,
       coalesce(p.proconfig, '{}'), pg_get_function_sqlbody(p.oid), p.prosrc,
       coalesce(p.probin, ''), obj_description(p.oid, 'pg_proc'), p.pronargs
FROM pg_proc p
JOIN pg_namespace n ON n.oid = p.pronamespace
JOIN pg_language l ON l.oid = p.prolang
WHERE p.oid = $1";

// Functions and types as `regproc` and `regtype` print them: qualified unless they are in
// `pg_catalog`, `-` where there is none.
const DDL_AGGREGATE: &str = "\
SELECT a.aggkind::text, a.aggtransfn::text, a.aggtranstype::regtype::text, a.aggtransspace,
       a.agginitval, a.aggfinalfn::text, a.aggfinalextra, a.aggfinalmodify::text,
       a.aggcombinefn::text, a.aggserialfn::text, a.aggdeserialfn::text, a.aggmtransfn::text,
       a.aggminvtransfn::text, a.aggmtranstype::regtype::text, a.aggmtransspace,
       a.aggminitval, a.aggmfinalfn::text, a.aggmfinalextra, a.aggmfinalmodify::text,
       op_ns.nspname::text, op.oprname::text
FROM pg_aggregate a
LEFT JOIN pg_operator op ON op.oid = a.aggsortop
LEFT JOIN pg_namespace op_ns ON op_ns.oid = op.oprnamespace
WHERE a.aggfnoid = $1";

// Array types, multiranges and the row types of relations other than composite types come
// with the object they belong to.
const DDL_TYPE: &str = "\
SELECT n.nspname::text, t.typname::text, t.typtype::text, t.typisdefined,
       EXISTS (SELECT 1 FROM pg_type elem WHERE elem.typarray = t.oid)
           OR (t.typrelid <> 0 AND c.relkind <> 'c'),
       obj_description(t.oid, 'pg_type'),
       ARRAY(SELECT e.enumlabel::text
             FROM pg_enum e
             WHERE e.enumtypid = t.oid
             ORDER BY e.enumsortorder)
FROM pg_type t
JOIN pg_namespace n ON n.oid = t.typnamespace
LEFT JOIN pg_class c ON c.oid = t.typrelid
WHERE t.oid = $1";

// The collation is only written when it differs from the attribute type's.
const DDL_COMPOSITE_ATTRIBUTES: &str = "\
SELECT a.attname::text, format_type(a.atttypid, a.atttypmod), coll_ns.nspname::text,
       coll.collname::text, col_description(a.attrelid, a.attnum)
FROM pg_type ct
JOIN pg_attribute a ON a.attrelid = ct.typrelid
LEFT JOIN pg_type at ON at.oid = a.atttypid
LEFT JOIN pg_collation coll ON coll.oid = a.attcollation AND a.attcollation <> at.typcollation
LEFT JOIN pg_namespace coll_ns ON coll_ns.oid = coll.collnamespace
WHERE ct.oid = $1
  AND NOT a.attisdropped
ORDER BY a.attnum";

// A default kept only as text (`typdefault` without `typdefaultbin`) is written as a string.
const DDL_DOMAIN: &str = "\
SELECT format_type(t.typbasetype, t.typtypmod), coll_ns.nspname::text, coll.collname::text,
       t.typnotnull, pg_get_expr(t.typdefaultbin, 'pg_type'::regclass), t.typdefault
FROM pg_type t
LEFT JOIN pg_type u ON u.oid = t.typbasetype
LEFT JOIN pg_collation coll ON coll.oid = t.typcollation AND t.typcollation <> u.typcollation
LEFT JOIN pg_namespace coll_ns ON coll_ns.oid = coll.collnamespace
WHERE t.oid = $1";

const DDL_DOMAIN_CONSTRAINTS: &str = "\
SELECT con.conname::text, con.contype::text, pg_get_constraintdef(con.oid), con.convalidated,
       obj_description(con.oid, 'pg_constraint')
FROM pg_constraint con
WHERE con.contypid = $1
  AND con.contype IN ({kinds})
ORDER BY con.conname, con.oid";

// The operator class is only written when it isn't the subtype's default, and the collation
// when it differs from the subtype's.
const DDL_RANGE: &str = "\
SELECT format_type(r.rngsubtype, NULL), format_type(r.rngmultitypid, NULL), opc.opcdefault,
       opc_ns.nspname::text, opc.opcname::text, coll_ns.nspname::text, coll.collname::text,
       r.rngcanonical::text, r.rngsubdiff::text
FROM pg_range r
JOIN pg_type st ON st.oid = r.rngsubtype
JOIN pg_opclass opc ON opc.oid = r.rngsubopc
JOIN pg_namespace opc_ns ON opc_ns.oid = opc.opcnamespace
LEFT JOIN pg_collation coll ON coll.oid = r.rngcollation AND r.rngcollation <> st.typcollation
LEFT JOIN pg_namespace coll_ns ON coll_ns.oid = coll.collnamespace
WHERE r.rngtypid = $1";

const DDL_BASE: &str = "\
SELECT t.typlen, t.typinput::text, t.typoutput::text,
       CASE WHEN t.typreceive::oid <> 0 THEN t.typreceive::text END,
       CASE WHEN t.typsend::oid <> 0 THEN t.typsend::text END,
       CASE WHEN t.typmodin::oid <> 0 THEN t.typmodin::text END,
       CASE WHEN t.typmodout::oid <> 0 THEN t.typmodout::text END,
       CASE WHEN t.typanalyze::oid <> 0 THEN t.typanalyze::text END,
       t.typcollation <> 0, pg_get_expr(t.typdefaultbin, 0), t.typdefault,
       CASE WHEN t.typsubscript::oid <> 0 THEN t.typsubscript::text END,
       CASE WHEN t.typelem <> 0 THEN format_type(t.typelem, NULL) END,
       t.typcategory::text, t.typispreferred, t.typdelim::text, t.typalign::text,
       t.typstorage::text, t.typbyval
FROM pg_type t
WHERE t.oid = $1";

#[cfg(test)]
mod tests {
    use super::*;

    /// One server version of each catalog generation: before PostgreSQL 15 (older than any
    /// supported version, still served), 15 to 17, and 18 on.
    const GENERATIONS: [u32; 3] = [140_015, 170_002, 180_001];

    #[test]
    fn the_major_version_comes_from_the_version_number() {
        assert_eq!(Catalog::new(150_012).major(), 15);
        assert_eq!(Catalog::new(190_000).major(), 19);
    }

    #[test]
    fn version_differences_are_decided_by_major_version() {
        let pg14 = Catalog::new(140_015);
        let pg15 = Catalog::new(150_000);
        let pg17 = Catalog::new(170_006);
        let pg18 = Catalog::new(180_000);
        let pg19 = Catalog::new(190_001);
        assert!(!pg14.has_nulls_not_distinct());
        assert!(pg15.has_nulls_not_distinct());
        assert!(!pg17.has_enforced_flag());
        assert!(pg18.has_enforced_flag());
        assert!(pg19.has_enforced_flag() && pg19.has_nulls_not_distinct());
    }

    #[test]
    fn only_indexes_constraints_and_ddl_columns_and_domain_constraints_differ_by_version() {
        let [old, mid, new] = GENERATIONS.map(Catalog::new);
        for query in Query::ALL {
            let same = old.sql(query) == mid.sql(query) && mid.sql(query) == new.sql(query);
            let differs = matches!(
                query,
                Query::Indexes
                    | Query::Constraints
                    | Query::DdlColumns
                    | Query::DdlDomainConstraints
            );
            assert_eq!(same, !differs, "{query:?}");
        }
    }

    #[test]
    fn index_queries_snapshot() {
        for version in GENERATIONS {
            insta::assert_snapshot!(
                format!("indexes_{}", version / 10_000),
                Catalog::new(version).sql(Query::Indexes)
            );
        }
    }

    #[test]
    fn constraint_queries_snapshot() {
        for version in GENERATIONS {
            insta::assert_snapshot!(
                format!("constraints_{}", version / 10_000),
                Catalog::new(version).sql(Query::Constraints)
            );
        }
    }

    #[test]
    fn not_null_constraint_names_are_read_from_postgresql_18() {
        assert!(!Catalog::new(170_002).has_not_null_constraints());
        assert!(Catalog::new(180_000).has_not_null_constraints());
        for version in GENERATIONS {
            insta::assert_snapshot!(
                format!("ddl_columns_{}", version / 10_000),
                Catalog::new(version).sql(Query::DdlColumns)
            );
        }
    }

    #[test]
    fn relation_queries_snapshot() {
        let catalog = Catalog::new(170_002);
        for (name, query) in [
            ("tables", Query::Tables),
            ("views", Query::Views),
            ("materialized_views", Query::MaterializedViews),
        ] {
            insta::assert_snapshot!(name, catalog.sql(query));
        }
    }

    #[test]
    fn edit_queries_snapshot() {
        let catalog = Catalog::new(170_002);
        insta::assert_snapshot!("edit_relation", catalog.sql(Query::EditRelation));
        insta::assert_snapshot!("edit_keys", catalog.sql(Query::EditKeys));
    }

    #[test]
    fn paged_queries_order_by_name_then_oid_and_take_a_limit() {
        let catalog = Catalog::new(170_002);
        for query in [
            Query::Schemas,
            Query::Tables,
            Query::Views,
            Query::MaterializedViews,
            Query::Sequences,
            Query::Functions,
            Query::Types,
        ] {
            let sql = catalog.sql(query);
            assert!(
                sql.contains(".oid) > ($"),
                "{query:?} pages by name and OID"
            );
            assert!(
                sql.contains(".oid\nLIMIT $"),
                "{query:?} orders by name and OID"
            );
        }
    }
}
