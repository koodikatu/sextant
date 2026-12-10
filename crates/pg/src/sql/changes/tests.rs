use super::*;
use proptest::prelude::*;

/// Statements and what they change, each with something tricky about it.
const CORPUS: &[&str] = &[
    // Tables, and the sequences of their serial columns.
    "CREATE TABLE orders (id serial PRIMARY KEY, total numeric)",
    "create unlogged table if not exists Shop.\"Order Items\" (a int)",
    "CREATE TEMP TABLE scratch AS SELECT 1",
    "CREATE FOREIGN TABLE remote.t (a int) SERVER s",
    "ALTER TABLE orders ADD COLUMN placed_at timestamptz, ADD COLUMN note text",
    "ALTER TABLE IF EXISTS ONLY public.orders RENAME TO purchases",
    "ALTER TABLE orders SET SCHEMA archive",
    "DROP TABLE orders, public.items",
    "DROP TABLE IF EXISTS a.b RESTRICT",
    // Views and materialized views.
    "CREATE OR REPLACE VIEW v (a, b) AS SELECT 1, 2",
    "CREATE RECURSIVE VIEW tree (n) AS VALUES (1)",
    "CREATE MATERIALIZED VIEW reports.daily AS SELECT now()",
    "ALTER MATERIALIZED VIEW daily RENAME COLUMN a TO b",
    "DROP VIEW v",
    // Sequences, functions, procedures, aggregates, types and domains.
    "CREATE SEQUENCE s",
    "CREATE OR REPLACE FUNCTION app.f(a int, b text) RETURNS int AS $$ SELECT 1 $$ LANGUAGE sql",
    "DROP FUNCTION f(integer), g(text, int)",
    "CREATE PROCEDURE p() LANGUAGE sql AS $$ $$",
    "ALTER ROUTINE r() RENAME TO s",
    "CREATE AGGREGATE total (numeric) (sfunc = numeric_add, stype = numeric)",
    "CREATE TYPE mood AS ENUM ('sad', 'ok')",
    "CREATE DOMAIN positive AS int CHECK (VALUE > 0)",
    // Comments.
    "COMMENT ON TABLE orders IS 'All the orders'",
    "COMMENT ON COLUMN shop.orders.total IS 'With tax'",
    "COMMENT ON COLUMN orders.total IS NULL",
    "COMMENT ON SCHEMA app IS 'The app'",
    "COMMENT ON INDEX orders_pkey IS 'x'",
    "COMMENT ON EXTENSION hstore IS 'x'",
    // Schemas.
    "CREATE SCHEMA IF NOT EXISTS app",
    "ALTER SCHEMA app RENAME TO application",
    "DROP SCHEMA app CASCADE",
    // Anything may change.
    "DROP TABLE orders CASCADE",
    "ALTER TABLE orders DROP COLUMN total CASCADE",
    "CREATE EXTENSION hstore",
    "DROP OWNED BY someone",
    "REASSIGN OWNED BY a TO b",
    "CREATE FROBNICATOR x",
    // Nothing the model shows.
    "CREATE UNIQUE INDEX CONCURRENTLY orders_total ON orders (total)",
    "DROP INDEX orders_total",
    "CREATE OR REPLACE TRIGGER t BEFORE INSERT ON orders EXECUTE FUNCTION f()",
    "CREATE ROLE reader",
    "ALTER DEFAULT PRIVILEGES GRANT SELECT ON TABLES TO reader",
    "ALTER SYSTEM SET work_mem = '8MB'",
    "CREATE DATABASE shop",
    "CREATE POLICY p ON orders USING (true)",
    // Not DDL.
    "SELECT 'CREATE TABLE x'",
    "INSERT INTO orders VALUES (1)",
    "-- CREATE TABLE x\nSELECT 1",
    "GRANT SELECT ON orders TO reader",
    "TRUNCATE orders",
    "COMMENT",
    "CREATE",
    "",
];

#[test]
fn statements_change_what_they_name() {
    let found: Vec<String> = CORPUS
        .iter()
        .map(|sql| format!("{sql}\n  => {:?}", schema_change(sql)))
        .collect();
    insta::assert_snapshot!(found.join("\n"));
}

fn name(schema: Option<&str>, name: &str) -> ObjectName {
    ObjectName {
        schema: schema.map(str::to_owned),
        name: name.to_owned(),
    }
}

#[test]
fn a_new_table_names_its_schema_and_its_kinds() {
    assert_eq!(
        schema_change("CREATE TABLE \"Sales\".Orders (id int)"),
        Some(SchemaChange::Objects {
            kinds: vec![SchemaObjectKind::Table, SchemaObjectKind::Sequence],
            names: vec![name(Some("Sales"), "orders")],
            columns: true,
        })
    );
}

#[test]
fn moving_an_object_names_both_schemas() {
    assert_eq!(
        schema_change("ALTER VIEW app.v SET SCHEMA archive"),
        Some(SchemaChange::Objects {
            kinds: vec![SchemaObjectKind::View],
            names: vec![name(Some("app"), "v"), name(Some("archive"), "v")],
            columns: true,
        })
    );
}

#[test]
fn a_column_comment_names_its_relation() {
    assert_eq!(
        schema_change("COMMENT ON COLUMN db.shop.orders.total IS 'x'"),
        Some(SchemaChange::Objects {
            kinds: vec![],
            names: vec![name(Some("shop"), "orders")],
            columns: true,
        })
    );
    assert_eq!(schema_change("COMMENT ON COLUMN total IS 'x'"), None);
}

#[test]
fn a_kind_without_a_readable_name_changes_it_anywhere() {
    assert_eq!(
        schema_change("DROP SEQUENCE"),
        Some(SchemaChange::Objects {
            kinds: vec![SchemaObjectKind::Sequence],
            names: vec![],
            columns: false,
        })
    );
}

#[test]
fn an_unclosed_argument_list_ends_the_names() {
    assert_eq!(
        schema_change("DROP FUNCTION f(int, g"),
        Some(SchemaChange::Objects {
            kinds: vec![SchemaObjectKind::Function],
            names: vec![name(None, "f")],
            columns: false,
        })
    );
}

proptest! {
    /// Any text gets an answer, and one that only DDL can give.
    #[test]
    fn never_panics_and_only_ddl_changes_the_schema(sql in "\\PC{0,80}") {
        let change = schema_change(&sql);
        let first = words(&sql).first().map(|word| word.text.to_ascii_lowercase());
        if change.is_some() {
            prop_assert!(matches!(
                first.as_deref(),
                Some("create" | "alter" | "drop" | "comment" | "reassign")
            ));
        }
    }

    /// Whatever follows `CREATE TABLE name`, the table is named.
    #[test]
    fn a_created_table_is_always_named(table in "[a-z_][a-z0-9_]{0,20}", rest in "\\PC{0,40}") {
        prop_assume!(!BEFORE_NAME.contains(&table.as_str()));
        prop_assume!(!rest.trim_start().starts_with('.'));
        let sql = format!("CREATE TABLE {table} {rest}");
        let Some(SchemaChange::Objects { names, .. }) = schema_change(&sql) else {
            // `CASCADE` in the rest makes it anything.
            prop_assert!(sql.to_ascii_lowercase().contains("cascade"));
            return Ok(());
        };
        prop_assert_eq!(names.first().map(|n| n.name.as_str()), Some(table.as_str()));
    }
}
