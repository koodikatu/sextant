use std::fmt::Write as _;

use sextant_core::schema::{
    Column, Function, FunctionKind, MaterializedView, ObjectId, Oid, Persistence, Schema, Table,
    TableKind, View, Volatility,
};

use super::*;

const PUBLIC: u32 = 2200;
const SALES: u32 = 16_400;
const CATALOG: u32 = 11;
const ARCHIVE: u32 = 16_500;

const ORDERS: u32 = 16_401;
const CUSTOMERS: u32 = 16_402;
const ORDER_ITEMS: u32 = 16_403;
const KEYWORD_TABLE: u32 = 16_404;
const ORDER_TOTALS: u32 = 16_405;
const INVOICES: u32 = 16_410;
const DAILY: u32 = 16_406;
const REMOTE: u32 = 16_407;

fn schema(oid: u32, name: &str) -> Schema {
    Schema {
        id: ObjectId::new(oid, name),
        owner: "app".into(),
        is_system: oid == CATALOG,
        comment: None,
    }
}

fn table(oid: u32, schema: u32, name: &str, kind: TableKind) -> Table {
    Table {
        id: ObjectId::new(oid, name),
        schema: Oid(schema),
        kind,
        persistence: Persistence::Permanent,
        is_partition: false,
        estimated_rows: None,
        owner: "app".into(),
        comment: None,
    }
}

fn view(oid: u32, schema: u32, name: &str) -> View {
    View {
        id: ObjectId::new(oid, name),
        schema: Oid(schema),
        owner: "app".into(),
        comment: None,
    }
}

fn function(oid: u32, name: &str, kind: FunctionKind, result: &str) -> Function {
    Function {
        id: ObjectId::new(oid, name),
        schema: Oid(CATALOG),
        kind,
        arguments: String::new(),
        result: Some(result.into()),
        language: "internal".into(),
        volatility: Volatility::Immutable,
        security_definer: false,
        owner: "postgres".into(),
        comment: None,
    }
}

fn columns(list: &[(&str, &str)]) -> Vec<Column> {
    list.iter()
        .enumerate()
        .map(|(i, (name, data_type))| Column {
            position: i16::try_from(i + 1).unwrap(),
            name: (*name).into(),
            data_type: (*data_type).into(),
            type_oid: Oid(23),
            nullable: true,
            default: None,
            identity: None,
            generated: None,
            collation: None,
            comment: None,
        })
        .collect()
}

/// A small shop database: `public` and `pg_catalog` on the search path, `sales` loaded but not
/// on it, `archive` not loaded at all. The columns of `order_totals` aren't loaded.
fn index() -> SchemaIndex {
    let mut index = SchemaIndex::new(vec!["app".into(), "public".into()]);
    index.set_schemas(&[
        schema(ARCHIVE, "archive"),
        schema(CATALOG, "pg_catalog"),
        schema(PUBLIC, "public"),
        schema(SALES, "sales"),
    ]);
    index.set_objects(
        Oid(PUBLIC),
        SchemaObjects::new(
            &[
                table(CUSTOMERS, PUBLIC, "customers", TableKind::Ordinary),
                table(ORDER_ITEMS, PUBLIC, "Order Items", TableKind::Ordinary),
                table(KEYWORD_TABLE, PUBLIC, "order", TableKind::Partitioned),
                table(ORDERS, PUBLIC, "orders", TableKind::Ordinary),
                table(REMOTE, PUBLIC, "remote_rates", TableKind::Foreign),
            ],
            &[view(ORDER_TOTALS, PUBLIC, "order_totals")],
            &[MaterializedView {
                id: ObjectId::new(DAILY, "daily_sales"),
                schema: Oid(PUBLIC),
                is_populated: true,
                owner: "app".into(),
                comment: None,
            }],
            &[],
        ),
    );
    index.set_objects(
        Oid(SALES),
        SchemaObjects::new(
            &[table(INVOICES, SALES, "invoices", TableKind::Ordinary)],
            &[],
            &[],
            &[],
        ),
    );
    index.set_objects(
        Oid(CATALOG),
        SchemaObjects::new(
            &[table(1259, CATALOG, "pg_class", TableKind::Ordinary)],
            &[],
            &[],
            &[
                function(2147, "count", FunctionKind::Aggregate, "bigint"),
                function(2803, "count", FunctionKind::Aggregate, "bigint"),
                function(870, "lower", FunctionKind::Function, "text"),
                function(
                    1299,
                    "now",
                    FunctionKind::Function,
                    "timestamp with time zone",
                ),
                function(3100, "row_number", FunctionKind::Window, "bigint"),
            ],
        ),
    );
    index.set_columns(
        Oid(ORDERS),
        &columns(&[
            ("id", "integer"),
            ("customer_id", "integer"),
            ("created_at", "timestamp with time zone"),
            ("total", "numeric(12,2)"),
        ]),
    );
    index.set_columns(
        Oid(CUSTOMERS),
        &columns(&[("id", "integer"), ("name", "text"), ("Email", "text")]),
    );
    index.set_columns(
        Oid(ORDER_ITEMS),
        &columns(&[("order_id", "integer"), ("sku", "text")]),
    );
    index.set_columns(
        Oid(INVOICES),
        &columns(&[("number", "text"), ("order_id", "integer")]),
    );
    index
}

/// Splits `marked` at its `|`: the text and the cursor.
fn at_cursor(marked: &str) -> (String, usize) {
    let cursor = marked.find('|').expect("the text marks the cursor with |");
    (marked.replacen('|', "", 1), cursor)
}

fn suggestions(marked: &str) -> Completions {
    let (text, cursor) = at_cursor(marked);
    complete(&index(), &text, cursor, 50).expect("something can be completed")
}

/// The labels of the first `n` suggestions.
fn labels(marked: &str, n: usize) -> Vec<String> {
    suggestions(marked)
        .suggestions
        .into_iter()
        .take(n)
        .map(|s| s.label)
        .collect()
}

fn context(marked: &str) -> CursorContext {
    let (text, cursor) = at_cursor(marked);
    analyze(&text, cursor).expect("something can be completed")
}

/// A readable summary of the completion at each cursor of the corpus, for the snapshot.
fn render(corpus: &[&str]) -> String {
    let mut out = String::new();
    for marked in corpus {
        let (text, cursor) = at_cursor(marked);
        writeln!(out, "## {marked}").unwrap();
        let Some(context) = analyze(&text, cursor) else {
            writeln!(out, "  (nothing to complete)\n").unwrap();
            continue;
        };
        let completions = suggest(&index(), &context, 8);
        writeln!(
            out,
            "  position: {:?}, prefix: {:?}, qualifier: {:?}",
            context.position, context.prefix, context.qualifier
        )
        .unwrap();
        let scope: Vec<String> = context
            .scope
            .iter()
            .map(|r| match &r.relation {
                Some(rel) => format!(
                    "{}={}{}",
                    r.reference,
                    rel.schema
                        .as_ref()
                        .map(|s| format!("{s}."))
                        .unwrap_or_default(),
                    rel.name
                ),
                None => format!("{}={:?}", r.reference, r.columns),
            })
            .collect();
        if !scope.is_empty() {
            writeln!(out, "  scope: {}", scope.join(", ")).unwrap();
        }
        if !completions.missing_columns.is_empty() || !completions.missing_schemas.is_empty() {
            writeln!(
                out,
                "  missing: columns {:?}, schemas {:?}",
                completions.missing_columns, completions.missing_schemas
            )
            .unwrap();
        }
        for s in &completions.suggestions {
            let mut line = format!("  {:?} {}", s.kind, s.label);
            if s.insert != s.label {
                write!(line, " => {}", s.insert).unwrap();
            }
            if let Some(detail) = &s.detail {
                write!(line, " : {detail}").unwrap();
            }
            if let Some(source) = &s.source {
                write!(line, " ({source})").unwrap();
            }
            writeln!(out, "{line}").unwrap();
        }
        writeln!(out).unwrap();
    }
    out
}

/// Cursor positions (`|`) and what completion makes of them.
const CORPUS: &[&str] = &[
    // Statements and their clauses.
    "|",
    "sel|",
    "SELECT 1; up|",
    "SELECT * FROM |",
    "SELECT * FROM ord|",
    "select * from ord|",
    "SELECT * FROM orders |",
    "SELECT * FROM orders o |",
    "SELECT * FROM orders AS |",
    "SELECT * FROM orders o JOIN customers c |",
    "SELECT * FROM orders, |",
    "SELECT * FROM sales.|",
    "SELECT * FROM archive.|",
    "SELECT * FROM \"Ord|",
    // Columns after an alias, and in WHERE and ORDER BY.
    "SELECT o.| FROM orders o",
    "SELECT o.cu| FROM orders o",
    "SELECT * FROM orders o JOIN customers c ON c.id = o.|",
    "SELECT * FROM orders o WHERE |",
    "SELECT * FROM orders o WHERE tot|",
    "SELECT * FROM orders o JOIN customers c ON c.id = o.customer_id WHERE c.|",
    "SELECT * FROM orders o JOIN customers c ON true ORDER BY |",
    "SELECT * FROM orders ORDER BY cre|",
    "SELECT * FROM orders GROUP BY |",
    "SELECT | FROM orders",
    "SELECT orders.| FROM orders",
    "SELECT public.orders.| FROM public.orders",
    "SELECT c.\"E| FROM customers c",
    "SELECT * FROM \"Order Items\" i WHERE i.|",
    "SELECT * FROM sales.invoices WHERE |",
    "SELECT * FROM order_totals t WHERE t.|",
    "SELECT * FROM archive.old_orders a WHERE a.|",
    // Functions and keywords in expressions.
    "SELECT co| FROM orders",
    "SELECT * FROM orders WHERE created_at < no|",
    "SELECT public.| ",
    // Subqueries, common table expressions and their columns.
    "SELECT * FROM orders o WHERE o.customer_id IN (SELECT c.| FROM customers c)",
    "SELECT * FROM orders o WHERE EXISTS (SELECT 1 FROM customers c WHERE c.id = |)",
    "SELECT * FROM (SELECT id, total AS amount, count(*) FROM orders) s WHERE s.|",
    "WITH big AS (SELECT id, total FROM orders WHERE total > 100) SELECT * FROM |",
    "WITH big AS (SELECT id, total FROM orders) SELECT b.| FROM big b",
    "WITH big(a, b) AS (SELECT 1, 2) SELECT * FROM big WHERE |",
    "SELECT * FROM generate_series(1, 3) AS g(n) WHERE g.|",
    // Writing statements.
    "INSERT INTO |",
    "INSERT INTO orders (|",
    "INSERT INTO orders (id, |) VALUES (1, 2)",
    "INSERT INTO orders |",
    "UPDATE |",
    "UPDATE orders |",
    "UPDATE orders SET |",
    "UPDATE orders SET total = |",
    "UPDATE orders SET total = total * 2, |",
    "DELETE FROM orders WHERE |",
    "DELETE FROM orders o USING customers c WHERE c.|",
    "TRUNCATE |",
    "EXPLAIN ANALYZE |",
    // Where nothing is suggested.
    "SELECT 'ord|'",
    "SELECT 1 -- ord|",
    "SELECT /* ord| */ 1",
    "SELECT 12|",
    "SELECT $1|",
    "CREATE TABLE |",
    "CREATE TABLE t (|",
    "SELECT total AS |",
];

#[test]
fn corpus() {
    insta::assert_snapshot!(render(CORPUS));
}

#[test]
fn columns_after_an_alias_are_the_aliased_tables() {
    assert_eq!(
        labels("SELECT o.| FROM orders o JOIN customers c ON true", 10),
        ["id", "customer_id", "created_at", "total"]
    );
    assert_eq!(
        labels("SELECT c.| FROM orders o JOIN customers c ON true", 10),
        ["id", "name", "Email"]
    );
    // The alias works before it is defined, and across lines.
    assert_eq!(
        labels("SELECT\n  c.n|\nFROM\n  customers AS c", 10),
        ["name"]
    );
}

#[test]
fn where_and_order_by_offer_the_columns_in_scope_first() {
    for marked in [
        "SELECT * FROM orders o JOIN customers c ON true WHERE |",
        "SELECT * FROM orders o JOIN customers c ON true ORDER BY |",
        "SELECT * FROM orders o JOIN customers c ON true GROUP BY |",
    ] {
        let found = suggestions(marked).suggestions;
        let columns: Vec<(String, Option<String>)> = found
            .iter()
            .take_while(|s| s.kind == SuggestionKind::Column)
            .map(|s| (s.label.clone(), s.source.clone()))
            .collect();
        assert_eq!(columns.len(), 7, "{marked}: {found:?}");
        assert!(columns.contains(&("customer_id".into(), Some("o".into()))));
        assert!(columns.contains(&("Email".into(), Some("c".into()))));
    }
}

#[test]
fn an_inner_query_sees_its_own_tables_first_and_the_outer_ones() {
    let found =
        suggestions("SELECT * FROM orders o WHERE EXISTS (SELECT 1 FROM sales.invoices i WHERE |)")
            .suggestions;
    let sources: Vec<Option<&str>> = found
        .iter()
        .filter(|s| s.kind == SuggestionKind::Column)
        .map(|s| s.source.as_deref())
        .collect();
    assert_eq!(sources.first(), Some(&Some("i")));
    assert!(sources.contains(&Some("o")));
    // The outer query doesn't see the inner one's tables.
    let outer = context("SELECT | FROM orders o WHERE EXISTS (SELECT 1 FROM sales.invoices i)");
    assert_eq!(outer.scope.len(), 1);
}

#[test]
fn names_are_inserted_quoted_when_they_must_be() {
    let found = suggestions("SELECT * FROM or|").suggestions;
    let insert = |label: &str| {
        found
            .iter()
            .find(|s| s.label == label)
            .map(|s| s.insert.clone())
    };
    assert_eq!(insert("orders").as_deref(), Some("orders"));
    assert_eq!(insert("order").as_deref(), Some("\"order\""));
    assert_eq!(insert("Order Items").as_deref(), Some("\"Order Items\""));
}

#[test]
fn the_replaced_range_covers_the_whole_word() {
    let (text, _) = at_cursor("SELECT * FROM orders WHERE tot|al_x > 1");
    let completions = complete(&index(), &text, 31, 10).unwrap();
    assert_eq!(&text[completions.replace.clone()], "total_x");
    let completions = complete(&index(), "SELECT \"Ord", 11, 10).unwrap();
    assert_eq!(completions.replace, 7..11);
}

#[test]
fn keyword_case_follows_what_was_typed() {
    assert_eq!(labels("sel|", 1), ["select"]);
    assert_eq!(labels("SEL|", 1), ["SELECT"]);
    assert_eq!(labels("Sel|", 1), ["SELECT"]);
    assert_eq!(labels("SELECT * FROM orders wh|", 1), ["where"]);
}

#[test]
fn missing_columns_and_schemas_are_reported() {
    let completions = suggestions("SELECT t.| FROM order_totals t");
    assert!(completions.suggestions.is_empty());
    assert_eq!(completions.missing_columns, [Oid(ORDER_TOTALS)]);
    let completions = suggestions("SELECT * FROM archive.|");
    assert_eq!(completions.missing_schemas, [Oid(ARCHIVE)]);
    let completions = suggestions("SELECT a.| FROM archive.x a");
    assert_eq!(completions.missing_schemas, [Oid(ARCHIVE)]);
}

#[test]
fn the_index_follows_the_search_path() {
    let index = index();
    assert_eq!(index.search_path(), ["app", "public"]);
    // `pg_catalog` first, then the schemas of the path that exist.
    assert_eq!(index.searched_schemas(), [Oid(CATALOG), Oid(PUBLIC)]);
    let mut explicit = SchemaIndex::new(vec!["public".into(), "pg_catalog".into()]);
    explicit.set_schemas(&[schema(CATALOG, "pg_catalog"), schema(PUBLIC, "public")]);
    assert_eq!(explicit.searched_schemas(), [Oid(PUBLIC), Oid(CATALOG)]);
    assert!(index.has_objects(Oid(PUBLIC)));
    assert!(!index.has_objects(Oid(ARCHIVE)));
    assert!(index.has_columns(Oid(ORDERS)));
    assert!(!index.has_columns(Oid(ORDER_TOTALS)));
    assert_eq!(index.schema_count(), 4);
}

#[test]
fn schemas_keep_their_objects_across_a_reload_of_the_list() {
    let mut index = index();
    index.set_schemas(&[schema(PUBLIC, "public"), schema(SALES, "renamed")]);
    assert!(index.has_objects(Oid(PUBLIC)));
    // A renamed schema's objects were loaded under its old name: load them again.
    assert!(!index.has_objects(Oid(SALES)));
    assert_eq!(index.schema_count(), 2);
    // Objects for a schema the index doesn't know are ignored.
    index.set_objects(Oid(999), SchemaObjects::default());
    assert!(!index.has_objects(Oid(999)));
}

#[test]
fn what_was_loaded_is_listed_so_it_can_load_again() {
    let mut index = index();
    assert_eq!(
        index.loaded_schemas(),
        [Oid(CATALOG), Oid(PUBLIC), Oid(SALES)]
    );
    let mut columns = vec![Oid(CUSTOMERS), Oid(ORDER_ITEMS), Oid(ORDERS), Oid(INVOICES)];
    columns.sort_unstable_by_key(|oid| oid.0);
    assert_eq!(index.loaded_columns(), columns);
    assert!(index.has_relation(Oid(INVOICES)));
    // Once `sales` is renamed, its objects aren't loaded, and so neither are the columns of its
    // tables.
    index.set_schemas(&[
        schema(CATALOG, "pg_catalog"),
        schema(PUBLIC, "public"),
        schema(SALES, "renamed"),
    ]);
    assert_eq!(index.loaded_schemas(), [Oid(CATALOG), Oid(PUBLIC)]);
    assert!(!index.has_relation(Oid(INVOICES)));
    assert!(!index.loaded_columns().contains(&Oid(INVOICES)));
}

#[test]
fn overloads_are_one_function() {
    let objects = &index();
    let catalog = objects
        .schemas
        .iter()
        .find(|s| s.oid == Oid(CATALOG))
        .and_then(|s| s.objects.as_ref())
        .unwrap();
    let count = &catalog.functions()[0];
    assert_eq!((count.name.as_str(), count.overloads), ("count", 2));
    assert_eq!(catalog.relations().len(), 1);
}

#[test]
fn the_limit_keeps_the_best() {
    let (text, cursor) = at_cursor("SELECT * FROM |");
    let all = complete(&index(), &text, cursor, 100).unwrap().suggestions;
    let some = complete(&index(), &text, cursor, 3).unwrap().suggestions;
    assert_eq!(some, all[..3]);
    assert!(
        complete(&index(), &text, cursor, 0)
            .unwrap()
            .suggestions
            .is_empty()
    );
}

#[test]
fn cursors_out_of_bounds_are_clamped() {
    let text = "SELECT é";
    assert!(analyze(text, 100).is_some());
    // Inside the two bytes of `é`: the word up to the character before.
    let context = analyze(text, text.len() - 1).unwrap();
    assert_eq!(context.prefix, "");
    assert!(analyze("", 0).is_some());
}
