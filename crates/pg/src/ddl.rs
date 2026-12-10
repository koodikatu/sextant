//! DDL for a relation, function or data type, written the way `pg_dump` writes it, and quoting
//! identifiers the way PostgreSQL does.
//!
//! [`Introspector::ddl`](crate::Introspector::ddl) loads what `pg_dump` reads from the catalogs
//! for one table, view, materialized view or sequence, and this module turns it into the
//! statements `pg_dump --schema-only --no-owner --no-privileges --table=…` prints for it: the
//! same text, in the same order, without `pg_dump`'s comment headers and `SET` lines. Each
//! statement ends with `;`, and statements are separated by a blank line.
//! [`Introspector::function_ddl`](crate::Introspector::function_ddl) and
//! [`Introspector::type_ddl`](crate::Introspector::type_ddl) do the same for a function,
//! procedure or aggregate and for a data type: the statements `pg_dump --schema-only
//! --no-owner --no-privileges` prints for that object and for the comments on it.
//!
//! Expressions, types, index and constraint definitions, argument lists and SQL-standard
//! function bodies come from the server's own functions (`pg_get_expr`, `format_type`,
//! `pg_get_indexdef`, `pg_get_constraintdef`, `pg_get_viewdef`, `pg_get_function_arguments`,
//! `pg_get_function_sqlbody`), called as `pg_dump` calls them, so they match it exactly. Only
//! the layout around them is assembled here.
//!
//! Every kind of table is covered: ordinary, unlogged, partitioned and foreign tables,
//! partitions, tables that inherit from others and typed tables (`CREATE TABLE … OF type`), with
//! what `pg_dump` writes about a table besides `CREATE TABLE`: per-column settings, replica
//! identity, row-level security and its policies, rules, triggers, clustering and extended
//! statistics. Extended statistics are the one addition to `pg_dump --table`, which leaves them
//! out because they belong to a schema: they are written as a dump of their schema writes them,
//! after the relation's indexes. What `pg_dump` writes differs between major versions, so the
//! generator follows the server's version. Types that have no DDL of their own, such as array types and built-in
//! pseudo-types, come out as [`Ddl::Unsupported`]. Ownership and privileges are left out, as
//! with `--no-owner --no-privileges`.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt::Write as _;

use sextant_core::schema::{Identity, Oid};

mod data_type;
mod routine;

pub(crate) use data_type::{
    AttributeDef, BaseDef, DomainConstraintDef, DomainDef, RangeDef, TypeDef, TypeDefKind,
    render_type,
};
pub(crate) use routine::{
    AggregateDef, FunctionBody, FunctionDef, render_aggregate, render_function,
};

/// An object DDL is generated for. Relations, functions and types each have OIDs of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DdlObject {
    /// A table, view, materialized view or sequence: an OID in `pg_class`.
    Relation(Oid),
    /// A function, procedure or aggregate: an OID in `pg_proc`.
    Function(Oid),
    /// A data type: an OID in `pg_type`.
    Type(Oid),
}

/// The DDL of a relation, function or data type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ddl {
    /// The statements that create the relation, as `pg_dump` prints them.
    Sql(String),
    /// DDL is not generated for this kind of object.
    Unsupported(Unsupported),
}

/// The objects [`Ddl`] is not generated for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Unsupported {
    /// A relation that is not a table, view, materialized view or sequence, such as an index.
    OtherRelation,
    /// A data type that has no DDL of its own: an array or multirange type, the row type of a
    /// table or view, or a pseudo-type built into PostgreSQL.
    DependentType,
}

/// The keywords an identifier must be quoted for: every PostgreSQL keyword that is not
/// unreserved, as `pg_get_keywords()` lists them with a category other than `U`.
///
/// The list belongs to a server version: load it with
/// [`Introspector::keywords`](crate::Introspector::keywords). [`Keywords::default`] knows no
/// keywords, and only quotes identifiers that are not plain lower-case names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keywords {
    words: HashSet<String>,
}

impl Keywords {
    /// The keywords in `words`, in lower case as PostgreSQL lists them.
    pub fn new<S: Into<String>>(words: impl IntoIterator<Item = S>) -> Self {
        Self {
            words: words.into_iter().map(Into::into).collect(),
        }
    }

    /// Whether `word` is one of the keywords.
    pub fn contains(&self, word: &str) -> bool {
        self.words.contains(word)
    }

    /// How many keywords there are.
    pub fn len(&self) -> usize {
        self.words.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// `ident` as an SQL identifier, quoted only when it has to be, as PostgreSQL's
    /// `quote_ident` and `pg_dump` do: unless it is a lower-case letter or `_` followed by
    /// lower-case letters, digits and `_`, and not a keyword, it is put in double quotes, with
    /// every `"` in it doubled.
    pub fn quote<'a>(&self, ident: &'a str) -> Cow<'a, str> {
        let plain = ident
            .bytes()
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first == b'_')
            && ident
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if plain && !self.contains(ident) {
            Cow::Borrowed(ident)
        } else {
            Cow::Owned(format!("\"{}\"", ident.replace('"', "\"\"")))
        }
    }

    /// `schema.name`, each part quoted as [`Keywords::quote`] does.
    pub fn qualify(&self, schema: &str, name: &str) -> String {
        format!("{}.{}", self.quote(schema), self.quote(name))
    }
}

/// `text` as an SQL string literal, as `pg_dump` writes one with `standard_conforming_strings`
/// on: in single quotes, with every single quote doubled.
pub fn quote_literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// What `pg_dump` reads about a relation, as the DDL loader found it in the catalogs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Relation {
    /// The server's major version, such as 17: the `pg_dump` whose output to match.
    pub major: u32,
    pub schema: String,
    pub name: String,
    pub kind: RelationKind,
    /// The storage parameters, as `name=value`.
    pub options: Vec<String>,
    /// The storage parameters of its TOAST table, as `name=value`.
    pub toast_options: Vec<String>,
    pub comment: Option<String>,
    /// The columns, in order.
    pub columns: Vec<ColumnDef>,
    /// The constraints other than `NOT NULL`.
    pub constraints: Vec<ConstraintDef>,
    /// The indexes, including those of a constraint.
    pub indexes: Vec<IndexDef>,
    /// For a table, the sequences its columns own; for a sequence, the sequence itself.
    pub sequences: Vec<SequenceDef>,
    /// For a table or materialized view, `NOTHING` or `FULL` when its replica identity is one of
    /// these. A replica identity that is an index is said with the index.
    pub replica_identity: Option<String>,
    /// Whether row-level security is enabled on the table.
    pub row_security: bool,
    /// Whether row-level security applies to the table's owner too.
    pub force_row_security: bool,
    /// The extended statistics on the relation.
    pub statistics: Vec<StatisticsDef>,
    /// The rules of the relation, other than a view's own `SELECT` rule.
    pub rules: Vec<RuleDef>,
    /// The triggers `pg_dump` writes for the relation.
    pub triggers: Vec<TriggerDef>,
    /// The table's row security policies.
    pub policies: Vec<PolicyDef>,
}

/// Which kind of relation, with what only that kind has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RelationKind {
    Table(TableDef),
    View {
        /// `pg_get_viewdef`, with its final `;`.
        definition: String,
        /// `LOCAL` or `CASCADED`.
        check_option: Option<String>,
    },
    MaterializedView {
        /// `pg_get_viewdef`, with its final `;`.
        definition: String,
    },
    Sequence,
}

/// What a table has besides its columns and constraints: an ordinary, partitioned or foreign
/// table, which may be a partition, inherit from other tables or be typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TableDef {
    pub unlogged: bool,
    pub storage: TableStorage,
    /// For a typed table, its type (`format_type`).
    pub of_type: Option<String>,
    /// For a table that inherits from others, their schemas and names, in order. Empty for a
    /// partition, whose parent is in `partition_of`.
    pub inherits: Vec<(String, String)>,
    /// For a partition, its parent and bound.
    pub partition_of: Option<PartitionOf>,
}

/// Where a table's rows are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum TableStorage {
    #[default]
    Heap,
    /// A partitioned table: its rows are in its partitions.
    Partitioned {
        /// `pg_get_partkeydef`, such as `RANGE (at)`.
        key: String,
    },
    /// A foreign table.
    Foreign {
        server: String,
        /// The table's options, `name 'value'`, one per line as `pg_dump` lists them; empty if
        /// it has none.
        options: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PartitionOf {
    pub schema: String,
    pub name: String,
    /// `pg_get_expr` of the partition bound, such as `FOR VALUES IN (1)` or `DEFAULT`.
    pub bound: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ColumnDef {
    pub name: String,
    /// `format_type`.
    pub data_type: String,
    /// Whether the column is defined by the table itself, not only inherited from a parent.
    pub local: bool,
    pub not_null: bool,
    /// The name of the `NOT NULL` constraint, when it is not the name PostgreSQL would choose or
    /// the constraint has a comment (PostgreSQL 18 and later).
    pub not_null_name: Option<String>,
    /// Whether the `NOT NULL` constraint is defined by the table itself (PostgreSQL 18 and
    /// later; always false before).
    pub not_null_local: bool,
    /// Whether the `NOT NULL` constraint is `NO INHERIT` (PostgreSQL 18 and later).
    pub not_null_no_inherit: bool,
    /// The comment on the `NOT NULL` constraint (PostgreSQL 18 and later).
    pub not_null_comment: Option<String>,
    /// Whether a parent has a `NOT NULL` column of this name: from PostgreSQL 18 on, one with a
    /// valid constraint.
    pub parent_not_null: bool,
    /// Whether a parent has a default, other than a generation expression, for a column of
    /// this name.
    pub parent_default: bool,
    /// Whether a parent generates a column of this name with the same expression.
    pub parent_generated_same: bool,
    /// Whether a parent generates a column of this name with a different expression.
    pub parent_generated_differs: bool,
    /// A foreign table column's options, `name 'value'`, one per line as `pg_dump` lists them;
    /// empty if it has none.
    pub fdw_options: String,
    /// The default, or the generation expression of a generated column (`pg_get_expr`).
    pub default: Option<String>,
    /// Whether the default uses a sequence this table owns. `pg_dump` then sets it in a
    /// separate statement, after the sequence.
    pub default_is_separate: bool,
    /// `s` (stored) or `v` (virtual) for a generated column, empty otherwise.
    pub generated: String,
    /// The collation's schema and name, when it differs from the data type's.
    pub collation: Option<(String, String)>,
    pub comment: Option<String>,
    /// The statistics target, when it is set.
    pub statistics: Option<i32>,
    /// `PLAIN`, `EXTERNAL`, `MAIN` or `EXTENDED`, when it differs from the data type's storage.
    pub storage: Option<String>,
    /// `pglz` or `lz4`, when the column has a compression method of its own.
    pub compression: Option<String>,
    /// The attribute options, `name=value` separated by `, `; empty if it has none.
    pub options: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConstraintDef {
    pub name: String,
    /// `pg_constraint.contype`: `p`, `u`, `f`, `c` or `x`, or `n` for a `NOT NULL` constraint that
    /// is not valid yet.
    pub kind: char,
    /// `pg_get_constraintdef`.
    pub definition: String,
    pub validated: bool,
    /// Whether the table defines it itself, rather than only inheriting it.
    pub local: bool,
    /// Whether it was created for the constraint of a partitioned table this table is a
    /// partition of.
    pub has_parent: bool,
    pub comment: Option<String>,
    /// Whether the table is clustered on the constraint's index.
    pub clustered: bool,
    /// Whether the constraint's index is the table's replica identity.
    pub replica_identity: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IndexDef {
    pub name: String,
    /// `pg_get_indexdef`.
    pub definition: String,
    /// Whether it is the index of a primary key, unique or exclusion constraint.
    pub of_constraint: bool,
    /// The schema and name of the partitioned table's index it is attached to, if any.
    pub parent: Option<(String, String)>,
    pub comment: Option<String>,
    /// Whether the relation is clustered on the index.
    pub clustered: bool,
    /// Whether the index is the table's replica identity.
    pub replica_identity: bool,
    /// The statistics targets of its columns, as column number and target, for the columns that
    /// have one.
    pub statistics: Vec<(i32, i32)>,
}

/// An extended statistics object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StatisticsDef {
    pub schema: String,
    pub name: String,
    /// `pg_get_statisticsobjdef`.
    pub definition: String,
    /// The statistics target, when it is set.
    pub target: Option<i32>,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RuleDef {
    pub name: String,
    /// `pg_get_ruledef`, with its final `;`.
    pub definition: String,
    /// How it fires, as `ALTER TABLE` sets it: `ENABLE`, `DISABLE`, `ENABLE ALWAYS` or
    /// `ENABLE REPLICA`.
    pub firing: String,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TriggerDef {
    pub name: String,
    /// `pg_get_triggerdef`.
    pub definition: String,
    /// How it fires, as `ALTER TABLE` sets it: `ENABLE`, `DISABLE`, `ENABLE ALWAYS` or
    /// `ENABLE REPLICA`.
    pub firing: String,
    /// Whether a partition got it from its parent, which creates it.
    pub inherited: bool,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PolicyDef {
    pub name: String,
    /// `SELECT`, `INSERT`, `UPDATE` or `DELETE`; `None` for all commands.
    pub command: Option<String>,
    /// Whether it is permissive rather than restrictive.
    pub permissive: bool,
    /// The roles it applies to, quoted and separated by `, `; `None` for everyone.
    pub roles: Option<String>,
    /// The `USING` expression (`pg_get_expr`).
    pub using: Option<String>,
    /// The `WITH CHECK` expression (`pg_get_expr`).
    pub check: Option<String>,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SequenceDef {
    pub schema: String,
    pub name: String,
    /// `smallint`, `integer` or `bigint`.
    pub data_type: String,
    pub start: i64,
    pub increment: i64,
    pub min: i64,
    pub max: i64,
    pub cache: i64,
    pub cycles: bool,
    pub unlogged: bool,
    /// The column that owns it, if any.
    pub owner: Option<SequenceOwnerDef>,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SequenceOwnerDef {
    pub table_schema: String,
    pub table: String,
    pub column: String,
    /// Set when the sequence belongs to an identity column.
    pub identity: Option<Identity>,
}

/// The statements of `relation`, as `pg_dump` prints them when it dumps only that relation.
pub(crate) fn render(relation: &Relation, keywords: &Keywords) -> String {
    let mut out = Statements::default();
    let name = keywords.qualify(&relation.schema, &relation.name);
    match &relation.kind {
        RelationKind::Table(def) => table(relation, def, &name, keywords, &mut out),
        RelationKind::View {
            definition,
            check_option,
        } => {
            let mut sql = format!("CREATE VIEW {name}");
            push_options(&mut sql, " ", relation, keywords);
            let _ = write!(sql, " AS\n{}", strip_semicolon(definition));
            if let Some(option) = check_option {
                let _ = write!(sql, "\n  WITH {option} CHECK OPTION");
            }
            out.push(sql);
            comments(relation, &name, "VIEW", keywords, &mut out);
            // A view's defaults are for the rows inserted through it, set after it.
            for column in &relation.columns {
                if let Some(default) = &column.default {
                    out.push(format!(
                        "ALTER TABLE ONLY {name} ALTER COLUMN {} SET DEFAULT {default}",
                        keywords.quote(&column.name)
                    ));
                }
            }
            rules_and_triggers(relation, &name, "ALTER TABLE", keywords, &mut out);
        }
        RelationKind::MaterializedView { definition } => {
            let mut sql = format!("CREATE MATERIALIZED VIEW {name}");
            push_options(&mut sql, " ", relation, keywords);
            let _ = write!(sql, " AS\n{}\n  WITH NO DATA", strip_semicolon(definition));
            let alter = format!("ALTER TABLE ONLY {name}");
            for column in &relation.columns {
                column_settings(&mut sql, column, &alter, keywords);
            }
            out.push(sql);
            table_settings(relation, &name, &mut out);
            comments(relation, &name, "MATERIALIZED VIEW", keywords, &mut out);
            indexes(relation, &name, keywords, &mut out);
            statistics(relation, keywords, &mut out);
        }
        RelationKind::Sequence => {
            for sequence in &relation.sequences {
                // Dumped alone, a sequence doesn't say which column owns it: that comes with
                // the table. An identity column's sequence only exists as part of the column.
                sequence_statements(sequence, false, keywords, &mut out);
            }
        }
    }
    out.finish()
}

/// Statements separated by blank lines, each ending with `;`.
#[derive(Default)]
struct Statements(Vec<String>);

impl Statements {
    fn push(&mut self, statement: String) {
        self.0.push(format!("{statement};"));
    }

    fn comment(&mut self, target: &str, comment: Option<&String>) {
        if let Some(comment) = comment {
            self.push(format!("COMMENT ON {target} IS {}", quote_literal(comment)));
        }
    }

    fn finish(self) -> String {
        let mut text = self.0.join("\n\n");
        text.push('\n');
        text
    }
}

/// What `pg_dump` writes for one column of a table.
struct ColumnPlan<'a> {
    /// Whether the column is written in `CREATE TABLE`, rather than only coming from a parent.
    written: bool,
    /// The default or generation expression to write, inline or separately.
    default: Option<&'a str>,
    /// Whether to write its `NOT NULL` constraint.
    not_null: bool,
}

impl<'a> ColumnPlan<'a> {
    /// The plan for `column` of `table`, as `pg_dump` of major version `major` makes it.
    fn new(column: &'a ColumnDef, table: &TableDef, major: u32) -> Self {
        let partition = table.partition_of.is_some();
        // A partition is created on its own and attached afterwards, so it writes every column
        // and constraint itself. Other children leave out what they inherit.
        let written = column.local || partition;
        // A child that dropped the default it inherited says so with `DEFAULT NULL`.
        let mut default = column
            .default
            .as_deref()
            .or(column.parent_default.then_some("NULL"));
        // A generation expression a child inherits is not repeated. Up to PostgreSQL 15, any
        // generated parent column counts; from 16 on, only when every parent's expression is
        // the child's.
        let inherited_generation = if major >= 16 {
            column.parent_generated_same && !column.parent_generated_differs
        } else {
            column.parent_generated_same || column.parent_generated_differs
        };
        if inherited_generation && !partition {
            default = None;
        }
        // An inherited `NOT NULL` is left to the parent. Before PostgreSQL 18, a `NOT NULL`
        // counts as inherited whenever a parent has one; from 18 on, only when the child doesn't
        // define it too.
        let not_null =
            column.not_null && (partition || column.not_null_local || !column.parent_not_null);
        Self {
            written,
            default,
            not_null,
        }
    }

    /// The default to set in a separate statement after the table and its sequences: one that
    /// uses a sequence the table owns, or that of a column the table doesn't write.
    fn separate_default(&self, column: &ColumnDef) -> Option<&'a str> {
        self.default
            .filter(|_| column.default_is_separate || !self.written)
    }
}

fn table(relation: &Relation, def: &TableDef, name: &str, kw: &Keywords, out: &mut Statements) {
    let major = relation.major;
    let typed = def.of_type.is_some();
    let partitioned = matches!(def.storage, TableStorage::Partitioned { .. });
    let foreign = matches!(def.storage, TableStorage::Foreign { .. });
    let alter = if foreign {
        "ALTER FOREIGN TABLE"
    } else {
        "ALTER TABLE"
    };
    let plans: Vec<ColumnPlan> = relation
        .columns
        .iter()
        .map(|column| ColumnPlan::new(column, def, major))
        .collect();

    let mut lines = Vec::new();
    for (column, plan) in relation.columns.iter().zip(&plans) {
        if plan.written {
            let default = plan.default.filter(|_| !column.default_is_separate);
            // A typed table's columns come from its type: only their options are written.
            if typed && default.is_none() && !plan.not_null {
                continue;
            }
            lines.push(column_line(column, default, plan.not_null, typed, kw));
        } else if major >= 18 && plan.not_null {
            // A column only inherited, with a `NOT NULL` of its own.
            let mut line = "    ".to_owned();
            if let Some(constraint) = &column.not_null_name {
                let _ = write!(line, "CONSTRAINT {} ", kw.quote(constraint));
            }
            let _ = write!(line, "NOT NULL {}", kw.quote(&column.name));
            lines.push(line);
        }
    }
    // Valid check constraints are part of the table; the ones not yet validated are added
    // afterwards, so the existing rows are not checked. A partition writes the checks it
    // inherits too.
    let partition = def.partition_of.is_some();
    let mut checks: Vec<&ConstraintDef> = relation
        .constraints
        .iter()
        .filter(|c| c.kind == 'c' && c.validated && (c.local || partition))
        .collect();
    checks.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    lines.extend(
        checks
            .iter()
            .map(|c| format!("    CONSTRAINT {} {}", kw.quote(&c.name), c.definition)),
    );

    // PostgreSQL 18 refuses unlogged partitioned tables, and its `pg_dump` leaves the flag out.
    let unlogged = def.unlogged && !(partitioned && major >= 18);
    let persistence = if unlogged { "UNLOGGED " } else { "" };
    let reltype = if foreign { "FOREIGN TABLE" } else { "TABLE" };
    let mut sql = format!("CREATE {persistence}{reltype} {name}");
    if let Some(of_type) = &def.of_type {
        let _ = write!(sql, " OF {of_type}");
    }
    if !lines.is_empty() {
        let _ = write!(sql, " (\n{}\n)", lines.join(",\n"));
    } else if !typed {
        sql.push_str(" (\n)");
    }
    if !def.inherits.is_empty() {
        let parents: Vec<String> = def
            .inherits
            .iter()
            .map(|(schema, parent)| kw.qualify(schema, parent))
            .collect();
        let _ = write!(sql, "\nINHERITS ({})", parents.join(", "));
    }
    match &def.storage {
        TableStorage::Heap => {}
        TableStorage::Partitioned { key } => {
            let _ = write!(sql, "\nPARTITION BY {key}");
        }
        TableStorage::Foreign { server, .. } => {
            let _ = write!(sql, "\nSERVER {}", kw.quote(server));
        }
    }
    push_options(&mut sql, "\n", relation, kw);
    if let TableStorage::Foreign { options, .. } = &def.storage
        && !options.is_empty()
    {
        let _ = write!(sql, "\nOPTIONS (\n    {options}\n)");
    }
    // What `CREATE TABLE` can't say about a column follows in the same entry, without a blank
    // line: before PostgreSQL 18, the `NOT NULL` of a column the table doesn't write, the
    // column's settings and a foreign table's column options.
    let fdw_only = if major >= 17 { "ONLY " } else { "" };
    let alter_only = format!("{alter} ONLY {name}");
    for (column, plan) in relation.columns.iter().zip(&plans) {
        if major < 18 && !plan.written && plan.not_null {
            let _ = write!(
                sql,
                ";\n{alter_only} ALTER COLUMN {} SET NOT NULL",
                kw.quote(&column.name)
            );
        }
        column_settings(&mut sql, column, &alter_only, kw);
        if foreign && !column.fdw_options.is_empty() {
            let _ = write!(
                sql,
                ";\nALTER FOREIGN TABLE {fdw_only}{name} ALTER COLUMN {} OPTIONS (\n    {}\n)",
                kw.quote(&column.name),
                column.fdw_options
            );
        }
    }
    out.push(sql);
    table_settings(relation, name, out);

    comments(relation, name, reltype, kw, out);
    // From PostgreSQL 18 on, a `NOT NULL` constraint can have a comment; it then always has its
    // name written.
    for column in relation.columns.iter().filter(|column| column.not_null) {
        if let Some(constraint) = &column.not_null_name {
            let target = format!("CONSTRAINT {} ON {name}", kw.quote(constraint));
            out.comment(&target, column.not_null_comment.as_ref());
        }
    }
    for check in checks.iter().filter(|c| c.local) {
        let target = format!("CONSTRAINT {} ON {name}", kw.quote(&check.name));
        out.comment(&target, check.comment.as_ref());
    }

    for sequence in &relation.sequences {
        sequence_statements(sequence, true, kw, out);
    }
    if let Some(parent) = &def.partition_of {
        out.push(format!(
            "ALTER TABLE ONLY {} ATTACH PARTITION {name} {}",
            kw.qualify(&parent.schema, &parent.name),
            parent.bound
        ));
    }
    for (column, plan) in relation.columns.iter().zip(&plans) {
        if let Some(default) = plan.separate_default(column) {
            out.push(format!(
                "{alter} ONLY {name} ALTER COLUMN {} SET DEFAULT {default}",
                kw.quote(&column.name)
            ));
        }
    }

    let mut later: Vec<&ConstraintDef> = relation
        .constraints
        .iter()
        .filter(|c| {
            matches!(c.kind, 'p' | 'u' | 'x')
                || (matches!(c.kind, 'c' | 'n') && !c.validated && c.local)
        })
        .collect();
    later.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    for constraint in later {
        // A check or `NOT NULL` that is not validated yet is added to the table's children too.
        let only = if matches!(constraint.kind, 'c' | 'n') {
            ""
        } else {
            "ONLY "
        };
        alter_add_constraint(constraint, &format!("{alter} {only}{name}"), name, kw, out);
    }
    indexes(relation, name, kw, out);
    let mut attached: Vec<(&IndexDef, &(String, String))> = relation
        .indexes
        .iter()
        .filter_map(|index| index.parent.as_ref().map(|parent| (index, parent)))
        .collect();
    attached.sort_by(|a, b| a.0.name.as_bytes().cmp(b.0.name.as_bytes()));
    for (index, (schema, parent)) in attached {
        out.push(format!(
            "ALTER INDEX {} ATTACH PARTITION {}",
            kw.qualify(schema, parent),
            kw.qualify(&relation.schema, &index.name)
        ));
    }
    statistics(relation, kw, out);
    rules_and_triggers(relation, name, alter, kw, out);
    // A partition's foreign keys come with its parent's. A partitioned table's apply to its
    // partitions; other tables' to the table only.
    let mut foreign_keys: Vec<&ConstraintDef> = relation
        .constraints
        .iter()
        .filter(|c| c.kind == 'f' && !c.has_parent)
        .collect();
    foreign_keys.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    let only = if partitioned { "" } else { "ONLY " };
    for constraint in foreign_keys {
        alter_add_constraint(constraint, &format!("{alter} {only}{name}"), name, kw, out);
    }
    policies(relation, name, kw, out);
}

/// What `ALTER TABLE` sets for `column` that `CREATE TABLE` can't: its statistics target,
/// storage, compression and attribute options, each as `;\n{alter} ALTER COLUMN …` after `sql`,
/// where `alter` is the `ALTER TABLE` part, such as `ALTER TABLE ONLY shop.orders`.
fn column_settings(sql: &mut String, column: &ColumnDef, alter: &str, kw: &Keywords) {
    let name = kw.quote(&column.name);
    if let Some(target) = column.statistics {
        let _ = write!(
            sql,
            ";\n{alter} ALTER COLUMN {name} SET STATISTICS {target}"
        );
    }
    if let Some(storage) = &column.storage {
        let _ = write!(sql, ";\n{alter} ALTER COLUMN {name} SET STORAGE {storage}");
    }
    if let Some(compression) = &column.compression {
        let _ = write!(
            sql,
            ";\n{alter} ALTER COLUMN {name} SET COMPRESSION {compression}"
        );
    }
    if !column.options.is_empty() {
        let _ = write!(
            sql,
            ";\n{alter} ALTER COLUMN {name} SET ({})",
            column.options
        );
    }
}

/// The settings of a table or materialized view that only `ALTER TABLE` can make: its replica
/// identity, unless that is an index, and whether row-level security applies to its owner.
fn table_settings(relation: &Relation, name: &str, out: &mut Statements) {
    if let Some(identity) = &relation.replica_identity {
        out.push(format!(
            "ALTER TABLE ONLY {name} REPLICA IDENTITY {identity}"
        ));
    }
    if relation.force_row_security {
        out.push(format!("ALTER TABLE ONLY {name} FORCE ROW LEVEL SECURITY"));
    }
}

/// The extended statistics on the relation, ordered by schema and name as a dump of their
/// schemas orders them, with their targets and comments.
fn statistics(relation: &Relation, kw: &Keywords, out: &mut Statements) {
    let mut statistics: Vec<&StatisticsDef> = relation.statistics.iter().collect();
    statistics.sort_by(|a, b| {
        (a.schema.as_bytes(), a.name.as_bytes()).cmp(&(b.schema.as_bytes(), b.name.as_bytes()))
    });
    for object in statistics {
        let name = kw.qualify(&object.schema, &object.name);
        let mut sql = object.definition.clone();
        if let Some(target) = object.target {
            let _ = write!(sql, ";\nALTER STATISTICS {name} SET STATISTICS {target}");
        }
        out.push(sql);
        out.comment(&format!("STATISTICS {name}"), object.comment.as_ref());
    }
}

/// The relation's rules, then its triggers, each ordered by name, with how they fire when that
/// isn't the default, and their comments. `alter` is how a trigger's firing is changed:
/// `ALTER TABLE` or `ALTER FOREIGN TABLE`.
fn rules_and_triggers(
    relation: &Relation,
    name: &str,
    alter: &str,
    kw: &Keywords,
    out: &mut Statements,
) {
    let mut rules: Vec<&RuleDef> = relation.rules.iter().collect();
    rules.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    for rule in rules {
        let mut sql = strip_semicolon(&rule.definition).to_owned();
        if rule.firing != "ENABLE" {
            let _ = write!(
                sql,
                ";\nALTER TABLE {name} {} RULE {}",
                rule.firing,
                kw.quote(&rule.name)
            );
        }
        out.push(sql);
        let target = format!("RULE {} ON {name}", kw.quote(&rule.name));
        out.comment(&target, rule.comment.as_ref());
    }
    let mut triggers: Vec<&TriggerDef> = relation.triggers.iter().collect();
    triggers.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    for trigger in triggers {
        // A partition's copy of its parent's trigger exists already: only how it fires is set.
        if !trigger.inherited {
            out.push(trigger.definition.clone());
        }
        if trigger.inherited || trigger.firing != "ENABLE" {
            out.push(format!(
                "{alter} {name} {} TRIGGER {}",
                trigger.firing,
                kw.quote(&trigger.name)
            ));
        }
        let target = format!("TRIGGER {} ON {name}", kw.quote(&trigger.name));
        out.comment(&target, trigger.comment.as_ref());
    }
}

/// The table's row security policies, with their comments, and whether row-level security is
/// enabled, which `pg_dump` orders among the policies by the table's name.
fn policies(relation: &Relation, name: &str, kw: &Keywords, out: &mut Statements) {
    let mut entries: Vec<(&str, Option<&PolicyDef>)> = relation
        .policies
        .iter()
        .map(|policy| (policy.name.as_str(), Some(policy)))
        .collect();
    if relation.row_security {
        entries.push((relation.name.as_str(), None));
    }
    entries.sort_by(|a, b| {
        a.0.as_bytes()
            .cmp(b.0.as_bytes())
            .then(a.1.is_some().cmp(&b.1.is_some()))
    });
    for (_, policy) in entries {
        let Some(policy) = policy else {
            out.push(format!("ALTER TABLE {name} ENABLE ROW LEVEL SECURITY"));
            continue;
        };
        let policy_name = kw.quote(&policy.name);
        let mut sql = format!("CREATE POLICY {policy_name} ON {name}");
        if !policy.permissive {
            sql.push_str(" AS RESTRICTIVE");
        }
        if let Some(command) = &policy.command {
            let _ = write!(sql, " FOR {command}");
        }
        if let Some(roles) = &policy.roles {
            let _ = write!(sql, " TO {roles}");
        }
        if let Some(using) = &policy.using {
            let _ = write!(sql, " USING ({using})");
        }
        if let Some(check) = &policy.check {
            let _ = write!(sql, " WITH CHECK ({check})");
        }
        out.push(sql);
        let target = format!("POLICY {policy_name} ON {name}");
        out.comment(&target, policy.comment.as_ref());
    }
}

/// A column in `CREATE TABLE`. A typed table's column leaves out its type, which comes from
/// the table's type.
fn column_line(
    column: &ColumnDef,
    default: Option<&str>,
    not_null: bool,
    typed: bool,
    kw: &Keywords,
) -> String {
    let mut line = format!("    {}", kw.quote(&column.name));
    if !typed {
        let _ = write!(line, " {}", column.data_type);
    }
    match (column.generated.as_str(), default) {
        ("s", Some(expression)) => {
            let _ = write!(line, " GENERATED ALWAYS AS ({expression}) STORED");
        }
        ("v", Some(expression)) => {
            let _ = write!(line, " GENERATED ALWAYS AS ({expression})");
        }
        (_, Some(default)) => {
            let _ = write!(line, " DEFAULT {default}");
        }
        _ => {}
    }
    if not_null {
        match &column.not_null_name {
            Some(constraint) => {
                let _ = write!(line, " CONSTRAINT {} NOT NULL", kw.quote(constraint));
            }
            None => line.push_str(" NOT NULL"),
        }
        if column.not_null_no_inherit {
            line.push_str(" NO INHERIT");
        }
    }
    if let Some((schema, collation)) = &column.collation {
        let _ = write!(line, " COLLATE {}", kw.qualify(schema, collation));
    }
    line
}

/// `{alter}\n    ADD CONSTRAINT …` and the constraint's comment, where `alter` is the
/// `ALTER TABLE` part, such as `ALTER TABLE ONLY shop.orders`.
fn alter_add_constraint(
    constraint: &ConstraintDef,
    alter: &str,
    table: &str,
    kw: &Keywords,
    out: &mut Statements,
) {
    out.push(format!(
        "{alter}\n    ADD CONSTRAINT {} {}",
        kw.quote(&constraint.name),
        constraint.definition
    ));
    let index = kw.quote(&constraint.name);
    if constraint.clustered {
        out.push(format!("ALTER TABLE {table} CLUSTER ON {index}"));
    }
    if constraint.replica_identity {
        out.push(format!(
            "ALTER TABLE ONLY {table} REPLICA IDENTITY USING INDEX {index}"
        ));
    }
    let target = format!("CONSTRAINT {} ON {table}", kw.quote(&constraint.name));
    out.comment(&target, constraint.comment.as_ref());
}

/// The indexes that don't belong to a constraint, ordered by name, with what is set about them
/// afterwards and their comments. `name` is the relation's qualified name.
fn indexes(relation: &Relation, name: &str, kw: &Keywords, out: &mut Statements) {
    let mut indexes: Vec<&IndexDef> = relation
        .indexes
        .iter()
        .filter(|index| !index.of_constraint)
        .collect();
    indexes.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    for index in indexes {
        let qualified = kw.qualify(&relation.schema, &index.name);
        let mut sql = index.definition.clone();
        // Clustering starts a statement of its own, which the statistics targets follow.
        if index.clustered {
            out.push(sql);
            sql = format!("ALTER TABLE {name} CLUSTER ON {}", kw.quote(&index.name));
        }
        for (column, target) in &index.statistics {
            let _ = write!(
                sql,
                ";\nALTER INDEX {qualified} ALTER COLUMN {column} SET STATISTICS {target}"
            );
        }
        out.push(sql);
        if index.replica_identity {
            out.push(format!(
                "ALTER TABLE ONLY {name} REPLICA IDENTITY USING INDEX {}",
                kw.quote(&index.name)
            ));
        }
        out.comment(&format!("INDEX {qualified}"), index.comment.as_ref());
    }
}

/// The comments on the relation and on its columns, in column order.
fn comments(relation: &Relation, name: &str, kind: &str, kw: &Keywords, out: &mut Statements) {
    out.comment(&format!("{kind} {name}"), relation.comment.as_ref());
    for column in &relation.columns {
        let target = format!("COLUMN {name}.{}", kw.quote(&column.name));
        out.comment(&target, column.comment.as_ref());
    }
}

/// ` WITH (…)` after `prefix`, when the relation has storage parameters.
fn push_options(sql: &mut String, prefix: &str, relation: &Relation, kw: &Keywords) {
    let options: Vec<String> = relation
        .options
        .iter()
        .map(|option| reloption(option, "", kw))
        .chain(
            relation
                .toast_options
                .iter()
                .map(|option| reloption(option, "toast.", kw)),
        )
        .collect();
    if !options.is_empty() {
        let _ = write!(sql, "{prefix}WITH ({})", options.join(", "));
    }
}

/// One storage parameter, `name=value`, as `pg_dump` writes it: the name as an identifier and
/// the value as a string.
fn reloption(option: &str, prefix: &str, kw: &Keywords) -> String {
    let (name, value) = option.split_once('=').unwrap_or((option, ""));
    format!("{prefix}{}={}", kw.quote(name), quote_literal(value))
}

/// The statements of a sequence. `with_owner`: whether to say which column owns it, as `pg_dump`
/// does when it dumps the table too.
fn sequence_statements(
    sequence: &SequenceDef,
    with_owner: bool,
    kw: &Keywords,
    out: &mut Statements,
) {
    let name = kw.qualify(&sequence.schema, &sequence.name);
    let identity = sequence
        .owner
        .as_ref()
        .and_then(|owner| owner.identity.map(|identity| (owner, identity)));
    if let Some((owner, identity)) = identity {
        let generated = match identity {
            Identity::Always => "ALWAYS",
            Identity::ByDefault => "BY DEFAULT",
        };
        out.push(format!(
            "ALTER TABLE {} ALTER COLUMN {} ADD GENERATED {generated} AS IDENTITY (\n    \
             SEQUENCE NAME {name}\n{}\n)",
            kw.qualify(&owner.table_schema, &owner.table),
            kw.quote(&owner.column),
            sequence_options(sequence, false),
        ));
    } else {
        let persistence = if sequence.unlogged { "UNLOGGED " } else { "" };
        out.push(format!(
            "CREATE {persistence}SEQUENCE {name}\n{}",
            sequence_options(sequence, true)
        ));
        if let Some(owner) = sequence.owner.as_ref().filter(|_| with_owner) {
            out.push(format!(
                "ALTER SEQUENCE {name} OWNED BY {}.{}",
                kw.qualify(&owner.table_schema, &owner.table),
                kw.quote(&owner.column)
            ));
        }
    }
    out.comment(&format!("SEQUENCE {name}"), sequence.comment.as_ref());
}

/// The options of a sequence, one per line, leaving out a bound that is the default for its
/// type and direction. `with_type`: whether to name a type other than `bigint`, which an
/// identity column's sequence takes from its column.
fn sequence_options(sequence: &SequenceDef, with_type: bool) -> String {
    let (type_min, type_max) = match sequence.data_type.as_str() {
        "smallint" => (i64::from(i16::MIN), i64::from(i16::MAX)),
        "integer" => (i64::from(i32::MIN), i64::from(i32::MAX)),
        _ => (i64::MIN, i64::MAX),
    };
    let (default_min, default_max) = if sequence.increment > 0 {
        (1, type_max)
    } else {
        (type_min, -1)
    };
    let mut lines = Vec::new();
    if with_type && sequence.data_type != "bigint" {
        lines.push(format!("    AS {}", sequence.data_type));
    }
    lines.push(format!("    START WITH {}", sequence.start));
    lines.push(format!("    INCREMENT BY {}", sequence.increment));
    lines.push(if sequence.min == default_min {
        "    NO MINVALUE".to_owned()
    } else {
        format!("    MINVALUE {}", sequence.min)
    });
    lines.push(if sequence.max == default_max {
        "    NO MAXVALUE".to_owned()
    } else {
        format!("    MAXVALUE {}", sequence.max)
    });
    lines.push(format!("    CACHE {}", sequence.cache));
    if sequence.cycles {
        lines.push("    CYCLE".to_owned());
    }
    lines.join("\n")
}

/// A view definition without the `;` `pg_get_viewdef` ends it with.
fn strip_semicolon(definition: &str) -> &str {
    let trimmed = definition.trim_end();
    trimmed.strip_suffix(';').unwrap_or(trimmed)
}

#[cfg(test)]
mod tests;
