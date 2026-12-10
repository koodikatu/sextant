//! The lexer agrees with PostgreSQL: on its SQL and PL/pgSQL key words, and on where strings,
//! quoted identifiers, comments, numbers and operators start and end. Run against every
//! supported major version.

use std::collections::BTreeSet;

use sextant_pg::lexer::{self, TokenKind};
use sextant_pg::test_support::{self, TestDatabase};

/// The kinds of the tokens of `sql` that aren't white space.
fn kinds(sql: &str) -> Vec<TokenKind> {
    lexer::tokenize(sql)
        .map(|token| token.kind())
        .filter(|kind| *kind != TokenKind::Whitespace)
        .collect()
}

/// The text of the tokens of `sql` that aren't white space.
fn texts(sql: &str) -> Vec<&str> {
    lexer::tokenize(sql)
        .filter(|token| token.kind() != TokenKind::Whitespace)
        .map(|token| &sql[token.range()])
        .collect()
}

#[tokio::test]
async fn knows_every_keyword_of_the_server() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();

    let rows = client
        .query("SELECT word FROM pg_get_keywords()", &[])
        .await
        .unwrap();
    let server: BTreeSet<String> = rows.iter().map(|row| row.get(0)).collect();
    assert!(server.len() > 400);
    let missing: Vec<&String> = server
        .iter()
        .filter(|word| !lexer::is_keyword(word))
        .collect();
    assert!(
        missing.is_empty(),
        "key words of PostgreSQL {} missing from the lexer: {missing:?}",
        test_support::version().unwrap()
    );
}

#[tokio::test]
async fn literals_end_where_the_server_ends_them() {
    use TokenKind::{
        BlockComment, DollarString, LineComment, Number, Operator, QuotedIdentifier, String, Word,
    };

    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();

    // Each case is an expression, the value the server makes of it, and the tokens the lexer
    // must see in it.
    let cases: &[(&str, &str, &[TokenKind])] = &[
        ("'it''s'", "it's", &[String]),
        (r"'a\' || 'b'", r"a\b", &[String, Operator, String]),
        (r"E'it\'s\\'", r"it's\", &[String]),
        ("E'tab\\there'", "tab\there", &[String]),
        ("U&'d\\0061t'", "dat", &[String]),
        (
            "x'1F'::int::text",
            "31",
            &[
                String,
                TokenKind::DoubleColon,
                Word,
                TokenKind::DoubleColon,
                Word,
            ],
        ),
        ("$$it's$$", "it's", &[DollarString]),
        ("$q$ $$ 'x $q$", " $$ 'x ", &[DollarString]),
        ("$$ '$$ || 'x'", " 'x", &[DollarString, Operator, String]),
        (
            "'a' /* 'b' */ || 'c'",
            "ac",
            &[String, BlockComment, Operator, String],
        ),
        (
            "'a' /* 1 /* 2 */ 'b' */ || 'c'",
            "ac",
            &[String, BlockComment, Operator, String],
        ),
        (
            "'a' -- || 'b'\n|| 'c'",
            "ac",
            &[String, LineComment, Operator, String],
        ),
        (
            "(2*/**/3)::text",
            "6",
            &[
                TokenKind::OpenParen,
                Number,
                Operator,
                BlockComment,
                Number,
                TokenKind::CloseParen,
                TokenKind::DoubleColon,
                Word,
            ],
        ),
        (
            "(1.5e-3 + .5 + 5.)::text",
            "5.5015",
            &[
                TokenKind::OpenParen,
                Number,
                Operator,
                Number,
                Operator,
                Number,
                TokenKind::CloseParen,
                TokenKind::DoubleColon,
                Word,
            ],
        ),
    ];
    for (expression, expected, tokens) in cases {
        let sql = format!("SELECT {expression}");
        let row = client.query_one(&sql, &[]).await.unwrap();
        let value: std::string::String = row.get(0);
        assert_eq!(value, *expected, "{sql}");
        assert_eq!(kinds(expression), *tokens, "{expression}");
    }

    let row = client
        .query_one(r#"SELECT 1 AS "a""b", 2 AS U&"\0441""#, &[])
        .await
        .unwrap();
    let names: Vec<&str> = row.columns().iter().map(|column| column.name()).collect();
    assert_eq!(names, ["a\"b", "\u{441}"]);
    assert_eq!(
        kinds(r#""a""b" U&"\0441""#),
        [QuotedIdentifier, QuotedIdentifier]
    );

    // Underscores and prefixed integers are numbers from PostgreSQL 16 on.
    if test_support::version().unwrap() >= 16 {
        let row = client
            .query_one("SELECT (0x1F + 0o17 + 0b11 + 1_000)::text", &[])
            .await
            .unwrap();
        let value: std::string::String = row.get(0);
        assert_eq!(value, "1049");
        assert_eq!(kinds("0x1F 0o17 0b11 1_000"), [Number; 4]);
    }
}

#[tokio::test]
async fn operators_end_where_the_server_ends_them() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();

    // Operators that end in `-` and contain a character no SQL operator has. Each subtracts,
    // so it only gives the expected value if the server reads it as one operator.
    for operator in ["@-", "~-", "|/-", "!-"] {
        client
            .batch_execute(&format!(
                "CREATE OPERATOR {operator} (LEFTARG = int, RIGHTARG = int, FUNCTION = int4mi)"
            ))
            .await
            .unwrap();
    }

    // Each case is an expression, the value the server makes of it, and the tokens the lexer
    // must see in it.
    let cases: &[(&str, &str, &[&str])] = &[
        ("-2=-2", "true", &["-", "2", "=", "-", "2"]),
        ("3*-2", "-6", &["3", "*", "-", "2"]),
        ("1<+2", "true", &["1", "<", "+", "2"]),
        ("-1=+-1", "true", &["-", "1", "=", "+", "-", "1"]),
        ("1<=+-1", "false", &["1", "<=", "+", "-", "1"]),
        ("5@-3", "2", &["5", "@-", "3"]),
        ("5~-3", "2", &["5", "~-", "3"]),
        ("5|/-3", "2", &["5", "|/-", "3"]),
        ("5!-3", "2", &["5", "!-", "3"]),
    ];
    for (expression, expected, tokens) in cases {
        let sql = format!("SELECT ({expression})::text");
        let row = client.query_one(&sql, &[]).await.unwrap();
        let value: String = row.get(0);
        assert_eq!(value, *expected, "{sql}");
        assert_eq!(texts(expression), *tokens, "{expression}");
    }
}

/// The names in the PL/pgSQL of [`runs_plpgsql_that_uses_its_key_words`] that are neither SQL
/// nor PL/pgSQL key words: its variables, labels, cursors, tables, columns and functions. Every
/// other word in that code must be a key word.
const PLPGSQL_NAMES: &[&str] = &[
    "concat_ws",
    "count",
    "counted",
    "counting",
    "division_by_zero",
    "entry",
    "fetched",
    "g",
    "generate_series",
    "here",
    "i",
    "l",
    "low",
    "matrix",
    "n",
    "negated",
    "ns",
    "nspname",
    "numbers",
    "oid",
    "others",
    "pair",
    "pg_log",
    "pg_namespace",
    "regproc",
    "routine",
    "step",
    "text",
    "title",
    "total",
    "upper_bound",
    "v",
    "v_column",
    "v_constraint",
    "v_context",
    "v_datatype",
    "v_detail",
    "v_hint",
    "v_message",
    "v_schema",
    "v_state",
    "v_table",
];

/// Loops, conditions, cursors, dynamic SQL, diagnostics and messages.
const PLPGSQL_LOOPS: &str = r#"
#variable_conflict use_variable
#print_strict_params on
<<counting>>
DECLARE
    total int := 0;
    step CONSTANT int NOT NULL DEFAULT 2;
    upper_bound ALIAS FOR $1;
    negated total%TYPE;
    ns pg_namespace%ROWTYPE;
    matrix int[] := ARRAY[[1, 2], [3, 4]];
    pair int[];
    counted bigint;
    fetched int;
    numbers SCROLL CURSOR FOR SELECT g FROM generate_series(1, 5) AS g;
    others NO SCROLL CURSOR (low int) IS SELECT g FROM generate_series(low, 5) AS g;
    i int;
    title text COLLATE "C" := 'loops';
BEGIN
    FOR i IN REVERSE upper_bound..1 BY step LOOP
        total := total + i;
    END LOOP;
    WHILE total < 100 LOOP
        total := total * 2;
        EXIT WHEN total > 50;
        CONTINUE WHEN total < 10;
    END LOOP;
    FOREACH pair SLICE 1 IN ARRAY matrix LOOP
        total := total + pair[1];
    END LOOP;
    IF total < 0 THEN
        total := 0;
    ELSIF total = 0 THEN
        total := 1;
    ELSEIF total > 1000 THEN
        total := 1000;
    ELSE
        total := total + 1;
    END IF;
    CASE WHEN total > 0 THEN negated := -total; ELSE negated := 0; END CASE;
    OPEN numbers;
    FETCH LAST FROM numbers INTO fetched;
    FETCH PRIOR FROM numbers INTO fetched;
    FETCH FIRST FROM numbers INTO fetched;
    FETCH NEXT FROM numbers INTO fetched;
    FETCH ABSOLUTE 4 FROM numbers INTO fetched;
    FETCH RELATIVE -1 FROM numbers INTO fetched;
    MOVE FORWARD 1 FROM numbers;
    MOVE BACKWARD 2 FROM numbers;
    FETCH numbers INTO fetched;
    CLOSE numbers;
    OPEN others(4);
    FETCH others INTO i;
    CLOSE others;
    PERFORM count(*) FROM pg_namespace;
    SELECT * INTO STRICT ns FROM pg_namespace WHERE nspname = 'pg_catalog';
    EXECUTE 'SELECT count(*) FROM generate_series(1, $1)' INTO counted USING upper_bound;
    GET DIAGNOSTICS counted = ROW_COUNT;
    ASSERT counted = 1, 'one row';
    RAISE DEBUG 'debug %', total;
    RAISE LOG 'log %', total;
    RAISE INFO 'info %', total;
    RAISE NOTICE 'notice %', total;
    RAISE WARNING 'warning %', total;
    RETURN concat_ws(' ', title, counting.total, negated, fetched, i, counted, ns.nspname);
END
"#;

/// A set-returning function.
const PLPGSQL_ROWS: &str = r"
BEGIN
    RETURN NEXT 0;
    RETURN QUERY SELECT g FROM generate_series(1, n) AS g;
    RETURN QUERY EXECUTE 'SELECT $1 * 10' USING n;
    RETURN;
END
";

/// A procedure that controls its transactions.
const PLPGSQL_TRANSACTIONS: &str = r"
#option dump
#variable_conflict use_column
DECLARE
    total int;
BEGIN
    INSERT INTO pg_log (entry) VALUES ('first');
    COMMIT AND CHAIN;
    INSERT INTO pg_log (entry) VALUES ('rolled back');
    ROLLBACK;
    MERGE INTO pg_log AS l USING (VALUES ('first')) AS v (entry) ON l.entry = v.entry
        WHEN MATCHED THEN UPDATE SET entry = 'merged';
    SELECT count(*) INTO total FROM pg_log;
    INSERT INTO pg_log (entry) VALUES (total::text);
END
";

/// A `DO` block that catches an error, reads its fields, and reports them in an error of its
/// own.
const PLPGSQL_ERRORS: &str = r"
DECLARE
    v_state text;
    v_message text;
    v_detail text;
    v_hint text;
    v_context text;
    v_column text;
    v_constraint text;
    v_datatype text;
    v_table text;
    v_schema text;
    here text;
BEGIN
    BEGIN
        RAISE EXCEPTION USING MESSAGE = 'inner', DETAIL = 'd', HINT = 'h', ERRCODE = 'P0001',
            COLUMN = 'c', CONSTRAINT = 'k', DATATYPE = 'int', TABLE = 't', SCHEMA = 's';
    EXCEPTION
        WHEN division_by_zero THEN
            RAISE;
        WHEN SQLSTATE 'P0001' THEN
            GET STACKED DIAGNOSTICS v_state = RETURNED_SQLSTATE, v_message = MESSAGE_TEXT,
                v_detail = PG_EXCEPTION_DETAIL, v_hint = PG_EXCEPTION_HINT,
                v_context = PG_EXCEPTION_CONTEXT, v_column = COLUMN_NAME,
                v_constraint = CONSTRAINT_NAME, v_datatype = PG_DATATYPE_NAME,
                v_table = TABLE_NAME, v_schema = SCHEMA_NAME;
    END;
    GET CURRENT DIAGNOSTICS here = PG_CONTEXT;
    RAISE EXCEPTION USING ERRCODE = 'P0002', MESSAGE = concat_ws(' ', v_state, v_message,
        v_detail, v_hint, v_column, v_constraint, v_datatype, v_table, v_schema,
        v_context <> '', here <> '');
END
";

/// Reads the routine's own OID, from PostgreSQL 16 on.
const PLPGSQL_ROUTINE_OID: &str = r"
DECLARE
    routine oid;
BEGIN
    GET DIAGNOSTICS routine = PG_ROUTINE_OID;
    RETURN routine::regproc::text;
END
";

#[tokio::test]
async fn runs_plpgsql_that_uses_its_key_words() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    let version = test_support::version().unwrap();

    client
        .batch_execute(&format!(
            "CREATE TABLE pg_log (entry text);
             CREATE FUNCTION pl_loops(n int) RETURNS text LANGUAGE plpgsql AS $body${PLPGSQL_LOOPS}$body$;
             CREATE FUNCTION pl_rows(n int) RETURNS SETOF int LANGUAGE plpgsql AS $body${PLPGSQL_ROWS}$body$;
             CREATE PROCEDURE pl_transactions() LANGUAGE plpgsql AS $body${PLPGSQL_TRANSACTIONS}$body$;"
        ))
        .await
        .unwrap();

    let row = client.query_one("SELECT pl_loops(5)", &[]).await.unwrap();
    assert_eq!(row.get::<_, String>(0), "loops 77 -77 3 4 1 pg_catalog");

    let row = client
        .query_one("SELECT array_agg(x) FROM pl_rows(2) AS x", &[])
        .await
        .unwrap();
    assert_eq!(row.get::<_, Vec<i32>>(0), [0, 1, 2, 20]);

    client.execute("CALL pl_transactions()", &[]).await.unwrap();
    let row = client
        .query_one(
            "SELECT string_agg(entry, ',' ORDER BY entry) FROM pg_log",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, String>(0), "1,merged");

    let err = client
        .batch_execute(&format!("DO $body${PLPGSQL_ERRORS}$body$"))
        .await
        .unwrap_err();
    let error = err.as_db_error().unwrap();
    assert_eq!(error.code().code(), "P0002");
    assert_eq!(error.message(), "P0001 inner d h c k int t s t t");

    let mut bodies = vec![
        PLPGSQL_LOOPS,
        PLPGSQL_ROWS,
        PLPGSQL_TRANSACTIONS,
        PLPGSQL_ERRORS,
    ];
    // `PG_ROUTINE_OID` came in PostgreSQL 16.
    if version >= 16 {
        client
            .batch_execute(&format!(
                "CREATE FUNCTION pl_routine() RETURNS text LANGUAGE plpgsql AS $body${PLPGSQL_ROUTINE_OID}$body$"
            ))
            .await
            .unwrap();
        let row = client.query_one("SELECT pl_routine()", &[]).await.unwrap();
        assert_eq!(row.get::<_, String>(0), "pl_routine");
        bodies.push(PLPGSQL_ROUTINE_OID);
    }

    // Every word of the code is a key word, or one of its names.
    let mut used = BTreeSet::new();
    let mut unknown = BTreeSet::new();
    for body in &bodies {
        for token in lexer::tokenize(body) {
            if token.kind() != TokenKind::Word {
                continue;
            }
            let word = body[token.range()].to_ascii_lowercase();
            if !lexer::is_keyword(&word)
                && !lexer::is_plpgsql_keyword(&word)
                && !PLPGSQL_NAMES.contains(&word.as_str())
            {
                unknown.insert(word.clone());
            }
            used.insert(word);
        }
    }
    assert!(
        unknown.is_empty(),
        "words that are neither key words nor names of the code: {unknown:?}"
    );
    // And the code uses every word that is a key word of PL/pgSQL only, so that each is known
    // to this server.
    let unused: Vec<&str> = lexer::plpgsql_keywords()
        .iter()
        .copied()
        .filter(|word| !lexer::is_keyword(word) && !used.contains(*word))
        .filter(|word| version >= 16 || *word != "pg_routine_oid")
        .collect();
    assert!(
        unused.is_empty(),
        "PL/pgSQL key words the test doesn't use: {unused:?}"
    );
}
