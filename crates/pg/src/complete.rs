//! Completion for the SQL editor: which key words, schemas, tables, columns and functions fit
//! at the cursor, best first.
//!
//! [`analyze`] reads what surrounds the cursor: the clause it is in, the names before a dot, and
//! the tables, aliases and common table expressions in scope. [`complete`] turns that into
//! [`Suggestion`]s from a [`SchemaIndex`], the part of the schema model that has been loaded,
//! fuzzy-matched against what was typed. Both are plain functions over memory: they never touch
//! a database, so they can run on every keystroke. What the index is missing for a suggestion
//! (the columns of a table in scope, the objects of a schema named before a dot) is reported in
//! [`Completions`], for the caller to load on the metadata session and complete again.

mod context;
mod fuzzy;
pub(crate) mod ident;

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use sextant_core::schema::{
    Column, Function, FunctionKind, MaterializedView, Oid, Schema, Table, TableKind, View,
};

pub use context::{
    Cte, CursorContext, Position, RelationClause, RelationName, RelationRef, analyze,
};
pub use ident::{
    RESERVED_SINCE_17, identifier_name, is_quoted_keyword, parse_search_path, quote_identifier,
};

/// The schema PostgreSQL searches first, whether or not the search path lists it.
pub const SYSTEM_SCHEMA: &str = "pg_catalog";

/// What kind of table-like object a [`RelationEntry`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RelationKind {
    /// An ordinary or partitioned table.
    Table,
    /// A foreign table.
    ForeignTable,
    /// A view.
    View,
    /// A materialized view.
    MaterializedView,
}

/// A table, view or materialized view in the index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelationEntry {
    /// Its OID, which its columns load by.
    pub oid: Oid,
    /// Its name.
    pub name: String,
    /// What kind of relation it is.
    pub kind: RelationKind,
}

/// A function name in the index: one entry for all overloads of the name in a schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionEntry {
    /// Its name.
    pub name: String,
    /// What the first overload is.
    pub kind: FunctionKind,
    /// What the first overload returns.
    pub result: Option<String>,
    /// How many overloads share the name.
    pub overloads: usize,
}

/// A column in the index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnEntry {
    /// Its name.
    pub name: String,
    /// Its data type, such as `integer`.
    pub data_type: String,
}

impl From<&Column> for ColumnEntry {
    fn from(column: &Column) -> Self {
        Self {
            name: column.name.clone(),
            data_type: column.data_type.clone(),
        }
    }
}

/// The objects of one schema that completion offers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SchemaObjects {
    relations: Vec<RelationEntry>,
    functions: Vec<FunctionEntry>,
    by_name: HashMap<String, usize>,
}

impl SchemaObjects {
    /// The objects from what the introspector loaded. Overloaded functions, which load one
    /// after the other, become one entry.
    pub fn new(
        tables: &[Table],
        views: &[View],
        materialized_views: &[MaterializedView],
        functions: &[Function],
    ) -> Self {
        let mut relations = Vec::with_capacity(tables.len() + views.len());
        relations.extend(tables.iter().map(|table| RelationEntry {
            oid: table.id.oid,
            name: table.id.name.clone(),
            kind: match table.kind {
                TableKind::Foreign => RelationKind::ForeignTable,
                TableKind::Ordinary | TableKind::Partitioned => RelationKind::Table,
            },
        }));
        relations.extend(views.iter().map(|view| RelationEntry {
            oid: view.id.oid,
            name: view.id.name.clone(),
            kind: RelationKind::View,
        }));
        relations.extend(materialized_views.iter().map(|view| RelationEntry {
            oid: view.id.oid,
            name: view.id.name.clone(),
            kind: RelationKind::MaterializedView,
        }));
        let mut entries: Vec<FunctionEntry> = Vec::new();
        for function in functions {
            match entries.last_mut() {
                Some(last) if last.name == function.id.name => last.overloads += 1,
                _ => entries.push(FunctionEntry {
                    name: function.id.name.clone(),
                    kind: function.kind,
                    result: function.result.clone(),
                    overloads: 1,
                }),
            }
        }
        let by_name = relations
            .iter()
            .enumerate()
            .rev()
            .map(|(i, relation)| (relation.name.clone(), i))
            .collect();
        Self {
            relations,
            functions: entries,
            by_name,
        }
    }

    /// The tables, views and materialized views.
    pub fn relations(&self) -> &[RelationEntry] {
        &self.relations
    }

    /// The function names.
    pub fn functions(&self) -> &[FunctionEntry] {
        &self.functions
    }

    fn relation(&self, name: &str) -> Option<&RelationEntry> {
        self.by_name.get(name).map(|&i| &self.relations[i])
    }
}

/// A schema in the index, with its objects once they are loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SchemaEntry {
    oid: Oid,
    name: String,
    objects: Option<SchemaObjects>,
}

/// What completion knows of a database: its schemas, the objects of the schemas loaded so far,
/// and the columns of the relations loaded so far. Filled in step by step, as loads finish.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SchemaIndex {
    search_path: Vec<String>,
    schemas: Vec<SchemaEntry>,
    columns: HashMap<Oid, Vec<ColumnEntry>>,
}

impl SchemaIndex {
    /// An empty index for a session whose `search_path` lists these schemas.
    pub fn new(search_path: Vec<String>) -> Self {
        Self {
            search_path,
            ..Self::default()
        }
    }

    /// Sets the schemas of the session's `search_path`, in order.
    pub fn set_search_path(&mut self, search_path: Vec<String>) {
        self.search_path = search_path;
    }

    /// Sets the schemas of the database. Objects and columns loaded before stay where the
    /// schema is still there.
    pub fn set_schemas(&mut self, schemas: &[Schema]) {
        let mut old: HashMap<Oid, SchemaEntry> = self
            .schemas
            .drain(..)
            .map(|entry| (entry.oid, entry))
            .collect();
        self.schemas = schemas
            .iter()
            .map(|schema| SchemaEntry {
                oid: schema.id.oid,
                name: schema.id.name.clone(),
                objects: old
                    .remove(&schema.id.oid)
                    .filter(|entry| entry.name == schema.id.name)
                    .and_then(|entry| entry.objects),
            })
            .collect();
    }

    /// Sets the objects of the schema with OID `schema`. Ignored if the index has no such
    /// schema.
    pub fn set_objects(&mut self, schema: Oid, objects: SchemaObjects) {
        if let Some(entry) = self.schemas.iter_mut().find(|entry| entry.oid == schema) {
            entry.objects = Some(objects);
        }
    }

    /// Sets the columns of the relation with OID `relation`.
    pub fn set_columns(&mut self, relation: Oid, columns: &[Column]) {
        self.columns
            .insert(relation, columns.iter().map(ColumnEntry::from).collect());
    }

    /// The schemas of the session's search path, in order, as given.
    pub fn search_path(&self) -> &[String] {
        &self.search_path
    }

    /// The OIDs of the schemas PostgreSQL resolves unqualified names in, in the order it
    /// searches them: `pg_catalog` first unless the search path puts it elsewhere, then the
    /// search path's schemas that exist.
    pub fn searched_schemas(&self) -> Vec<Oid> {
        let mut names: Vec<&str> = Vec::with_capacity(self.search_path.len() + 1);
        if !self.search_path.iter().any(|name| name == SYSTEM_SCHEMA) {
            names.push(SYSTEM_SCHEMA);
        }
        names.extend(self.search_path.iter().map(String::as_str));
        let mut oids = Vec::with_capacity(names.len());
        for name in names {
            if let Some(entry) = self.schema(name)
                && !oids.contains(&entry.oid)
            {
                oids.push(entry.oid);
            }
        }
        oids
    }

    /// Whether the objects of the schema with OID `schema` are loaded.
    pub fn has_objects(&self, schema: Oid) -> bool {
        self.schemas
            .iter()
            .any(|entry| entry.oid == schema && entry.objects.is_some())
    }

    /// Whether the columns of the relation with OID `relation` are loaded.
    pub fn has_columns(&self, relation: Oid) -> bool {
        self.columns.contains_key(&relation)
    }

    /// The number of schemas.
    pub fn schema_count(&self) -> usize {
        self.schemas.len()
    }

    /// The OIDs of the schemas whose objects are loaded, in the order the database lists them.
    pub fn loaded_schemas(&self) -> Vec<Oid> {
        self.schemas
            .iter()
            .filter(|entry| entry.objects.is_some())
            .map(|entry| entry.oid)
            .collect()
    }

    /// The OIDs of the relations whose columns are loaded and that the loaded objects still
    /// list, in OID order.
    pub fn loaded_columns(&self) -> Vec<Oid> {
        let mut oids: Vec<Oid> = self
            .columns
            .keys()
            .copied()
            .filter(|&oid| self.has_relation(oid))
            .collect();
        oids.sort_unstable_by_key(|oid| oid.0);
        oids
    }

    /// Whether the loaded objects list a relation with OID `relation`.
    pub fn has_relation(&self, relation: Oid) -> bool {
        self.schemas
            .iter()
            .filter_map(|entry| entry.objects.as_ref())
            .any(|objects| objects.relations.iter().any(|entry| entry.oid == relation))
    }

    fn schema(&self, name: &str) -> Option<&SchemaEntry> {
        self.schemas.iter().find(|entry| entry.name == name)
    }

    fn schema_by_oid(&self, oid: Oid) -> Option<&SchemaEntry> {
        self.schemas.iter().find(|entry| entry.oid == oid)
    }

    /// The relation a name refers to: in its schema, or the first one on the search path.
    /// Schemas whose objects aren't loaded yet are added to `missing`.
    fn relation(
        &self,
        name: &RelationName,
        missing: &mut Vec<Oid>,
    ) -> Option<(&SchemaEntry, &RelationEntry)> {
        let schemas: Vec<&SchemaEntry> = match &name.schema {
            Some(schema) => self.schema(schema).into_iter().collect(),
            None => self
                .searched_schemas()
                .into_iter()
                .filter_map(|oid| self.schema_by_oid(oid))
                .collect(),
        };
        for schema in schemas {
            match &schema.objects {
                Some(objects) => {
                    if let Some(relation) = objects.relation(&name.name) {
                        return Some((schema, relation));
                    }
                }
                None => push_unique(missing, schema.oid),
            }
        }
        None
    }
}

fn push_unique(list: &mut Vec<Oid>, oid: Oid) {
    if !list.contains(&oid) {
        list.push(oid);
    }
}

/// What a suggestion is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SuggestionKind {
    /// A key word, or a few that go together, such as `ORDER BY`.
    Keyword,
    /// A schema.
    Schema,
    /// A table.
    Table,
    /// A foreign table.
    ForeignTable,
    /// A view.
    View,
    /// A materialized view.
    MaterializedView,
    /// A common table expression of the statement.
    Cte,
    /// An alias, or the name of a relation in scope, to qualify a column with.
    Alias,
    /// A column.
    Column,
    /// A function.
    Function,
    /// An aggregate function.
    Aggregate,
    /// A window function.
    WindowFunction,
    /// A procedure.
    Procedure,
}

/// One suggestion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    /// What the list shows.
    pub label: String,
    /// The text that replaces [`Completions::replace`]: the name, quoted if it has to be.
    pub insert: String,
    /// What it is.
    pub kind: SuggestionKind,
    /// More about it: a column's data type, a function's result type, the relation an alias
    /// stands for.
    pub detail: Option<String>,
    /// Where it comes from: a relation's or function's schema, or the alias of a column's
    /// relation when several relations are in scope.
    pub source: Option<String>,
    /// The bytes of the label that match what was typed, for highlighting.
    pub matched: Vec<Range<usize>>,
}

/// The suggestions at a cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completions {
    /// The bytes a suggestion replaces.
    pub replace: Range<usize>,
    /// The suggestions, best first.
    pub suggestions: Vec<Suggestion>,
    /// Relations whose columns would be suggested but aren't in the index: load them and
    /// complete again.
    pub missing_columns: Vec<Oid>,
    /// Schemas whose objects would be suggested but aren't in the index.
    pub missing_schemas: Vec<Oid>,
}

/// Commands that start a statement.
const STATEMENT_KEYWORDS: &[&str] = &[
    "SELECT",
    "INSERT INTO",
    "UPDATE",
    "DELETE FROM",
    "WITH",
    "VALUES",
    "TABLE",
    "MERGE INTO",
    "CREATE",
    "ALTER",
    "DROP",
    "TRUNCATE",
    "EXPLAIN",
    "ANALYZE",
    "VACUUM",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "SAVEPOINT",
    "SET",
    "SHOW",
    "RESET",
    "GRANT",
    "REVOKE",
    "COPY",
    "CALL",
    "DO",
    "COMMENT ON",
    "LOCK TABLE",
    "REFRESH MATERIALIZED VIEW",
];

/// What can follow a table in `FROM`.
const AFTER_FROM_KEYWORDS: &[&str] = &[
    "WHERE",
    "JOIN",
    "INNER JOIN",
    "LEFT JOIN",
    "RIGHT JOIN",
    "FULL JOIN",
    "CROSS JOIN",
    "NATURAL JOIN",
    "AS",
    "GROUP BY",
    "HAVING",
    "ORDER BY",
    "LIMIT",
    "OFFSET",
    "UNION",
    "UNION ALL",
    "EXCEPT",
    "INTERSECT",
    "WINDOW",
    "FOR UPDATE",
    "RETURNING",
];

/// What can follow a joined table, before the rest of [`AFTER_FROM_KEYWORDS`].
const AFTER_JOIN_KEYWORDS: &[&str] = &["ON", "USING"];

/// What can follow the table of an `UPDATE`.
const AFTER_UPDATE_KEYWORDS: &[&str] = &["SET", "AS"];

/// What can follow the table of an `INSERT INTO`.
const AFTER_INTO_KEYWORDS: &[&str] = &[
    "VALUES",
    "SELECT",
    "DEFAULT VALUES",
    "OVERRIDING SYSTEM VALUE",
    "OVERRIDING USER VALUE",
    "AS",
];

/// What can follow the table of `TRUNCATE` and similar commands.
const AFTER_COMMAND_KEYWORDS: &[&str] = &["CASCADE", "RESTRICT"];

/// Where a table name goes.
const RELATION_KEYWORDS: &[&str] = &["LATERAL", "ONLY"];

/// Key words of expressions, and the clauses that follow one.
const EXPRESSION_KEYWORDS: &[&str] = &[
    "AND",
    "OR",
    "NOT",
    "IN",
    "IS NULL",
    "IS NOT NULL",
    "IS DISTINCT FROM",
    "LIKE",
    "ILIKE",
    "BETWEEN",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "AS",
    "DISTINCT",
    "EXISTS",
    "NULL",
    "TRUE",
    "FALSE",
    "CAST",
    "COALESCE",
    "NULLIF",
    "GREATEST",
    "LEAST",
    "ANY",
    "ALL",
    "INTERVAL",
    "CURRENT_DATE",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "OVER",
    "PARTITION BY",
    "FILTER",
    "FROM",
    "WHERE",
    "GROUP BY",
    "HAVING",
    "ORDER BY",
    "LIMIT",
    "OFFSET",
    "ASC",
    "DESC",
    "NULLS FIRST",
    "NULLS LAST",
    "SELECT",
    "RETURNING",
];

/// How a group of suggestions ranks against others that match as well: lower first.
mod priority {
    pub(super) const COLUMN: u8 = 0;
    pub(super) const RELATION: u8 = 0;
    pub(super) const CLAUSE_KEYWORD: u8 = 1;
    pub(super) const ALIAS: u8 = 1;
    pub(super) const SCHEMA: u8 = 2;
    pub(super) const SYSTEM_RELATION: u8 = 3;
    pub(super) const FUNCTION: u8 = 3;
    pub(super) const KEYWORD: u8 = 4;
    pub(super) const OTHER_KEYWORD: u8 = 5;
}

/// The suggestions for the byte `cursor` of `text`, best first and at most `limit` of them;
/// `None` where nothing can be completed (in a string or comment).
pub fn complete(
    index: &SchemaIndex,
    text: &str,
    cursor: usize,
    limit: usize,
) -> Option<Completions> {
    let context = analyze(text, cursor)?;
    Some(suggest(index, &context, limit))
}

/// The suggestions for an analyzed cursor, best first and at most `limit` of them.
pub fn suggest(index: &SchemaIndex, context: &CursorContext, limit: usize) -> Completions {
    let mut ranker = Ranker::new(context);
    let mut missing_columns = Vec::new();
    let mut missing_schemas = Vec::new();
    let mut missing = Missing {
        columns: &mut missing_columns,
        schemas: &mut missing_schemas,
    };
    if context.qualifier.is_empty() {
        unqualified(index, context, &mut ranker, &mut missing);
    } else {
        qualified(index, context, &mut ranker, &mut missing);
    }
    Completions {
        replace: context.replace.clone(),
        suggestions: ranker.finish(limit),
        missing_columns,
        missing_schemas,
    }
}

/// Where to note what the index lacks.
struct Missing<'a> {
    columns: &'a mut Vec<Oid>,
    schemas: &'a mut Vec<Oid>,
}

fn unqualified<'a>(
    index: &'a SchemaIndex,
    context: &'a CursorContext,
    ranker: &mut Ranker<'a>,
    missing: &mut Missing<'_>,
) {
    let typed = !context.prefix.is_empty();
    match context.position {
        Position::Statement => ranker.keywords(STATEMENT_KEYWORDS, priority::KEYWORD),
        Position::Relation => {
            for cte in &context.ctes {
                ranker.identifier(
                    &cte.name,
                    SuggestionKind::Cte,
                    priority::RELATION,
                    None,
                    None,
                );
            }
            searched_relations(index, ranker, missing);
            schemas(index, ranker);
            ranker.keywords(RELATION_KEYWORDS, priority::KEYWORD);
        }
        Position::AfterRelation(clause) => {
            let keywords: &[&[&str]] = match clause {
                RelationClause::From => &[AFTER_FROM_KEYWORDS],
                RelationClause::Join => &[AFTER_JOIN_KEYWORDS, AFTER_FROM_KEYWORDS],
                RelationClause::Update => &[AFTER_UPDATE_KEYWORDS],
                RelationClause::Into => &[AFTER_INTO_KEYWORDS],
                RelationClause::Command => &[AFTER_COMMAND_KEYWORDS],
            };
            for list in keywords {
                ranker.keywords(list, priority::CLAUSE_KEYWORD);
            }
            if typed {
                ranker.all_keywords();
            }
        }
        Position::Expression => {
            let several = context.scope.len() > 1;
            for reference in &context.scope {
                ref_columns(index, reference, several, ranker, missing);
                let detail = reference
                    .relation
                    .as_ref()
                    .filter(|_| reference.aliased)
                    .map(|relation| relation.name.as_str());
                ranker.identifier(
                    &reference.reference,
                    SuggestionKind::Alias,
                    priority::ALIAS,
                    detail,
                    None,
                );
            }
            ranker.keywords(EXPRESSION_KEYWORDS, priority::KEYWORD);
            if typed {
                searched_functions(index, ranker);
                schemas(index, ranker);
                ranker.all_keywords();
            }
        }
        Position::TargetColumn => {
            if let Some(target) = &context.target {
                ref_columns(index, target, false, ranker, missing);
            }
        }
        Position::Other => {
            if typed {
                ranker.all_keywords();
            }
        }
        Position::NewName => {}
    }
}

fn qualified<'a>(
    index: &'a SchemaIndex,
    context: &'a CursorContext,
    ranker: &mut Ranker<'a>,
    missing: &mut Missing<'_>,
) {
    let qualifier = &context.qualifier;
    let columns_wanted = matches!(
        context.position,
        Position::Expression | Position::TargetColumn | Position::Other
    );
    if let [name] = qualifier.as_slice() {
        if columns_wanted {
            let in_scope = context
                .scope
                .iter()
                .chain(&context.target)
                .find(|reference| &reference.reference == name);
            if let Some(reference) = in_scope {
                ref_columns(index, reference, false, ranker, missing);
                return;
            }
        }
        if let Some(schema) = index.schema(name) {
            match &schema.objects {
                Some(objects) => {
                    relations_of(objects, ranker);
                    if columns_wanted {
                        functions_of(objects, ranker);
                    }
                }
                None => push_unique(missing.schemas, schema.oid),
            }
            return;
        }
    }
    if !columns_wanted {
        return;
    }
    // `table.` or `schema.table.` for a relation not in scope.
    let (schema, relation) = match qualifier.as_slice() {
        [.., schema, relation] => (Some(schema.clone()), relation.clone()),
        [relation] => (None, relation.clone()),
        [] => return,
    };
    let name = RelationName {
        schema,
        name: relation,
    };
    if let Some((_, relation)) = index.relation(&name, missing.schemas) {
        relation_columns(index, relation.oid, None, ranker, missing);
    }
}

/// The columns of a relation in scope.
fn ref_columns<'a>(
    index: &'a SchemaIndex,
    reference: &'a RelationRef,
    show_source: bool,
    ranker: &mut Ranker<'a>,
    missing: &mut Missing<'_>,
) {
    let source = show_source.then_some(reference.reference.as_str());
    if !reference.columns.is_empty() {
        for column in &reference.columns {
            ranker.identifier(
                column,
                SuggestionKind::Column,
                priority::COLUMN,
                None,
                source,
            );
        }
        return;
    }
    if let Some(name) = &reference.relation
        && let Some((_, relation)) = index.relation(name, missing.schemas)
    {
        relation_columns(index, relation.oid, source, ranker, missing);
    }
}

fn relation_columns<'a>(
    index: &'a SchemaIndex,
    relation: Oid,
    source: Option<&'a str>,
    ranker: &mut Ranker<'a>,
    missing: &mut Missing<'_>,
) {
    match index.columns.get(&relation) {
        Some(columns) => {
            for column in columns {
                ranker.identifier(
                    &column.name,
                    SuggestionKind::Column,
                    priority::COLUMN,
                    Some(&column.data_type),
                    source,
                );
            }
        }
        None => push_unique(missing.columns, relation),
    }
}

/// The relations PostgreSQL finds without a schema: of each name, the first on the search path.
fn searched_relations<'a>(
    index: &'a SchemaIndex,
    ranker: &mut Ranker<'a>,
    missing: &mut Missing<'_>,
) {
    let mut seen: HashSet<&str> = HashSet::new();
    for oid in index.searched_schemas() {
        let Some(schema) = index.schema_by_oid(oid) else {
            continue;
        };
        let Some(objects) = &schema.objects else {
            push_unique(missing.schemas, oid);
            continue;
        };
        // Catalogs such as `pg_class` come after the user's own tables.
        let priority = if schema.name == SYSTEM_SCHEMA {
            priority::SYSTEM_RELATION
        } else {
            priority::RELATION
        };
        for relation in &objects.relations {
            if seen.insert(&relation.name) {
                ranker.relation(relation, Some(&schema.name), priority);
            }
        }
    }
}

/// The functions PostgreSQL finds without a schema.
fn searched_functions<'a>(index: &'a SchemaIndex, ranker: &mut Ranker<'a>) {
    let mut seen: HashSet<&str> = HashSet::new();
    for oid in index.searched_schemas() {
        let Some(schema) = index.schema_by_oid(oid) else {
            continue;
        };
        for function in schema.objects.iter().flat_map(|objects| &objects.functions) {
            if seen.insert(&function.name) {
                ranker.function(function, Some(&schema.name));
            }
        }
    }
}

fn relations_of<'a>(objects: &'a SchemaObjects, ranker: &mut Ranker<'a>) {
    for relation in &objects.relations {
        ranker.relation(relation, None, priority::RELATION);
    }
}

fn functions_of<'a>(objects: &'a SchemaObjects, ranker: &mut Ranker<'a>) {
    for function in &objects.functions {
        ranker.function(function, None);
    }
}

fn schemas<'a>(index: &'a SchemaIndex, ranker: &mut Ranker<'a>) {
    for schema in &index.schemas {
        ranker.identifier(
            &schema.name,
            SuggestionKind::Schema,
            priority::SCHEMA,
            None,
            None,
        );
    }
}

/// A suggestion that matched, with what ranks it. It borrows from the index while the
/// suggestions are ranked, and only the ones that make the cut become [`Suggestion`]s.
struct Ranked<'a> {
    tier: fuzzy::Tier,
    priority: u8,
    runs: usize,
    /// The order it was offered in, which ranks suggestions when nothing was typed: columns in
    /// table order, key words in the order of their lists.
    seq: usize,
    label: Cow<'a, str>,
    kind: SuggestionKind,
    detail: Option<&'a str>,
    source: Option<&'a str>,
    matched: Vec<Range<usize>>,
}

/// Collects the suggestions that match what was typed, and orders them.
struct Ranker<'a> {
    context: &'a CursorContext,
    pattern: fuzzy::Pattern,
    /// Key words in upper case, unless what was typed is all lower case.
    lowercase_keywords: bool,
    found: Vec<Ranked<'a>>,
    keywords_seen: HashSet<String>,
}

impl<'a> Ranker<'a> {
    fn new(context: &'a CursorContext) -> Self {
        let letters = || context.prefix.chars().filter(|c| c.is_alphabetic());
        Self {
            context,
            pattern: fuzzy::Pattern::new(&context.prefix),
            lowercase_keywords: letters().next().is_some() && letters().all(char::is_lowercase),
            found: Vec::new(),
            keywords_seen: HashSet::new(),
        }
    }

    /// Offers `label` if it matches at least as well as `worst`.
    fn offer(
        &mut self,
        label: Cow<'a, str>,
        kind: SuggestionKind,
        priority: u8,
        worst: fuzzy::Tier,
        detail: Option<&'a str>,
        source: Option<&'a str>,
    ) {
        let Some(found) = self.pattern.matches(&label) else {
            return;
        };
        if found.tier > worst {
            return;
        }
        let seq = self.found.len();
        self.found.push(Ranked {
            tier: found.tier,
            priority,
            runs: found.runs,
            seq,
            label,
            kind,
            detail,
            source,
            matched: found.ranges,
        });
    }

    /// Offers a name, inserted quoted if it has to be.
    fn identifier(
        &mut self,
        name: &'a str,
        kind: SuggestionKind,
        priority: u8,
        detail: Option<&'a str>,
        source: Option<&'a str>,
    ) {
        self.offer(
            Cow::Borrowed(name),
            kind,
            priority,
            fuzzy::Tier::Scattered,
            detail,
            source,
        );
    }

    fn relation(&mut self, relation: &'a RelationEntry, schema: Option<&'a str>, priority: u8) {
        let kind = match relation.kind {
            RelationKind::Table => SuggestionKind::Table,
            RelationKind::ForeignTable => SuggestionKind::ForeignTable,
            RelationKind::View => SuggestionKind::View,
            RelationKind::MaterializedView => SuggestionKind::MaterializedView,
        };
        self.identifier(&relation.name, kind, priority, None, schema);
    }

    fn function(&mut self, function: &'a FunctionEntry, schema: Option<&'a str>) {
        let kind = match function.kind {
            FunctionKind::Function => SuggestionKind::Function,
            FunctionKind::Aggregate => SuggestionKind::Aggregate,
            FunctionKind::Window => SuggestionKind::WindowFunction,
            FunctionKind::Procedure => SuggestionKind::Procedure,
        };
        self.identifier(
            &function.name,
            kind,
            priority::FUNCTION,
            function.result.as_deref(),
            schema,
        );
    }

    /// Offers key words, written the way the user writes them. Quoted names get none.
    fn keywords(&mut self, keywords: &[&'static str], priority: u8) {
        self.keywords_matching(keywords, priority, fuzzy::Tier::Scattered);
    }

    fn keywords_matching(&mut self, keywords: &[&'static str], priority: u8, worst: fuzzy::Tier) {
        if self.context.quoted {
            return;
        }
        for &keyword in keywords {
            // Matching ignores case, so the key word is only written out when it matches.
            let Some(found) = self.pattern.matches(keyword) else {
                continue;
            };
            if found.tier > worst || !self.keywords_seen.insert(keyword.to_ascii_lowercase()) {
                continue;
            }
            let label = if self.lowercase_keywords {
                Cow::Owned(keyword.to_ascii_lowercase())
            } else if keyword.bytes().any(|b| b.is_ascii_lowercase()) {
                Cow::Owned(keyword.to_ascii_uppercase())
            } else {
                Cow::Borrowed(keyword)
            };
            self.offer(label, SuggestionKind::Keyword, priority, worst, None, None);
        }
    }

    /// Offers every PostgreSQL key word that starts with what was typed, after the ones the
    /// context suggests.
    fn all_keywords(&mut self) {
        self.keywords_matching(
            crate::lexer::keywords(),
            priority::OTHER_KEYWORD,
            fuzzy::Tier::Prefix,
        );
    }

    /// The suggestions, best first, at most `limit` of them.
    fn finish(mut self, limit: usize) -> Vec<Suggestion> {
        if limit == 0 {
            return Vec::new();
        }
        if self.found.len() > limit {
            self.found.select_nth_unstable_by(limit - 1, Ranked::order);
            self.found.truncate(limit);
        }
        self.found.sort_unstable_by(Ranked::order);
        let quoted = self.context.quoted;
        self.found
            .into_iter()
            .map(|r| {
                let insert = match r.kind {
                    SuggestionKind::Keyword => r.label.clone().into_owned(),
                    _ if quoted => format!("\"{}\"", r.label.replace('"', "\"\"")),
                    _ => quote_identifier(&r.label).into_owned(),
                };
                Suggestion {
                    label: r.label.into_owned(),
                    insert,
                    kind: r.kind,
                    detail: r.detail.map(str::to_owned),
                    source: r.source.map(str::to_owned),
                    matched: r.matched,
                }
            })
            .collect()
    }
}

impl Ranked<'_> {
    /// Better matches first, then by priority. Then, when nothing was typed, in the order they
    /// were offered; otherwise fewer runs, shorter labels, and alphabetically in any letter
    /// case.
    fn order(a: &Ranked<'_>, b: &Ranked<'_>) -> Ordering {
        let (x, y) = (&a.label, &b.label);
        let first = a
            .tier
            .rank()
            .cmp(&b.tier.rank())
            .then(a.priority.cmp(&b.priority));
        if a.tier == fuzzy::Tier::Any && b.tier == fuzzy::Tier::Any {
            return first.then(a.seq.cmp(&b.seq));
        }
        first
            .then(a.runs.cmp(&b.runs))
            .then(x.len().cmp(&y.len()))
            .then_with(|| {
                x.bytes()
                    .map(|b| b.to_ascii_lowercase())
                    .cmp(y.bytes().map(|b| b.to_ascii_lowercase()))
            })
            .then_with(|| x.cmp(y))
            .then_with(|| a.source.cmp(&b.source))
    }
}

#[cfg(test)]
mod tests;
