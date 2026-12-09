//! The lexer agrees with PostgreSQL: on its key words, and on where strings, quoted
//! identifiers, comments and numbers start and end. Run against every supported major version.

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
        (
            "$$ '$$ || 'x'",
            " 'x",
            &[DollarString, Operator, String],
        ),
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
