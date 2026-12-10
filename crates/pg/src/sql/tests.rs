use super::*;
use crate::lexer::{self, TokenKind};
use proptest::prelude::*;

/// The SQL of each statement of `text`.
fn sql_of(text: &str) -> Vec<String> {
    let script = Script::new(text);
    script
        .statements()
        .iter()
        .map(|statement| script.sql(statement).to_owned())
        .collect()
}

#[test]
fn splits_at_semicolons_and_trims_each_statement() {
    assert_eq!(
        sql_of("SELECT 1;  SELECT 2 ;\n\n  SELECT 3"),
        ["SELECT 1", "SELECT 2", "SELECT 3"]
    );
    assert_eq!(sql_of("SELECT 1;SELECT 2;"), ["SELECT 1", "SELECT 2"]);
}

#[test]
fn empty_statements_and_comments_alone_are_not_statements() {
    assert!(sql_of("").is_empty());
    assert!(sql_of(" ;;\n; ").is_empty());
    assert!(sql_of("-- just a comment\n/* and another; */").is_empty());
    assert_eq!(sql_of(";;SELECT 1;;"), ["SELECT 1"]);
}

#[test]
fn semicolons_in_strings_and_quoted_identifiers_do_not_split() {
    assert_eq!(
        sql_of(r#"SELECT 'a;b', 'it''s;', "c;d", "say ""hi"";"; SELECT 2"#),
        [
            r#"SELECT 'a;b', 'it''s;', "c;d", "say ""hi"";""#,
            "SELECT 2"
        ]
    );
}

#[test]
fn backslashes_escape_only_in_e_strings() {
    // A standard string keeps its backslash: `'\'` is a whole string.
    assert_eq!(sql_of(r"SELECT '\'; SELECT 2"), [r"SELECT '\'", "SELECT 2"]);
    assert_eq!(
        sql_of(r"SELECT E'\';', e'\\'; SELECT 2"),
        [r"SELECT E'\';', e'\\'", "SELECT 2"]
    );
    // `xe'...'` is the word `xe` and a standard string, not an E string.
    assert_eq!(
        sql_of(r"SELECT xe'\'; SELECT 2"),
        [r"SELECT xe'\'", "SELECT 2"]
    );
}

#[test]
fn prefixed_strings_and_unicode_escapes_are_strings() {
    assert_eq!(
        sql_of(r#"SELECT B'1;0', x'AF;', N'n;', U&'d\0061t;', U&"a;b" FROM t; SELECT 2"#),
        [
            r#"SELECT B'1;0', x'AF;', N'n;', U&'d\0061t;', U&"a;b" FROM t"#,
            "SELECT 2"
        ]
    );
}

#[test]
fn dollar_quoted_strings_hide_semicolons_until_the_same_tag() {
    let text = "SELECT $$a;b$$, $fn$ $$; $x$ ; $fn$, $_1$;$_1$; SELECT 2";
    assert_eq!(
        sql_of(text),
        ["SELECT $$a;b$$, $fn$ $$; $x$ ; $fn$, $_1$;$_1$", "SELECT 2"]
    );
    // Tags are case-sensitive.
    assert_eq!(sql_of("SELECT $A$ ; $a$ ; $A$; SELECT 2").len(), 2);
}

#[test]
fn parameters_and_dollars_in_identifiers_are_not_dollar_quotes() {
    assert_eq!(
        sql_of("SELECT $1, a$b$c, $2::int FROM t; SELECT $ 1; SELECT $1$; SELECT 4"),
        [
            "SELECT $1, a$b$c, $2::int FROM t",
            "SELECT $ 1",
            "SELECT $1$",
            "SELECT 4"
        ]
    );
    // A tag can't start with a digit, and `$a` without a closing `$` is no delimiter.
    assert_eq!(sql_of("SELECT $1a$; SELECT $a; x").len(), 3);
}

#[test]
fn comments_hide_semicolons_and_block_comments_nest() {
    let text = "-- first; comment\nSELECT /* a; /* nested; */ still; */ 1; -- trailing;\nSELECT 2";
    let script = Script::new(text);
    assert_eq!(
        sql_of(text),
        ["SELECT /* a; /* nested; */ still; */ 1", "SELECT 2"]
    );
    assert_eq!(
        script.statements()[0].range.start,
        text.find("SELECT").unwrap()
    );
    // A comment marker in an operator still starts a comment.
    assert_eq!(sql_of("SELECT 1--;\n; SELECT 2"), ["SELECT 1", "SELECT 2"]);
}

#[test]
fn parentheses_hold_statements_together() {
    let rule = "CREATE RULE r AS ON INSERT TO t DO INSTEAD \
                (INSERT INTO a VALUES (1); INSERT INTO b VALUES (2))";
    assert_eq!(sql_of(&format!("{rule}; SELECT 1")), [rule, "SELECT 1"]);
    // A stray closing parenthesis doesn't keep the rest of the script together.
    assert_eq!(sql_of("SELECT 1); SELECT 2"), ["SELECT 1)", "SELECT 2"]);
}

#[test]
fn standard_sql_function_bodies_are_one_statement() {
    let function = "CREATE FUNCTION f(x int) RETURNS int LANGUAGE sql\n\
                    BEGIN ATOMIC\n  SELECT CASE WHEN x > 0 THEN 1 ELSE 0 END;\n  SELECT x;\nEND";
    let procedure = "create or replace procedure p() begin atomic insert into t values (1); end";
    assert_eq!(
        sql_of(&format!("{function};\n{procedure};\nSELECT 3")),
        [function, procedure, "SELECT 3"]
    );
}

#[test]
fn transaction_blocks_are_separate_statements() {
    assert_eq!(
        sql_of("BEGIN; SELECT 1; END; START TRANSACTION; COMMIT"),
        ["BEGIN", "SELECT 1", "END", "START TRANSACTION", "COMMIT"]
    );
    // Only function definitions count BEGIN and END.
    assert_eq!(
        sql_of("SELECT CASE WHEN true THEN 1 END; SELECT 2"),
        ["SELECT CASE WHEN true THEN 1 END", "SELECT 2"]
    );
    assert_eq!(sql_of("CREATE TABLE begin_log (id int); SELECT 2").len(), 2);
}

#[test]
fn copy_from_stdin_takes_the_lines_up_to_the_end_marker() {
    let text = "COPY t (a, b) FROM STDIN WITH (FORMAT csv);\n1,\"x;y\"\n2,'z'\n\\.\nSELECT 1;";
    let script = Script::new(text);
    let statements = script.statements();
    assert_eq!(statements.len(), 2);
    assert_eq!(
        script.sql(&statements[0]),
        "COPY t (a, b) FROM STDIN WITH (FORMAT csv)"
    );
    assert!(matches!(
        statements[0].kind,
        StatementKind::CopyFromStdin { .. }
    ));
    assert_eq!(script.copy_data(&statements[0]), Some("1,\"x;y\"\n2,'z'\n"));
    assert_eq!(script.sql(&statements[1]), "SELECT 1");
    assert_eq!(statements[1].kind, StatementKind::Sql);
    assert_eq!(script.copy_data(&statements[1]), None);
}

#[test]
fn copy_data_handles_crlf_a_missing_end_marker_and_no_data() {
    let script = Script::new("copy t from stdin;\r\na\tb\r\n\\.\r\nSELECT 1");
    assert_eq!(script.copy_data(&script.statements()[0]), Some("a\tb\r\n"));
    assert_eq!(script.sql(&script.statements()[1]), "SELECT 1");

    let script = Script::new("COPY t FROM stdin;\n1\n2");
    assert_eq!(script.statements().len(), 1);
    assert_eq!(script.copy_data(&script.statements()[0]), Some("1\n2"));

    let script = Script::new("COPY t FROM STDIN;");
    assert_eq!(script.copy_data(&script.statements()[0]), Some(""));
    let script = Script::new("COPY t FROM STDIN");
    assert_eq!(script.copy_data(&script.statements()[0]), Some(""));

    // A `\.` that isn't alone on its line is data.
    let script = Script::new("COPY t FROM STDIN;\n\\.x\n \\.\n\\.\n");
    assert_eq!(
        script.copy_data(&script.statements()[0]),
        Some("\\.x\n \\.\n")
    );
}

#[test]
fn only_copy_to_stdout_and_from_stdin_are_special() {
    let kinds = |text: &str| -> Vec<StatementKind> {
        Script::new(text)
            .statements()
            .iter()
            .map(|s| s.kind.clone())
            .collect()
    };
    assert_eq!(
        kinds("COPY (SELECT a FROM stdin) TO STDOUT; COPY t TO stdout WITH (FORMAT csv)"),
        [StatementKind::CopyToStdout, StatementKind::CopyToStdout]
    );
    assert_eq!(
        kinds("COPY t FROM '/data/file.csv'; COPY t TO PROGRAM 'x'; SELECT * FROM stdin"),
        [StatementKind::Sql, StatementKind::Sql, StatementKind::Sql]
    );
    assert_eq!(
        kinds(r#"COPY t FROM "stdin""#),
        [StatementKind::Sql],
        "a quoted name is not the keyword"
    );
}

#[test]
fn unterminated_quotes_and_comments_run_to_the_end() {
    for text in [
        "SELECT 'open; SELECT 2",
        "SELECT \"open; SELECT 2",
        "SELECT $$open; SELECT 2",
        "SELECT E'open\\'; SELECT 2",
        "SELECT 1 /* open; SELECT 2",
        "SELECT (1; SELECT 2",
    ] {
        let statements = sql_of(text);
        assert_eq!(statements.len(), 1, "{text}");
        assert!(text.starts_with(statements[0].as_str()), "{text}");
    }
}

#[test]
fn a_line_comment_ends_at_a_carriage_return_as_in_postgresql() {
    // PostgreSQL ends `-- ...` at `\r` as well as `\n`, and so does the editor's lexer.
    assert_eq!(
        sql_of("SELECT 1 -- one\r; SELECT 2"),
        ["SELECT 1", "SELECT 2"]
    );
}

#[test]
fn split_clamps_its_range_to_the_text_and_its_characters() {
    // `ä` is the bytes 7..9.
    let text = "SELECT ä; SELECT 2";
    let ranges = |range: Range<usize>| -> Vec<Range<usize>> {
        split(text, range).into_iter().map(|s| s.range).collect()
    };
    assert_eq!(ranges(0..999), [0..9, 11..19]);
    assert_eq!(ranges(8..999), [7..9, 11..19]);
    assert_eq!(ranges(0..8), [Range { start: 0, end: 6 }]);
    assert!(ranges(30..40).is_empty());
    let (start, end) = (15, 3);
    assert!(ranges(start..end).is_empty(), "a reversed range is empty");
}

#[test]
fn non_ascii_text_keeps_character_boundaries() {
    let text = "SELECT 'ä;€' AS größe; SELECT ñ";
    assert_eq!(sql_of(text), ["SELECT 'ä;€' AS größe", "SELECT ñ"]);
}

#[test]
fn a_selection_is_split_alone_with_offsets_into_the_whole_text() {
    let text = "SELECT 1;\nSELECT 2;\nSELECT 3;";
    let second = text.find("SELECT 2").unwrap();
    let script = Script::selection(text, second..text.len() - 1);
    assert_eq!(script.text(), text);
    let sql: Vec<_> = script.statements().iter().map(|s| script.sql(s)).collect();
    assert_eq!(sql, ["SELECT 2", "SELECT 3"]);
    assert_eq!(script.statements()[0].range.start, second);
    assert_eq!(script.position(second).line, 1);

    // Out-of-range and mid-character selections are clamped.
    let script = Script::selection("SELECT 'é'", 9..100);
    assert_eq!(script.statements().len(), 1);
    assert_eq!(
        script.sql(&script.statements()[0]),
        "é'",
        "starts at the character's start"
    );
    let (start, end) = (5, 2);
    let script = Script::selection("SELECT 1", start..end);
    assert!(script.statements().is_empty());
}

#[test]
fn server_positions_map_to_script_lines_and_columns() {
    let text = "SELECT 1;\n\n-- the next one fails\nSELECT 'äöü',\n       nope\nFROM t;";
    let script = Script::new(text);
    let failing = &script.statements()[1];
    let sql = script.sql(failing);
    // PostgreSQL counts characters from 1.
    let position = u32::try_from(sql.chars().position(|c| c == 'n').unwrap() + 1).unwrap();
    let mapped = script.server_position(failing, position);
    assert_eq!(mapped.offset, text.find("nope").unwrap());
    assert_eq!((mapped.line, mapped.column), (4, 7));

    let first = script.server_position(failing, 1);
    assert_eq!((first.line, first.column), (3, 0));
    let past_end = script.server_position(failing, 10_000);
    assert_eq!(past_end.offset, failing.range.end);
    let zero = script.server_position(failing, 0);
    assert_eq!(zero.offset, failing.range.start);
}

#[test]
fn scripts_are_cheap_to_clone_and_compare_by_content() {
    let script = Script::new("SELECT 1");
    let clone = script.clone();
    assert_eq!(script, clone);
    assert_ne!(script, Script::new("SELECT 2"));
}

/// The SQL of the statement the cursor marked `|` in `text` is on.
fn at_cursor(marked: &str) -> Option<String> {
    let offset = marked.find('|').unwrap();
    let text = marked.replacen('|', "", 1);
    let script = Script::statement_at(text.as_str(), offset)?;
    assert_eq!(script.statements().len(), 1);
    assert_eq!(script.text(), text, "the script keeps the whole text");
    Some(script.sql(&script.statements()[0]).to_owned())
}

#[test]
fn the_cursor_inside_a_statement_or_on_its_semicolon_runs_it() {
    let text = "SELECT 1;\nSELECT |2;\nSELECT 3;";
    assert_eq!(at_cursor(text).as_deref(), Some("SELECT 2"));
    assert_eq!(
        at_cursor("|SELECT 1; SELECT 2").as_deref(),
        Some("SELECT 1")
    );
    assert_eq!(
        at_cursor("SELECT 1|; SELECT 2").as_deref(),
        Some("SELECT 1")
    );
    assert_eq!(
        at_cursor("SELECT 1;| SELECT 2").as_deref(),
        Some("SELECT 1")
    );
    assert_eq!(
        at_cursor("SELECT 1 ;|\nSELECT 2").as_deref(),
        Some("SELECT 1")
    );
    assert_eq!(
        at_cursor("SELECT 1; |SELECT 2").as_deref(),
        Some("SELECT 2")
    );
    assert_eq!(
        at_cursor("SELECT 1; SELECT 2|").as_deref(),
        Some("SELECT 2")
    );
    let multi_line = "SELECT a,\n       b\n  FROM |t\n WHERE x;\nSELECT 2;";
    assert_eq!(
        at_cursor(multi_line).as_deref(),
        Some("SELECT a,\n       b\n  FROM t\n WHERE x")
    );
}

#[test]
fn the_cursor_between_statements_runs_the_one_on_its_line_or_the_adjacent_line() {
    // Same line: the statement before, then the one after.
    assert_eq!(
        at_cursor("SELECT 1;   |\nSELECT 2;").as_deref(),
        Some("SELECT 1")
    );
    assert_eq!(
        at_cursor("SELECT 1;\n  |  SELECT 2;").as_deref(),
        Some("SELECT 2")
    );
    assert_eq!(
        at_cursor("SELECT 1; -- done |\nSELECT 2;").as_deref(),
        Some("SELECT 1")
    );
    // The line right after a statement, as after typing it and pressing Enter.
    assert_eq!(at_cursor("SELECT 1\n|").as_deref(), Some("SELECT 1"));
    assert_eq!(
        at_cursor("SELECT 1;\n|\n\nSELECT 2").as_deref(),
        Some("SELECT 1")
    );
    // The line right before a statement, such as its comment.
    assert_eq!(
        at_cursor("SELECT 1;\n\n\n-- second|\nSELECT 2;").as_deref(),
        Some("SELECT 2")
    );
    // Sandwiched between two adjacent lines: the statement before wins.
    assert_eq!(
        at_cursor("SELECT 1;\n|\nSELECT 2;").as_deref(),
        Some("SELECT 1")
    );
}

#[test]
fn far_from_any_statement_the_cursor_runs_nothing() {
    assert_eq!(at_cursor("SELECT 1;\n\n|\n\nSELECT 2;"), None);
    assert_eq!(at_cursor("|"), None);
    assert_eq!(at_cursor("-- only a comment|"), None);
    assert_eq!(at_cursor("|\n\n\nSELECT 1"), None);
    assert_eq!(at_cursor("SELECT 1;\n\n\n|"), None);
}

#[test]
fn copy_data_belongs_to_its_copy_statement() {
    let text = "COPY t FROM STDIN;\n1\ta\n2\t|b\n\\.\nSELECT 1;";
    assert_eq!(at_cursor(text).as_deref(), Some("COPY t FROM STDIN"));
    let script = Script::statement_at(text.replacen('|', "", 1), text.find('|').unwrap()).unwrap();
    assert_eq!(
        script.copy_data(&script.statements()[0]),
        Some("1\ta\n2\tb\n"),
        "the data goes with it"
    );
    let end_marker = "COPY t FROM STDIN;\n1\n\\.|\nSELECT 1;";
    assert_eq!(at_cursor(end_marker).as_deref(), Some("COPY t FROM STDIN"));
}

#[test]
fn cursor_offsets_are_clamped_to_the_text_and_its_characters() {
    let text = "SELECT 'é'";
    let script = Script::statement_at(text, 9).unwrap();
    assert_eq!(script.sql(&script.statements()[0]), text);
    assert!(Script::statement_at(text, 1000).is_some(), "past the end");
}

#[test]
fn errors_in_a_statement_at_the_cursor_map_to_the_whole_text() {
    let text = "SELECT 1;\n\nSELECT nope\n  FROM t;\nSELECT 3;";
    let cursor = text.find("FROM").unwrap();
    let script = Script::statement_at(text, cursor).unwrap();
    let statement = &script.statements()[0];
    let mapped = script.server_position(statement, 8);
    assert_eq!(mapped.offset, text.find("nope").unwrap());
    assert_eq!((mapped.line, mapped.column), (2, 7));
}

// Property tests: statements built from tricky fragments, joined into a script, must come back
// exactly.

/// Words the splitter treats specially; generated words avoid them.
const SPECIAL_WORDS: [&str; 12] = [
    "begin",
    "case",
    "end",
    "copy",
    "create",
    "function",
    "procedure",
    "or",
    "replace",
    "from",
    "to",
    "stdin",
];

fn word() -> impl Strategy<Value = String> {
    "[a-zA-Z_][a-zA-Z0-9_$]{0,6}".prop_filter("special word", |w| {
        !SPECIAL_WORDS.contains(&w.to_ascii_lowercase().as_str())
    })
}

/// A fragment that is one or more whole tokens.
fn token() -> impl Strategy<Value = String> {
    let tricky = "[a-z;'\"$\\-/*() \n]{0,10}";
    prop_oneof![
        word(),
        "[0-9]{1,4}",
        Just("::".to_owned()),
        Just("+".to_owned()),
        "\\$[1-9]",
        tricky.prop_map(|s| format!("'{}'", s.replace('\'', "''"))),
        tricky.prop_map(|s| format!("E'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))),
        tricky.prop_map(|s| format!("\"{}\"", s.replace('"', "\"\""))),
        (
            prop_oneof![Just(""), Just("a"), Just("tag_1"), Just("Q")],
            "[a-z;'\"$\\- \n]{0,12}"
        )
            .prop_filter_map("body closes the quote early", |(tag, body)| {
                let delimiter = format!("${tag}$");
                let closed = format!("{body}{delimiter}");
                (closed.find(&delimiter) == Some(body.len()))
                    .then(|| format!("{delimiter}{closed}"))
            }),
        "[a-z;' ]{0,8}".prop_map(|s| format!("({s} ; {s})").replace('\'', "")),
    ]
}

/// A comment, which may only sit between tokens.
fn comment() -> impl Strategy<Value = String> {
    prop_oneof![
        "[a-z;'\"$ ]{0,10}".prop_map(|s| format!("-- {s}\n")),
        "[a-z;'\"$ \n]{0,10}".prop_map(|s| format!("/* {s} /* {s}; */ */")),
    ]
}

/// A statement: tokens, with comments only between them.
fn statement() -> impl Strategy<Value = String> {
    (
        token(),
        prop::collection::vec(prop_oneof![3 => token(), 1 => comment()], 0..6),
        token(),
    )
        .prop_map(|(first, middle, last)| {
            let mut parts = vec![first];
            parts.extend(middle);
            parts.push(last);
            parts.join(" ")
        })
}

/// What may separate two statements after the `;`.
fn separator() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(";".to_owned()),
        Just(";\n".to_owned()),
        Just(" ;; \t".to_owned()),
        comment().prop_map(|c| format!(";\n{c}\n")),
    ]
}

/// A fragment of a script that is likely to confuse a splitter: openings and closings of
/// strings, quoted identifiers, dollar quotes and comments, function bodies, `COPY` data and
/// its end marker, and characters that might end any of them.
fn tricky_fragment() -> impl Strategy<Value = String> {
    prop_oneof![
        4 => "[a-z;'\"$()\\\\/*:.E&U \n\r-]{1,6}",
        1 => prop::sample::select(vec![
            ";",
            "$$",
            "$a$",
            "$1",
            "E'",
            "U&'",
            "U&\"",
            "/*",
            "*/",
            "--",
            "\\.\n",
            "\n\\.\r\n",
            "COPY t FROM STDIN;\n",
            "COPY t TO STDOUT",
            "CREATE FUNCTION f() BEGIN ATOMIC ",
            "CASE ",
            " END",
            "ä€",
        ])
        .prop_map(str::to_owned),
    ]
}

/// The tokens of `text` that aren't white space or comments, as `lexer::tokenize` reads them
/// when it starts at byte `from`, with offsets into all of `text`.
fn significant_tokens(text: &str, from: usize) -> Vec<(TokenKind, Range<usize>)> {
    lexer::tokenize(&text[from..])
        .filter(|token| !token.kind().is_trivia())
        .map(|token| (token.kind(), token.start() + from..token.end() + from))
        .collect()
}

/// Where lexing starts again after the data of a `COPY ... FROM STDIN` statement: after the
/// `\.` line that ends the data, or at the end of the text.
fn after_copy_data(text: &str, data: &Range<usize>) -> usize {
    text[data.end..]
        .find('\n')
        .map_or(text.len(), |at| data.end + at + 1)
}

/// Checks that the statements of `text` start and end on tokens of `lexer::tokenize`, and that
/// what separates them, outside `COPY` data, is `;` tokens of that lexer.
fn check_boundaries_are_lexer_semicolons(text: &str) -> Result<(), TestCaseError> {
    let script = Script::new(text);
    let statements = script.statements();
    let mut tokens = significant_tokens(text, 0);
    let is_semicolon = |token: &(TokenKind, Range<usize>)| token.0 == TokenKind::Semicolon;
    for (index, statement) in statements.iter().enumerate() {
        let first = tokens
            .iter()
            .position(|(_, range)| range.start == statement.range.start);
        let last = tokens
            .iter()
            .position(|(_, range)| range.end == statement.range.end);
        let (Some(first), Some(last)) = (first, last) else {
            return Err(TestCaseError::fail(format!(
                "statement {index} at {:?} is not on lexer tokens",
                statement.range
            )));
        };
        prop_assert!(first <= last);
        prop_assert!(
            tokens[..first].iter().all(is_semicolon),
            "only `;` tokens come before statement {} at {:?}",
            index,
            statement.range
        );
        let after = tokens.get(last + 1);
        prop_assert!(
            after.is_none_or(is_semicolon),
            "statement {} at {:?} ends at a `;` token, not {:?}",
            index,
            statement.range,
            after
        );
        prop_assert!(
            after.is_some() || index + 1 == statements.len(),
            "only the last statement ends without a `;`"
        );
        match &statement.kind {
            StatementKind::CopyFromStdin { data } => {
                tokens = significant_tokens(text, after_copy_data(text, data));
            }
            StatementKind::Sql | StatementKind::CopyToStdout => {
                tokens.drain(..=last);
            }
        }
    }
    prop_assert!(
        tokens.iter().all(is_semicolon),
        "only `;` tokens follow the last statement"
    );
    Ok(())
}

proptest! {
    #[test]
    fn generated_scripts_split_into_their_statements(
        statements in prop::collection::vec(statement(), 1..6),
        separators in prop::collection::vec(separator(), 6),
        leading in prop_oneof![Just(String::new()), comment()],
    ) {
        let mut text = leading;
        for (statement, separator) in statements.iter().zip(&separators) {
            text.push_str(statement);
            text.push_str(separator);
        }
        prop_assert_eq!(sql_of(&text), statements);
    }

    #[test]
    fn any_text_splits_into_ordered_trimmed_statements(text in "(?s).{0,80}") {
        let script = Script::new(text.as_str());
        let mut previous_end = 0;
        for statement in script.statements() {
            let range = &statement.range;
            prop_assert!(range.start >= previous_end && range.start < range.end);
            prop_assert!(range.end <= text.len());
            prop_assert!(text.is_char_boundary(range.start) && text.is_char_boundary(range.end));
            let sql = script.sql(statement);
            // An unterminated string may end in white space; nothing starts with it. Only
            // ASCII white space separates tokens: PostgreSQL reads other characters as
            // identifiers.
            prop_assert_eq!(sql.trim_start_matches(|c: char| c.is_ascii_whitespace()), sql);
            prop_assert!(!sql.starts_with(';'));
            if let StatementKind::CopyFromStdin { data } = &statement.kind {
                prop_assert!(data.start >= range.end && data.end <= text.len());
                prop_assert!(text.is_char_boundary(data.start) && text.is_char_boundary(data.end));
                previous_end = data.end;
            } else {
                previous_end = range.end;
            }
        }
    }

    /// The splitter and the editor's lexer agree on every `;`: each statement boundary, outside
    /// `COPY` data, is at a `;` token of `sextant_pg::lexer`.
    #[test]
    fn statement_boundaries_are_semicolon_tokens_of_the_lexer(
        fragments in prop::collection::vec(tricky_fragment(), 0..24),
    ) {
        check_boundaries_are_lexer_semicolons(&fragments.concat())?;
    }

    #[test]
    fn statement_boundaries_in_any_text_are_semicolon_tokens_of_the_lexer(
        text in "(?s).{0,80}",
    ) {
        check_boundaries_are_lexer_semicolons(&text)?;
    }

    #[test]
    fn a_statement_split_again_is_itself(text in "[a-z;'\"$()\\-/* \n]{0,60}") {
        let script = Script::new(text.as_str());
        for statement in script.statements() {
            let sql = script.sql(statement);
            prop_assert_eq!(sql_of(sql), vec![sql.to_owned()]);
        }
    }

    #[test]
    fn the_statement_at_the_cursor_is_one_of_the_scripts(
        text in "[a-z;' \n-]{0,60}",
        offset in 0usize..65,
    ) {
        let all = Script::new(text.as_str());
        let statements = all.statements();
        match statement_at(&text, statements, offset) {
            Some(index) => {
                let chosen = &statements[index];
                let one = Script::statement_at(text.as_str(), offset).unwrap();
                prop_assert_eq!(one.statements(), std::slice::from_ref(chosen));
                // The chosen statement is within a line of the cursor.
                let offset = offset.min(text.len());
                let (from, to) = if offset < chosen.range.start {
                    (offset, chosen.range.start)
                } else {
                    (chosen.range.end.min(offset), offset)
                };
                prop_assert!(text[from..to].matches('\n').count() <= 1);
            }
            None => prop_assert!(Script::statement_at(text.as_str(), offset).is_none()),
        }
        // A cursor inside a statement always runs that statement.
        for (index, statement) in statements.iter().enumerate() {
            for inside in statement.range.clone() {
                if text.is_char_boundary(inside) {
                    prop_assert_eq!(statement_at(&text, statements, inside), Some(index));
                }
            }
        }
    }

    #[test]
    fn a_selection_only_has_statements_inside_it(
        text in "[a-z;' \n]{0,40}",
        start in 0usize..45,
        len in 0usize..45,
    ) {
        let script = Script::selection(text.as_str(), start..start + len);
        for statement in script.statements() {
            prop_assert!(statement.range.start >= start.min(text.len()));
            prop_assert!(statement.range.end <= (start + len).min(text.len()));
        }
    }
}

#[test]
fn a_script_returns_batches_of_the_size_it_asks_for() {
    let script = Script::new("SELECT 1");
    assert_eq!(script.batch_rows(), DEFAULT_BATCH_ROWS);
    assert_eq!(script.clone().with_batch_rows(250).batch_rows(), 250);
    assert_eq!(
        script.with_batch_rows(0).batch_rows(),
        1,
        "never empty batches"
    );
}
