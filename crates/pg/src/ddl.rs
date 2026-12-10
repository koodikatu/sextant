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
//! Not every object is covered yet: partitioned tables, partitions, foreign tables, tables
//! that inherit from another table and typed tables come out as [`Ddl::Unsupported`]. So do
//! the types that have no DDL of their own, such as array types and built-in pseudo-types.
//! Ownership and privileges are left out, as with `--no-owner --no-privileges`.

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
    /// A partitioned table.
    PartitionedTable,
    /// A partition of a partitioned table.
    Partition,
    /// A foreign table.
    ForeignTable,
    /// A table that inherits from another table.
    InheritingTable,
    /// A table created from a composite type (`CREATE TABLE … OF type`).
    TypedTable,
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
    /// The indexes that don't belong to a constraint.
    pub indexes: Vec<IndexDef>,
    /// For a table, the sequences its columns own; for a sequence, the sequence itself.
    pub sequences: Vec<SequenceDef>,
}

/// Which kind of relation, with what only that kind has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RelationKind {
    Table {
        unlogged: bool,
    },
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ColumnDef {
    pub name: String,
    /// `format_type`.
    pub data_type: String,
    pub not_null: bool,
    /// The name of the `NOT NULL` constraint, when it is not the name PostgreSQL would choose
    /// (PostgreSQL 18 and later).
    pub not_null_name: Option<String>,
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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConstraintDef {
    pub name: String,
    /// `pg_constraint.contype`: `p`, `u`, `f`, `c` or `x`.
    pub kind: char,
    /// `pg_get_constraintdef`.
    pub definition: String,
    pub validated: bool,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IndexDef {
    pub name: String,
    /// `pg_get_indexdef`.
    pub definition: String,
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
        RelationKind::Table { unlogged } => table(relation, &name, *unlogged, keywords, &mut out),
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
        }
        RelationKind::MaterializedView { definition } => {
            let mut sql = format!("CREATE MATERIALIZED VIEW {name}");
            push_options(&mut sql, " ", relation, keywords);
            let _ = write!(sql, " AS\n{}\n  WITH NO DATA", strip_semicolon(definition));
            out.push(sql);
            comments(relation, &name, "MATERIALIZED VIEW", keywords, &mut out);
            indexes(relation, keywords, &mut out);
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

fn table(relation: &Relation, name: &str, unlogged: bool, kw: &Keywords, out: &mut Statements) {
    let mut lines: Vec<String> = relation
        .columns
        .iter()
        .map(|column| column_line(column, kw))
        .collect();
    // Valid check constraints are part of the table; the ones not yet validated are added
    // afterwards, so the existing rows are not checked.
    let mut checks: Vec<&ConstraintDef> = relation
        .constraints
        .iter()
        .filter(|c| c.kind == 'c' && c.validated)
        .collect();
    checks.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    lines.extend(
        checks
            .iter()
            .map(|c| format!("    CONSTRAINT {} {}", kw.quote(&c.name), c.definition)),
    );
    let persistence = if unlogged { "UNLOGGED " } else { "" };
    let mut sql = format!("CREATE {persistence}TABLE {name} (\n");
    if !lines.is_empty() {
        sql.push_str(&lines.join(",\n"));
        sql.push('\n');
    }
    sql.push(')');
    push_options(&mut sql, "\n", relation, kw);
    out.push(sql);

    comments(relation, name, "TABLE", kw, out);
    for check in &checks {
        let target = format!("CONSTRAINT {} ON {name}", kw.quote(&check.name));
        out.comment(&target, check.comment.as_ref());
    }

    for sequence in &relation.sequences {
        sequence_statements(sequence, true, kw, out);
    }
    for column in relation.columns.iter().filter(|c| c.default_is_separate) {
        if let Some(default) = &column.default {
            out.push(format!(
                "ALTER TABLE ONLY {name} ALTER COLUMN {} SET DEFAULT {default}",
                kw.quote(&column.name)
            ));
        }
    }

    let mut later: Vec<&ConstraintDef> = relation
        .constraints
        .iter()
        .filter(|c| matches!(c.kind, 'p' | 'u' | 'x') || (c.kind == 'c' && !c.validated))
        .collect();
    later.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    for constraint in later {
        alter_add_constraint(constraint, name, kw, out);
    }
    indexes(relation, kw, out);
    let mut foreign: Vec<&ConstraintDef> = relation
        .constraints
        .iter()
        .filter(|c| c.kind == 'f')
        .collect();
    foreign.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    for constraint in foreign {
        alter_add_constraint(constraint, name, kw, out);
    }
}

fn column_line(column: &ColumnDef, kw: &Keywords) -> String {
    let mut line = format!("    {} {}", kw.quote(&column.name), column.data_type);
    match (column.generated.as_str(), &column.default) {
        ("s", Some(expression)) => {
            let _ = write!(line, " GENERATED ALWAYS AS ({expression}) STORED");
        }
        ("v", Some(expression)) => {
            let _ = write!(line, " GENERATED ALWAYS AS ({expression})");
        }
        (_, Some(default)) if !column.default_is_separate => {
            let _ = write!(line, " DEFAULT {default}");
        }
        _ => {}
    }
    if column.not_null {
        match &column.not_null_name {
            Some(constraint) => {
                let _ = write!(line, " CONSTRAINT {} NOT NULL", kw.quote(constraint));
            }
            None => line.push_str(" NOT NULL"),
        }
    }
    if let Some((schema, collation)) = &column.collation {
        let _ = write!(line, " COLLATE {}", kw.qualify(schema, collation));
    }
    line
}

/// `ALTER TABLE ONLY t ADD CONSTRAINT …` and its comment. A check that is not validated yet is
/// added to the table's children too, as `pg_dump` does.
fn alter_add_constraint(
    constraint: &ConstraintDef,
    table: &str,
    kw: &Keywords,
    out: &mut Statements,
) {
    let only = if constraint.kind == 'c' { "" } else { "ONLY " };
    out.push(format!(
        "ALTER TABLE {only}{table}\n    ADD CONSTRAINT {} {}",
        kw.quote(&constraint.name),
        constraint.definition
    ));
    let target = format!("CONSTRAINT {} ON {table}", kw.quote(&constraint.name));
    out.comment(&target, constraint.comment.as_ref());
}

fn indexes(relation: &Relation, kw: &Keywords, out: &mut Statements) {
    let mut indexes: Vec<&IndexDef> = relation.indexes.iter().collect();
    indexes.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    for index in indexes {
        out.push(index.definition.clone());
        let target = format!("INDEX {}", kw.qualify(&relation.schema, &index.name));
        out.comment(&target, index.comment.as_ref());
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
