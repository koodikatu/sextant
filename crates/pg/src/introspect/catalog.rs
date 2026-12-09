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
}

impl Query {
    /// Every query, for tests.
    #[cfg(test)]
    pub(crate) const ALL: [Query; 12] = [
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
    fn only_indexes_and_constraints_differ_between_versions() {
        let [old, mid, new] = GENERATIONS.map(Catalog::new);
        for query in Query::ALL {
            let same = old.sql(query) == mid.sql(query) && mid.sql(query) == new.sql(query);
            let differs = matches!(query, Query::Indexes | Query::Constraints);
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
