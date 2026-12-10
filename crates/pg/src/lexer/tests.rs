use std::fmt::Write as _;

use proptest::prelude::*;

use super::*;

/// The tokens of `text` as `(kind, text)` pairs, without white space.
fn lex(text: &str) -> Vec<(TokenKind, &str)> {
    tokenize(text)
        .filter(|token| token.kind() != TokenKind::Whitespace)
        .map(|token| (token.kind(), &text[token.range()]))
        .collect()
}

/// One line per token: its kind, its text, and a mark when it is unterminated.
fn render(text: &str) -> String {
    let mut out = String::new();
    for token in tokenize(text) {
        if token.kind() == TokenKind::Whitespace {
            continue;
        }
        let mark = if token.is_terminated() {
            ""
        } else {
            "  (unterminated)"
        };
        writeln!(out, "{:?} {:?}{mark}", token.kind(), &text[token.range()]).unwrap();
    }
    out
}

#[test]
fn lexes_a_script() {
    let script = r#"-- Monthly totals
CREATE OR REPLACE FUNCTION shop.total(p_month date) RETURNS numeric AS $fn$
  SELECT sum(o.amount)::numeric(12, 2) FROM "Orders" o WHERE o.month = $1;
$fn$ LANGUAGE sql;
/* a /* nested */ comment */
SELECT E'it\'s', 'it''s', U&'d\0061t', x'1F', b'101', N'nat', U&"col" FROM t
WHERE a >= .5 AND b <> 1_000 AND c = 0x1F AND d = 1.5e-3 AND e ->> 'k' = ANY(ARRAY[1]);
SELECT 1..2, :x, :=, $ \"#;
    insta::assert_snapshot!(render(script));
}

#[test]
fn tokens_cover_the_text() {
    let text = "SELECT  1;\n\t-- end";
    let tokens: Vec<Token> = tokenize(text).collect();
    assert_eq!(tokens.first().map(Token::start), Some(0));
    assert_eq!(tokens.last().map(Token::end), Some(text.len()));
    for pair in tokens.windows(2) {
        assert_eq!(pair[0].end(), pair[1].start());
    }
    assert_eq!(tokenize("").count(), 0);
}

#[test]
fn strings_follow_standard_conforming_strings() {
    // A backslash escapes nothing in a plain string, so the string ends at the second quote.
    assert_eq!(
        lex(r"'a\' || 'b'"),
        [
            (TokenKind::String, r"'a\'"),
            (TokenKind::Operator, "||"),
            (TokenKind::String, "'b'"),
        ]
    );
    // In an escape string it does.
    assert_eq!(lex(r"e'a\'b'"), [(TokenKind::String, r"e'a\'b'")]);
    // An escaped multibyte character stays whole.
    assert_eq!(lex("E'\\é'"), [(TokenKind::String, "E'\\é'")]);
    // A prefix only counts right before the quote.
    assert_eq!(
        lex("e 'x'"),
        [(TokenKind::Word, "e"), (TokenKind::String, "'x'")]
    );
    assert_eq!(
        lex("ex'1'"),
        [(TokenKind::Word, "ex"), (TokenKind::String, "'1'")]
    );
    assert_eq!(
        lex("u&x"),
        [
            (TokenKind::Word, "u"),
            (TokenKind::Operator, "&"),
            (TokenKind::Word, "x"),
        ]
    );
}

#[test]
fn unterminated_tokens_run_to_the_end() {
    for (text, kind) in [
        ("'abc", TokenKind::String),
        ("E'abc\\", TokenKind::String),
        ("\"abc", TokenKind::QuotedIdentifier),
        ("/* a /* b */", TokenKind::BlockComment),
        ("$q$ body $Q$", TokenKind::DollarString),
    ] {
        let tokens: Vec<Token> = tokenize(text).collect();
        assert_eq!(tokens.len(), 1, "{text}");
        assert_eq!(tokens[0].kind(), kind, "{text}");
        assert_eq!(tokens[0].range(), 0..text.len(), "{text}");
        assert!(!tokens[0].is_terminated(), "{text}");
    }
}

#[test]
fn dollar_quotes() {
    // The string ends at the first closing delimiter, even one inside what looks like a quote.
    assert_eq!(
        lex("$$ '$$' $$"),
        [
            (TokenKind::DollarString, "$$ '$$"),
            (TokenKind::String, "' $$"),
        ]
    );
    // Delimiters only match with the same tag; tags are case-sensitive.
    assert_eq!(
        lex("$a$ $b$ $A$ $a$;"),
        [
            (TokenKind::DollarString, "$a$ $b$ $A$ $a$"),
            (TokenKind::Semicolon, ";"),
        ]
    );
    // A `$` inside a word is part of it, and a tag can't start with a digit.
    assert_eq!(lex("a$b$"), [(TokenKind::Word, "a$b$")]);
    assert_eq!(
        lex("$1$"),
        [(TokenKind::Parameter, "$1"), (TokenKind::Unknown, "$")]
    );
    assert_eq!(
        lex("$ x"),
        [(TokenKind::Unknown, "$"), (TokenKind::Word, "x")]
    );
}

#[test]
fn dollar_quote_bodies() {
    assert_eq!(dollar_quote_body("$fn$SELECT 1$fn$"), Some(4..12));
    assert_eq!(dollar_quote_body("$$$$"), Some(2..2));
    assert_eq!(dollar_quote_body("$$ open"), Some(2..7));
    assert_eq!(dollar_quote_body("$tag$"), Some(5..5));
    assert_eq!(dollar_quote_body("$tag$ ta$"), Some(5..9));
    assert_eq!(dollar_quote_body("'x'"), None);
    assert_eq!(dollar_quote_body("$1"), None);
    assert_eq!(dollar_quote_body(""), None);
}

/// Each token of `text` with its reach.
fn reaches(text: &str) -> Vec<(&str, usize)> {
    tokenize(text)
        .map(|token| (&text[token.range()], token.reach()))
        .collect()
}

#[test]
fn reach_covers_the_text_that_decided_a_token() {
    // A lone `$` is only known once the tag after it ends without a `$`: at the space.
    assert_eq!(reaches("$abc def$")[0], ("$", 5));
    // `1e` could still become `1e5`: the number looked past the end of the text.
    assert_eq!(reaches("1e"), [("1", 3), ("e", 4)]);
    // A closed string could still continue with a doubled quote; a closed dollar-quoted string
    // can't.
    assert_eq!(reaches("'a' ")[0], ("'a'", 4));
    assert_eq!(reaches("$$x$$ ")[0], ("$$x$$", 5));
    // An unterminated one could still be closed by text added at the end.
    assert_eq!(reaches("$$x"), [("$$x", 4)]);
    // A word looks two bytes on, for a prefix such as `U&'`; white space doesn't add to that.
    assert_eq!(
        reaches("$ab cd"),
        [("$", 4), ("ab", 5), (" ", 5), ("cd", 8)]
    );
}

#[test]
fn comments() {
    assert_eq!(
        lex("a--b\nc"),
        [
            (TokenKind::Word, "a"),
            (TokenKind::LineComment, "--b"),
            (TokenKind::Word, "c"),
        ]
    );
    // An operator stops where a comment starts.
    assert_eq!(
        lex("a*/*c*/+--d"),
        [
            (TokenKind::Word, "a"),
            (TokenKind::Operator, "*"),
            (TokenKind::BlockComment, "/*c*/"),
            (TokenKind::Operator, "+"),
            (TokenKind::LineComment, "--d"),
        ]
    );
    assert_eq!(
        lex("/* 1 /* 2 */ 3 */ x"),
        [
            (TokenKind::BlockComment, "/* 1 /* 2 */ 3 */"),
            (TokenKind::Word, "x"),
        ]
    );
    assert!(TokenKind::LineComment.is_comment());
    assert!(TokenKind::BlockComment.is_trivia());
    assert!(TokenKind::Whitespace.is_trivia());
    assert!(!TokenKind::Whitespace.is_comment());
    assert!(!TokenKind::Word.is_trivia());
}

#[test]
fn numbers() {
    for number in [
        "0", "42", "1_000", "3.14", "5.", ".5", "1e10", "1.5E-3", "2e+4", "0x1F", "0Xff_ff",
        "0o17", "0b1010", "0b_1",
    ] {
        assert_eq!(lex(number), [(TokenKind::Number, number)], "{number}");
    }
    // What follows a number without being part of it.
    assert_eq!(
        lex("1..2"),
        [
            (TokenKind::Number, "1"),
            (TokenKind::Operator, ".."),
            (TokenKind::Number, "2"),
        ]
    );
    assert_eq!(
        lex("1e"),
        [(TokenKind::Number, "1"), (TokenKind::Word, "e")]
    );
    assert_eq!(
        lex("1_"),
        [(TokenKind::Number, "1"), (TokenKind::Word, "_")]
    );
    assert_eq!(
        lex("0x"),
        [(TokenKind::Number, "0"), (TokenKind::Word, "x")]
    );
    assert_eq!(
        lex("0b2"),
        [(TokenKind::Number, "0"), (TokenKind::Word, "b2")]
    );
}

#[test]
fn punctuation_and_operators() {
    assert_eq!(
        lex("a::int[], (b).c; :v := @> => !~*"),
        [
            (TokenKind::Word, "a"),
            (TokenKind::DoubleColon, "::"),
            (TokenKind::Word, "int"),
            (TokenKind::OpenBracket, "["),
            (TokenKind::CloseBracket, "]"),
            (TokenKind::Comma, ","),
            (TokenKind::OpenParen, "("),
            (TokenKind::Word, "b"),
            (TokenKind::CloseParen, ")"),
            (TokenKind::Dot, "."),
            (TokenKind::Word, "c"),
            (TokenKind::Semicolon, ";"),
            (TokenKind::Colon, ":"),
            (TokenKind::Word, "v"),
            (TokenKind::Operator, ":="),
            (TokenKind::Operator, "@>"),
            (TokenKind::Operator, "=>"),
            (TokenKind::Operator, "!~*"),
        ]
    );
    assert_eq!(
        lex("\\ é"),
        [(TokenKind::Unknown, "\\"), (TokenKind::Word, "é")]
    );
}

#[test]
fn operators_end_in_plus_or_minus_only_with_a_non_sql_character() {
    use TokenKind::{Number, Operator, Word};
    // Trailing `+` and `-` are split off an operator made only of SQL operator characters.
    assert_eq!(
        lex("a=-1"),
        [(Word, "a"), (Operator, "="), (Operator, "-"), (Number, "1")]
    );
    assert_eq!(
        lex("x*-2"),
        [(Word, "x"), (Operator, "*"), (Operator, "-"), (Number, "2")]
    );
    assert_eq!(lex("<+"), [(Operator, "<"), (Operator, "+")]);
    assert_eq!(
        lex("=+-"),
        [(Operator, "="), (Operator, "+"), (Operator, "-")]
    );
    assert_eq!(lex("+-"), [(Operator, "+"), (Operator, "-")]);
    assert_eq!(
        lex("<=+-1"),
        [
            (Operator, "<="),
            (Operator, "+"),
            (Operator, "-"),
            (Number, "1")
        ]
    );
    // With a character that is in no SQL operator, they stay.
    for operator in [
        "@-", "~-", "|/-", "!-", "#+", "^-", "&+", "`-", "?-", "%-", "=@-", "@=+-",
    ] {
        assert_eq!(lex(operator), [(Operator, operator)], "{operator}");
    }
    // Only a trailing `+` or `-` is split off; one inside the operator stays.
    assert_eq!(lex("+="), [(Operator, "+=")]);
    assert_eq!(lex("=-="), [(Operator, "=-=")]);
    // The rule applies to what is left once a comment has cut the run short.
    assert_eq!(
        lex("=+--c"),
        [
            (Operator, "="),
            (Operator, "+"),
            (TokenKind::LineComment, "--c")
        ]
    );
    assert_eq!(
        lex("@+/*c*/"),
        [(Operator, "@+"), (TokenKind::BlockComment, "/*c*/")]
    );
    // The whole run decides the split, so the operator's reach covers it, up to the character
    // that ends the run.
    assert_eq!(reaches("=-1 ")[..2], [("=", 3), ("-", 3)]);
    assert_eq!(reaches("=-@ ")[0], ("=-@", 4));
}

#[test]
fn quoted_identifiers() {
    assert_eq!(
        lex(r#""a ""b"" c".x"#),
        [
            (TokenKind::QuotedIdentifier, r#""a ""b"" c""#),
            (TokenKind::Dot, "."),
            (TokenKind::Word, "x"),
        ]
    );
    assert_eq!(
        lex(r#"U&"\0441""#),
        [(TokenKind::QuotedIdentifier, r#"U&"\0441""#)]
    );
}

#[test]
fn recognizes_keywords_in_any_case() {
    for word in ["select", "SELECT", "Select", "abort", "zone", "json_table"] {
        assert!(is_keyword(word), "{word}");
    }
    for word in [
        "", "selec", "selects", "orders", "sélect", "_select", "select1",
    ] {
        assert!(!is_keyword(word), "{word}");
    }
}

/// Checks that `words` is in byte order without duplicates, and lower case.
fn assert_sorted_lowercase_and_unique(words: &[&str]) {
    for pair in words.windows(2) {
        assert!(pair[0] < pair[1], "{} before {}", pair[0], pair[1]);
    }
    for word in words {
        assert!(
            !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'),
            "{word:?}"
        );
    }
}

#[test]
fn the_keyword_list_is_sorted_lowercase_and_unique() {
    let words = keywords();
    assert!(words.len() > 400);
    assert_sorted_lowercase_and_unique(words);
}

#[test]
fn the_plpgsql_keyword_list_is_sorted_lowercase_and_unique() {
    let words = plpgsql_keywords();
    assert!(words.len() > 100);
    assert_sorted_lowercase_and_unique(words);
}

#[test]
fn recognizes_plpgsql_keywords_in_any_case() {
    for word in [
        "raise",
        "RAISE",
        "Notice",
        "perform",
        "elsif",
        "elseif",
        "loop",
        "exception",
        "foreach",
        "begin",
        "alias",
        "while",
        "pg_routine_oid",
    ] {
        assert!(is_plpgsql_keyword(word), "{word}");
    }
    for word in [
        "",
        "select",
        "raises",
        "rais",
        "r\u{430}ise",
        "returns",
        "function",
    ] {
        assert!(!is_plpgsql_keyword(word), "{word}");
    }
    // Some are SQL key words too, others only PL/pgSQL ones.
    assert!(is_keyword("begin") && is_plpgsql_keyword("begin"));
    assert!(!is_keyword("raise") && is_plpgsql_keyword("raise"));
}

/// Text made of the characters that matter to the lexer, plus some that don't.
fn sql_text() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            Just("'"),
            Just("\""),
            Just("$"),
            Just("$$"),
            Just("$a$"),
            Just("--"),
            Just("/*"),
            Just("*/"),
            Just("\n"),
            Just(" "),
            Just("\\"),
            Just("E'"),
            Just("U&"),
            Just("::"),
            Just(":"),
            Just("."),
            Just("1"),
            Just("0x"),
            Just("e"),
            Just("_"),
            Just("é"),
            Just("€"),
            Just("select"),
            Just("<>"),
            Just("="),
            Just("+"),
            Just("-"),
            Just("@"),
            Just("*"),
            Just(";"),
            Just("("),
            any::<char>().prop_map(|c| Box::leak(c.to_string().into_boxed_str()) as &str),
        ],
        0..40,
    )
    .prop_map(|parts| parts.concat())
}

proptest! {
    #[test]
    fn tokens_are_contiguous_non_empty_and_on_char_boundaries(text in sql_text()) {
        let mut at = 0;
        for token in tokenize(&text) {
            prop_assert_eq!(token.start(), at);
            prop_assert!(token.end() > token.start());
            prop_assert!(text.is_char_boundary(token.start()));
            prop_assert!(text.is_char_boundary(token.end()));
            at = token.end();
        }
        prop_assert_eq!(at, text.len());
    }

    #[test]
    fn lexing_from_any_token_start_gives_the_same_tokens(text in sql_text()) {
        let tokens: Vec<Token> = tokenize(&text).collect();
        for (index, token) in tokens.iter().enumerate() {
            let rest: Vec<Range<usize>> = tokenize(&text[token.start()..])
                .map(|t| t.start() + token.start()..t.end() + token.start())
                .collect();
            let expected: Vec<Range<usize>> = tokens[index..].iter().map(Token::range).collect();
            prop_assert_eq!(rest, expected);
        }
    }

    #[test]
    fn text_from_a_token_s_reach_on_changes_neither_it_nor_those_before(
        text in sql_text(),
        other in sql_text(),
    ) {
        let tokens: Vec<Token> = tokenize(&text).collect();
        let mut previous = 0;
        for (index, token) in tokens.iter().enumerate() {
            prop_assert!(token.reach() >= token.end() && token.reach() >= previous);
            previous = token.reach();
            // Replace the text from the first character boundary at or after the reach.
            let Some(cut) = (token.reach()..=text.len()).find(|&at| text.is_char_boundary(at))
            else {
                continue;
            };
            let changed = format!("{}{other}", &text[..cut]);
            let relexed: Vec<Token> = tokenize(&changed).take(index + 1).collect();
            prop_assert_eq!(&relexed[..], &tokens[..=index], "in {:?}", changed);
        }
    }

    #[test]
    fn a_quoted_string_is_one_token(content in any::<String>()) {
        let literal = format!("'{}'", content.replace('\'', "''"));
        prop_assert_eq!(lex(&literal), vec![(TokenKind::String, literal.as_str())]);

        let escaped = format!("E'{}'", content.replace('\\', "\\\\").replace('\'', "\\'"));
        prop_assert_eq!(lex(&escaped), vec![(TokenKind::String, escaped.as_str())]);

        let identifier = format!("\"{}\"", content.replace('"', "\"\""));
        prop_assert_eq!(
            lex(&identifier),
            vec![(TokenKind::QuotedIdentifier, identifier.as_str())]
        );
    }

    #[test]
    fn a_dollar_quoted_string_is_one_token(content in any::<String>(), tag in "[a-z_]{0,4}") {
        let delimiter = format!("${tag}$");
        prop_assume!(!content.contains(&delimiter) && !format!("{content}$").contains(&delimiter));
        let literal = format!("{delimiter}{content}{delimiter}");
        prop_assert_eq!(lex(&literal), vec![(TokenKind::DollarString, literal.as_str())]);
        let body = dollar_quote_body(&literal).unwrap();
        prop_assert_eq!(&literal[body], content.as_str());
    }
}
