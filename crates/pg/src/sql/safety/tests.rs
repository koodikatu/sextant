use super::*;
use proptest::prelude::*;

/// Statements that need confirmation, each with something tricky about it.
const DANGEROUS: &[&str] = &[
    // DROP, of every common kind.
    "DROP TABLE orders",
    "drop table if exists public.orders, \"Order Items\" cascade",
    "DROP VIEW v",
    "DROP MATERIALIZED VIEW IF EXISTS reports.daily",
    "DROP INDEX CONCURRENTLY IF EXISTS orders_pkey",
    "DROP SCHEMA app CASCADE",
    "DROP DATABASE shop",
    "DROP FUNCTION f(integer), g(text, int) RESTRICT",
    "DROP TEXT SEARCH CONFIGURATION english_custom",
    "DROP FOREIGN DATA WRAPPER w",
    "DROP OWNED BY app_user",
    "DROP POLICY p ON orders",
    "DROP SEQUENCE s",
    "DROP TYPE mood",
    "DROP EXTENSION hstore",
    "DROP FROBNICATOR x",
    // TRUNCATE.
    "TRUNCATE orders",
    "TRUNCATE TABLE ONLY public.orders, items * RESTART IDENTITY CASCADE",
    // DELETE and UPDATE without WHERE.
    "DELETE FROM orders",
    "delete from only public.orders returning *",
    "DELETE FROM orders USING customers",
    "DELETE FROM orders o RETURNING (SELECT 1 FROM t WHERE t.id = o.id)",
    "UPDATE orders SET status = 'done'",
    "UPDATE ONLY orders AS o SET total = (SELECT sum(x) FROM items WHERE items.o = o.id)",
    "UPDATE orders SET total = 0 FROM customers",
    "UPDATE \"Orders\" SET a = CASE WHEN b THEN 1 ELSE 2 END",
    // Comments around and inside.
    "/* cleanup */ DELETE /* all of it */ FROM -- yes\n orders",
    "-- WHERE id = 1\nDELETE FROM orders",
    "DELETE FROM orders -- WHERE id = 1",
    // Inside WITH, and after it.
    "WITH gone AS (DELETE FROM orders RETURNING id) SELECT count(*) FROM gone",
    "WITH a AS (SELECT 1 WHERE true) UPDATE orders SET x = 1",
    "WITH a AS MATERIALIZED (UPDATE orders SET x = 1 RETURNING *), b AS (SELECT * FROM a WHERE x > 0) SELECT * FROM b",
    "WITH RECURSIVE r AS (SELECT 1) DELETE FROM orders",
    "INSERT INTO archive WITH moved AS (DELETE FROM orders RETURNING *) SELECT * FROM moved",
    // EXPLAIN ANALYZE runs the statement.
    "EXPLAIN ANALYZE DELETE FROM orders",
    "EXPLAIN ANALYZE VERBOSE UPDATE orders SET a = 1",
    "EXPLAIN (ANALYZE, BUFFERS) DELETE FROM orders",
    "EXPLAIN (FORMAT JSON, ANALYZE true) DELETE FROM orders",
    // ALTER TABLE ... DROP COLUMN.
    "ALTER TABLE orders DROP COLUMN total",
    "ALTER TABLE IF EXISTS ONLY public.orders DROP total CASCADE, DROP COLUMN IF EXISTS note",
    "ALTER TABLE orders ADD COLUMN x int, DROP COLUMN y",
    // Several dangers in one statement.
    "WITH a AS (DELETE FROM x) UPDATE y SET z = 1",
];

/// Statements that must never ask: they change nothing, or only what their `WHERE` picks, or
/// look destructive only on the surface.
const SAFE: &[&str] = &[
    "SELECT 1",
    "SELECT * FROM orders WHERE id = 1 FOR UPDATE",
    "SELECT * FROM orders FOR NO KEY UPDATE SKIP LOCKED",
    "DELETE FROM orders WHERE id = 1",
    "DELETE FROM orders WHERE CURRENT OF c",
    "delete from orders using customers c where c.id = orders.c",
    "UPDATE orders SET a = 1 WHERE id = 2",
    "UPDATE orders SET a = 1 FROM customers WHERE customers.id = orders.c",
    "UPDATE orders SET a = (SELECT 1) WHERE (id) = (2)",
    "WITH gone AS (DELETE FROM orders WHERE id = 1 RETURNING id) SELECT * FROM gone",
    "WITH a AS (SELECT 1) UPDATE orders SET x = 1 WHERE id IN (SELECT * FROM a)",
    "INSERT INTO orders VALUES (1) ON CONFLICT (id) DO UPDATE SET a = excluded.a",
    "INSERT INTO orders VALUES (1) ON CONFLICT DO NOTHING",
    "MERGE INTO t USING s ON t.id = s.id WHEN MATCHED THEN DELETE WHEN NOT MATCHED THEN INSERT VALUES (s.id)",
    "MERGE INTO t USING s ON (t.id = s.id) WHEN MATCHED AND (s.x) THEN UPDATE SET a = 1",
    "CREATE TABLE t (id int REFERENCES u ON DELETE CASCADE ON UPDATE SET NULL)",
    "ALTER TABLE t ADD FOREIGN KEY (a) REFERENCES u (b) ON DELETE CASCADE",
    "CREATE TRIGGER trg AFTER INSERT OR UPDATE OR DELETE ON t FOR EACH ROW EXECUTE FUNCTION f()",
    "CREATE POLICY p ON t FOR DELETE USING (true)",
    "GRANT SELECT, UPDATE, DELETE ON t TO app",
    "GRANT SELECT (a), UPDATE (b) ON t TO app",
    "REVOKE DELETE ON t FROM app",
    "ALTER DEFAULT PRIVILEGES GRANT UPDATE ON TABLES TO app",
    // Strings, quoted identifiers, dollar quotes and comments.
    "SELECT 'DELETE FROM orders', 'DROP TABLE x'",
    "SELECT \"delete\", \"drop\" FROM t",
    "SELECT $$TRUNCATE orders$$",
    "SELECT 1 -- DROP TABLE orders",
    "/* DELETE FROM orders */ SELECT 1",
    "INSERT INTO log (msg) VALUES (E'UPDATE t SET a = 1\\'')",
    // Definitions run nothing.
    "CREATE FUNCTION purge() RETURNS void LANGUAGE sql AS $$DELETE FROM orders$$",
    "CREATE OR REPLACE PROCEDURE p() LANGUAGE sql BEGIN ATOMIC DELETE FROM orders; END",
    "CREATE RULE r AS ON DELETE TO t DO INSTEAD DELETE FROM u",
    "CREATE OR REPLACE RULE r AS ON UPDATE TO t DO ALSO (UPDATE u SET a = 1)",
    "DO $$BEGIN DROP TABLE orders; END$$",
    "PREPARE purge AS DELETE FROM orders",
    // Only planned.
    "EXPLAIN DELETE FROM orders",
    "EXPLAIN VERBOSE UPDATE orders SET a = 1",
    "EXPLAIN (ANALYZE false) DELETE FROM orders",
    "EXPLAIN (ANALYZE off, COSTS) DELETE FROM orders",
    // ALTER TABLE drops that lose no data.
    "ALTER TABLE t DROP CONSTRAINT c",
    "ALTER TABLE t ALTER COLUMN a DROP DEFAULT",
    "ALTER TABLE t ALTER COLUMN a DROP NOT NULL",
    "ALTER TABLE t ALTER a DROP EXPRESSION",
    "ALTER TABLE t ALTER a DROP IDENTITY IF EXISTS",
    "ALTER TABLE t ADD COLUMN b int",
    "ALTER INDEX i RENAME TO j",
    "ALTER TABLE",
    // Words that only look like the statements.
    "SELECT drop, truncate FROM t",
    "VACUUM",
    "CREATE INDEX i ON t (a)",
    "COMMENT ON TABLE t IS 'DROP me'",
    "",
    "-- only a comment",
];

fn report(sql: &str) -> String {
    let dangers = dangers(sql);
    let lines: Vec<String> = dangers
        .iter()
        .map(|danger| match danger {
            Danger::Drop { object, names } => format!("drop {object}: {}", names.join(" | ")),
            Danger::Truncate { tables } => format!("truncate: {}", tables.join(" | ")),
            Danger::DeleteAll { table } => format!("delete all: {table}"),
            Danger::UpdateAll { table } => format!("update all: {table}"),
            Danger::DropColumns { table, columns } => {
                format!("drop columns of {table}: {}", columns.join(" | "))
            }
        })
        .collect();
    format!("{sql}\n  => {}", lines.join("; "))
}

#[test]
fn every_dangerous_statement_is_found_and_named() {
    for sql in DANGEROUS {
        assert!(!dangers(sql).is_empty(), "not found: {sql}");
    }
    let report: Vec<String> = DANGEROUS.iter().map(|sql| report(sql)).collect();
    insta::assert_snapshot!(report.join("\n\n"));
}

#[test]
fn safe_statements_never_ask() {
    for sql in SAFE {
        assert_eq!(dangers(sql), [], "{sql}");
    }
}

#[test]
fn scripts_report_each_statement_by_index() {
    let script = Script::new("SELECT 1; DROP TABLE a; DELETE FROM b WHERE x; TRUNCATE c, d;");
    let found = script_dangers(&script);
    assert_eq!(
        found,
        [
            Found {
                statement: 1,
                danger: Danger::Drop {
                    object: "TABLE".into(),
                    names: vec!["a".into()],
                },
            },
            Found {
                statement: 3,
                danger: Danger::Truncate {
                    tables: vec!["c".into(), "d".into()],
                },
            },
        ]
    );
    // A semicolon in a string doesn't make a statement.
    assert_eq!(script_dangers(&Script::new("SELECT ';DELETE FROM a'")), []);
}

#[test]
fn incomplete_statements_find_nothing_to_name() {
    for sql in [
        "DELETE",
        "DELETE FROM",
        "UPDATE",
        "ALTER TABLE t DROP",
        "EXPLAIN",
    ] {
        assert_eq!(dangers(sql), [], "{sql}");
    }
    assert_eq!(
        dangers("DROP"),
        [],
        "nothing named, nothing to confirm: the server refuses it"
    );
}

#[test]
fn only_statements_that_turn_read_only_off_lift_it() {
    for sql in [
        "SET default_transaction_read_only = off",
        "set session default_transaction_read_only to false",
        "SET LOCAL transaction_read_only TO 0",
        "SET transaction_read_only = 'off'",
        "BEGIN READ WRITE",
        "START TRANSACTION ISOLATION LEVEL SERIALIZABLE, READ WRITE",
        "SET TRANSACTION READ WRITE",
        "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE",
        "SELECT set_config('default_transaction_read_only', 'off', false)",
        "select pg_catalog.set_config('transaction_read_only', 'false', true)",
    ] {
        assert!(lifts_read_only(sql), "{sql}");
    }
    for sql in [
        "SET default_transaction_read_only = on",
        "SET default_transaction_read_only TO DEFAULT",
        "SET transaction_read_only = 'true'",
        "RESET default_transaction_read_only",
        "RESET ALL",
        "BEGIN",
        "BEGIN READ ONLY",
        "SET search_path = app",
        "SET application_name = 'read write'",
        "SELECT set_config('search_path', 'x', false)",
        "SELECT 'default_transaction_read_only'",
        "SET default_transaction_read_only",
        "",
    ] {
        assert!(!lifts_read_only(sql), "{sql}");
    }
}

/// Queries that only read, so exporting all their rows may run them again.
const READING: &[&str] = &[
    "SELECT * FROM orders",
    "select 1",
    "VALUES (1, 'a'), (2, 'b')",
    "TABLE public.orders",
    "SHOW search_path",
    "WITH recent AS (SELECT * FROM orders WHERE at > now() - interval '1 day') SELECT * FROM recent",
    "SELECT * FROM orders FOR UPDATE",
    "SELECT * FROM orders FOR NO KEY UPDATE SKIP LOCKED",
    "SELECT 'insert into t values (1)' AS sql, \"delete\" FROM t",
    "EXPLAIN DELETE FROM orders",
    "EXPLAIN ANALYZE SELECT * FROM orders",
    "/* report */ SELECT count(*) FROM orders -- all of them",
];

/// Statements that write, or can't be told apart from ones that do.
const WRITING: &[&str] = &[
    "INSERT INTO orders VALUES (1) RETURNING *",
    "UPDATE orders SET a = 1 WHERE id = 2 RETURNING *",
    "DELETE FROM orders WHERE id = 1 RETURNING *",
    "MERGE INTO t USING s ON t.id = s.id WHEN MATCHED THEN DELETE",
    "WITH gone AS (DELETE FROM orders WHERE id = 1 RETURNING *) SELECT * FROM gone",
    "WITH moved AS (UPDATE t SET a = 1 RETURNING *) SELECT * FROM moved",
    "SELECT * INTO archive FROM orders",
    "EXPLAIN ANALYZE DELETE FROM orders",
    "EXPLAIN (ANALYZE) UPDATE t SET a = 1",
    "SELECT delete FROM t",
    "CALL refresh()",
    "FETCH 10 FROM c",
    "COPY orders TO STDOUT",
    "CREATE TABLE t AS SELECT 1",
    "",
];

#[test]
fn only_queries_without_writes_only_read() {
    for sql in READING {
        assert!(only_reads(sql), "{sql}");
    }
    for sql in WRITING {
        assert!(!only_reads(sql), "{sql}");
    }
}

#[test]
fn a_simple_query_names_the_table_it_reads() {
    for (sql, table) in [
        ("SELECT * FROM orders", "orders"),
        (
            "select id, name from public.\"Order Items\" where id > 1",
            "public.\"Order Items\"",
        ),
        (
            "SELECT * FROM ONLY sales.orders AS o ORDER BY o.id LIMIT 10",
            "sales.orders",
        ),
        ("SELECT o.* FROM orders o WHERE o.total > 0", "orders"),
        ("SELECT * FROM orders * FOR UPDATE", "orders"),
        ("SELECT extract(year FROM at) FROM orders", "orders"),
        ("TABLE app.orders", "app.orders"),
        ("SELECT a FROM t GROUP BY a HAVING count(*) > 1", "t"),
    ] {
        assert_eq!(source_table(sql).as_deref(), Some(table), "{sql}");
    }
    for sql in [
        "SELECT * FROM orders JOIN items USING (order_id)",
        "SELECT * FROM orders o NATURAL JOIN items",
        "SELECT * FROM orders, items",
        "SELECT * FROM generate_series(1, 10)",
        "SELECT * FROM (SELECT 1) AS s",
        "SELECT * FROM a UNION SELECT * FROM b",
        "SELECT * FROM a WHERE x EXCEPT SELECT * FROM b",
        "WITH x AS (SELECT 1) SELECT * FROM x",
        "SELECT 1",
        "SELECT * FROM",
        "SELECT * FROM t AS",
        "VALUES (1)",
        "",
    ] {
        assert_eq!(source_table(sql), None, "{sql}");
    }
}

/// Puts a comment or white space between every two tokens of `sql`.
fn padded(sql: &str, pads: &[u8]) -> String {
    let mut out = String::new();
    let mut last = 0;
    let tokens = crate::lexer::tokenize(sql).filter(|token| !token.kind().is_trivia());
    for (index, token) in tokens.enumerate() {
        out.push_str(&sql[last..token.start()]);
        out.push_str(
            match pads.get(index % pads.len().max(1)).copied().unwrap_or(0) % 4 {
                0 => " ",
                1 => " /* x; WHERE */ ",
                2 => "\n-- WHERE\n",
                _ => "\t",
            },
        );
        out.push_str(&sql[token.range()]);
        last = token.end();
    }
    out.push_str(&sql[last..]);
    out
}

proptest! {
    /// Any input reads without a panic.
    #[test]
    fn any_text_is_read_without_panicking(text in "\\PC{0,200}") {
        let _ = dangers(&text);
        let _ = lifts_read_only(&text);
        let _ = only_reads(&text);
        let _ = source_table(&text);
        let _ = script_dangers(&Script::new(text));
    }

    /// Comments and white space between tokens change nothing.
    #[test]
    fn comments_between_tokens_change_nothing(
        index in 0..DANGEROUS.len() + SAFE.len(),
        pads in proptest::collection::vec(any::<u8>(), 1..8),
    ) {
        let sql = DANGEROUS.iter().chain(SAFE).nth(index).copied().unwrap_or_default();
        let found = dangers(sql);
        let padded = padded(sql, &pads);
        prop_assert_eq!(dangers(&padded).len(), found.len(), "{}", padded);
        prop_assert_eq!(lifts_read_only(&padded), lifts_read_only(sql));
    }
}
