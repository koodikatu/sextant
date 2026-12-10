use std::fmt::Write as _;

use gpui_kit::base::input::Point;
use gpui_kit::{HighlightStyle, Hsla};
use proptest::prelude::*;

use super::*;

/// A highlighter that has seen `text`.
fn highlighter(text: &str) -> SqlHighlighter {
    let mut highlighter = SqlHighlighter::new();
    highlighter.apply(None, &Rope::from_str(text));
    highlighter
}

/// The highlighted pieces of `text`, as `(highlight, text)` pairs.
fn pieces(text: &str) -> Vec<(Highlight, &str)> {
    highlighter(text)
        .highlights(&(0..text.len()))
        .into_iter()
        .map(|(range, highlight)| (highlight, &text[range]))
        .collect()
}

/// The highlight of each piece of `text` that is `piece`, in order.
fn highlights_of(text: &str, piece: &str) -> Vec<Option<Highlight>> {
    let highlights = highlighter(text).highlights(&(0..text.len()));
    text.match_indices(piece)
        .map(|(at, _)| {
            highlights
                .iter()
                .find(|(range, _)| range.start == at && range.end == at + piece.len())
                .map(|(_, highlight)| *highlight)
        })
        .collect()
}

/// One line per highlighted piece of `text`.
fn render(text: &str) -> String {
    let mut out = String::new();
    for (highlight, piece) in pieces(text) {
        writeln!(out, "{:<10} {piece:?}", highlight.name()).unwrap();
    }
    out
}

/// The edit that replaces `range` of `old` with `with`.
fn edit(old: &str, range: Range<usize>, with: &str) -> (InputEdit, String) {
    let mut new = old.to_owned();
    new.replace_range(range.clone(), with);
    let point = Point::new(0, 0);
    let edit = InputEdit {
        start_byte: range.start,
        old_end_byte: range.end,
        new_end_byte: range.start + with.len(),
        start_position: point,
        old_end_position: point,
        new_end_position: point,
    };
    (edit, new)
}

#[test]
fn highlights_a_script() {
    let script = r#"-- Totals per customer
CREATE OR REPLACE FUNCTION shop.total(p_customer int) RETURNS numeric
LANGUAGE plpgsql AS $body$
DECLARE result numeric := 0;
BEGIN
  SELECT sum(o.amount)::numeric(12, 2) INTO result FROM "Orders" o WHERE o.customer = $1;
  IF result IS NULL THEN
    RAISE NOTICE 'no orders for %', p_customer;
  ELSIF result > 1000 THEN
    PERFORM shop.reward(p_customer);
  END IF;
  RETURN result; -- 'not a string'
EXCEPTION WHEN division_by_zero THEN
  RAISE WARNING USING MESSAGE = SQLERRM, HINT = 'check the orders';
  RETURN 0;
END
$body$;
CREATE FUNCTION shop.notice() RETURNS text LANGUAGE sql AS $$ SELECT 'raise notice' AS message $$;
DO $$ BEGIN FOR i IN 1..3 LOOP RAISE NOTICE 'hi'; END LOOP; END $$;
COMMENT ON TABLE t IS $$it's /* not */ a comment$$;
SELECT t.name, t."select", E'it\'s', 1_000, .5e-3, x::pg_catalog.text FROM t /* a /* nested */ one */;
"#;
    insta::assert_snapshot!(render(script));
}

#[test]
fn keywords_and_names() {
    let text = "SELECT name, t.name, name.x, \"select\", Select FROM t";
    // `name` is a key word: alone it is highlighted, even where it names a column, but not
    // where a dot shows it is part of a qualified name.
    assert_eq!(
        highlights_of(text, "name"),
        [Some(Highlight::Keyword), None, None]
    );
    assert_eq!(highlights_of(text, "x"), [None]);
    assert_eq!(highlights_of(text, "SELECT"), [Some(Highlight::Keyword)]);
    assert_eq!(highlights_of(text, "Select"), [Some(Highlight::Keyword)]);
    assert_eq!(highlights_of(text, "FROM"), [Some(Highlight::Keyword)]);
    assert_eq!(highlights_of(text, "\"select\""), [None]);
    // Comments between a name and its dot don't change what it is.
    assert_eq!(highlights_of("t /* c */ . name", "name"), [None]);
}

#[test]
fn strings_numbers_comments_and_operators() {
    assert_eq!(
        pieces("SELECT 'a''b', E'\\'', U&'x', 1.5, $1 /* c */ -- d\n<> ::"),
        [
            (Highlight::Keyword, "SELECT"),
            (Highlight::String, "'a''b'"),
            (Highlight::String, "E'\\''"),
            (Highlight::String, "U&'x'"),
            (Highlight::Number, "1.5"),
            (Highlight::Parameter, "$1"),
            (Highlight::Comment, "/* c */"),
            (Highlight::Comment, "-- d"),
            (Highlight::Operator, "<>"),
            (Highlight::Operator, "::"),
        ]
    );
}

#[test]
fn casts_name_types() {
    let text = "SELECT a::int, b::\"MyType\", c::pg_catalog.text, d.int, e :: /* c */ date";
    assert_eq!(highlights_of(text, "int"), [Some(Highlight::Type), None]);
    assert_eq!(highlights_of(text, "\"MyType\""), [Some(Highlight::Type)]);
    assert_eq!(highlights_of(text, "pg_catalog"), [Some(Highlight::Type)]);
    assert_eq!(highlights_of(text, "text"), [Some(Highlight::Type)]);
    assert_eq!(highlights_of(text, "date"), [Some(Highlight::Type)]);
    assert_eq!(highlights_of(". x", "x"), [None]);
    assert_eq!(highlights_of("(1).x", "x"), [None]);
}

#[test]
fn routine_bodies_are_code_and_other_dollar_quotes_are_strings() {
    // The highlight of the last `SELECT`, the one in the body.
    let body = |text: &str| highlights_of(text, "SELECT").last().copied().flatten();
    assert_eq!(
        body("CREATE FUNCTION f() RETURNS int AS $$ SELECT 1 $$ LANGUAGE sql"),
        Some(Highlight::Keyword)
    );
    assert_eq!(
        body("CREATE FUNCTION f() RETURNS int LANGUAGE 'plpgsql' AS $f$ SELECT 1 $f$"),
        Some(Highlight::Keyword)
    );
    assert_eq!(
        body("SELECT 1; DO LANGUAGE plpgsql $$ SELECT 1 $$"),
        Some(Highlight::Keyword)
    );
    assert_eq!(
        body("SELECT 1; DO /* c */ $$ BEGIN SELECT 1; END $$"),
        Some(Highlight::Keyword)
    );
    // Other languages, and dollar quotes that aren't a body, are strings.
    assert_eq!(
        body("CREATE FUNCTION f() AS $$ SELECT 1 $$ LANGUAGE plpython3u"),
        None
    );
    assert_eq!(body("SELECT 1; DO LANGUAGE plperl $$ SELECT 1 $$"), None);
    assert_eq!(body("SELECT 1; SELECT $$ SELECT 1 $$"), None);
    assert_eq!(
        pieces("SELECT $q$ x $q$"),
        [
            (Highlight::Keyword, "SELECT"),
            (Highlight::String, "$q$ x $q$")
        ]
    );
    // A language named in another statement doesn't count.
    assert_eq!(
        body("CREATE FUNCTION f() AS $$ SELECT 1 $$; CREATE FUNCTION g() LANGUAGE c"),
        Some(Highlight::Keyword)
    );
    // The delimiters of a body are strings; an unterminated body runs to the end.
    assert_eq!(
        pieces("DO $b$ SELECT"),
        [
            (Highlight::Keyword, "DO"),
            (Highlight::String, "$b$"),
            (Highlight::Keyword, "SELECT"),
        ]
    );
}

#[test]
fn plpgsql_key_words_are_key_words_only_in_plpgsql_bodies() {
    // The highlight of each PL/pgSQL-only key word of the body, in order.
    let words = |text: &str| -> Vec<Option<Highlight>> {
        ["RAISE", "NOTICE", "PERFORM", "ELSIF", "LOOP", "EXCEPTION"]
            .iter()
            .flat_map(|word| highlights_of(text, word))
            .collect()
    };
    let body = "BEGIN IF x THEN RAISE NOTICE 'x'; ELSIF y THEN PERFORM f(); END IF; \
        LOOP EXIT; END LOOP; EXCEPTION WHEN others THEN NULL; END";
    let keywords = vec![Some(Highlight::Keyword); 7];
    let names = vec![None; 7];
    for plpgsql in [
        format!("CREATE FUNCTION f() RETURNS void LANGUAGE plpgsql AS $$ {body} $$"),
        format!("CREATE PROCEDURE p() AS $f$ {body} $f$ LANGUAGE 'PLPGSQL'"),
        format!("DO $$ {body} $$"),
        format!("DO LANGUAGE plpgsql $$ {body} $$"),
        format!("DO $$ {body} $$ LANGUAGE \"plpgsql\""),
        // A language still being typed doesn't change it yet.
        format!("DO $$ {body} $$ LANGUAGE"),
    ] {
        assert_eq!(words(&plpgsql), keywords, "{plpgsql}");
    }
    for not_plpgsql in [
        // SQL bodies, and routines that name no language, are SQL.
        format!("CREATE FUNCTION f() RETURNS void LANGUAGE sql AS $$ {body} $$"),
        format!("CREATE FUNCTION f() RETURNS void AS $$ {body} $$"),
        format!("DO LANGUAGE sql $$ {body} $$"),
        // Other languages and other dollar quotes are strings.
        format!("DO LANGUAGE plperl $$ {body} $$"),
        format!("SELECT $$ {body} $$"),
        // Outside bodies the words are names.
        body.to_owned(),
    ] {
        assert_eq!(words(&not_plpgsql), names, "{not_plpgsql}");
    }
    // SQL key words stay key words in a PL/pgSQL body. Like them, a PL/pgSQL key word is a name
    // next to a dot, and a key word anywhere else: the highlighter knows no grammar.
    let text = "DO $$ BEGIN SELECT t.notice FROM raise; END $$";
    assert_eq!(highlights_of(text, "SELECT"), [Some(Highlight::Keyword)]);
    assert_eq!(highlights_of(text, "notice"), [None]);
    assert_eq!(highlights_of(text, "raise"), [Some(Highlight::Keyword)]);
    // A body nested in another has its own language.
    let nested = "CREATE FUNCTION f() RETURNS void LANGUAGE sql AS $o$ \
        DO $$ BEGIN PERFORM 1; END $$; SELECT perform $o$";
    assert_eq!(highlights_of(nested, "PERFORM"), [Some(Highlight::Keyword)]);
    assert_eq!(highlights_of(nested, "perform"), [None]);
}

#[test]
fn highlights_only_the_range_asked_for() {
    let text = "SELECT 'abc' FROM t";
    let highlights = highlighter(text).highlights(&(9..16));
    assert_eq!(
        highlights,
        [(9..12, Highlight::String), (13..16, Highlight::Keyword)]
    );
    assert!(highlighter(text).highlights(&(19..19)).is_empty());
    assert!(highlighter("").highlights(&(0..0)).is_empty());
}

/// Resolves every highlight name to a distinct color, as a theme would.
struct Resolver;

impl HighlightStyleResolver for Resolver {
    fn style(&self, name: &str) -> Option<HighlightStyle> {
        let hue = match name {
            "keyword" => 0.1,
            "string" => 0.2,
            "comment" => 0.3,
            _ => return None,
        };
        Some(HighlightStyle {
            color: Some(Hsla {
                h: hue,
                s: 0.5,
                l: 0.5,
                a: 1.0,
            }),
            ..HighlightStyle::default()
        })
    }
}

#[test]
fn styles_cover_the_range_in_order() {
    let text = "SELECT 'a' -- c\n, 1";
    let highlighter = highlighter(text);
    let styles = highlighter.styles(&(2..text.len()), &Resolver);
    let ranges: Vec<Range<usize>> = styles.iter().map(|(range, _)| range.clone()).collect();
    assert_eq!(ranges, [2..6, 6..7, 7..10, 10..11, 11..15, 15..18, 18..19]);
    let colored: Vec<bool> = styles
        .iter()
        .map(|(_, style)| style.color.is_some())
        .collect();
    // The number has no style in this resolver: it stays plain.
    assert_eq!(colored, [true, false, true, false, true, false, false]);
    assert_eq!(highlighter.language().as_ref(), LANGUAGE);
    assert!(highlighter.fold_ranges(&Rope::from_str(text)).is_empty());
    assert_eq!(
        SqlHighlighter::new().styles(&(0..0), &Resolver),
        Vec::<(Range<usize>, HighlightStyle)>::new()
    );
}

#[test]
fn edits_lex_again_only_as_far_as_needed() {
    let text = "SELECT 1e; SELECT 'x'; SELECT 3";
    let mut incremental = highlighter(text);
    // Completing `1e` into `1e+5` turns the `1` before the edit into a longer number.
    let (change, text) = edit(text, 9..9, "+5");
    incremental.apply(Some(&change), &Rope::from_str(&text));
    assert_eq!(incremental.tokens, highlighter(&text).tokens);
    assert_eq!(pieces(&text)[1], (Highlight::Number, "1e+5"));

    // Opening a string changes everything after it.
    let (change, text) = edit(&text, 0..0, "'");
    incremental.apply(Some(&change), &Rope::from_str(&text));
    assert_eq!(incremental.tokens, highlighter(&text).tokens);

    // Deleting everything.
    let (change, text) = edit(&text, 0..text.len(), "");
    incremental.apply(Some(&change), &Rope::from_str(&text));
    assert!(incremental.tokens.is_empty());
}

#[test]
fn an_edit_far_past_a_lone_dollar_can_make_it_open_a_string() {
    // `$abcdef xyz$` starts with a lone `$`: its tag ends at the space. Deleting ` xyz`, well
    // past the `$`, makes `$abcdef$` open a dollar-quoted string.
    let text = "$abcdef xyz$ x";
    let mut incremental = highlighter(text);
    assert!(pieces(text).is_empty());
    let (change, text) = edit(text, 7..11, "");
    incremental.apply(Some(&change), &Rope::from_str(&text));
    assert_eq!(incremental.tokens, highlighter(&text).tokens);
    assert_eq!(pieces(&text), [(Highlight::String, "$abcdef$ x")]);
}

/// SQL-like text: the pieces that change how text is lexed.
fn sql_text() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            Just("'"),
            Just("\""),
            Just("$$"),
            Just("$a$"),
            Just("--"),
            Just("/*"),
            Just("*/"),
            Just("\n"),
            Just(" "),
            Just("E"),
            Just("e"),
            Just("::"),
            Just("."),
            Just("1"),
            Just("+"),
            Just("AS "),
            Just("DO "),
            Just("LANGUAGE "),
            Just("sql"),
            Just("plpgsql"),
            Just("select"),
            Just("raise"),
            Just(";"),
            Just("é"),
        ],
        0..30,
    )
    .prop_map(|parts| parts.concat())
}

/// Text with lone `$`s and the words after them, which may or may not end in a `$` that makes
/// a dollar-quote delimiter, mixed with [`sql_text`].
fn dollar_text() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            Just("$".to_owned()),
            Just("a".to_owned()),
            Just("AS ".to_owned()),
            Just(" ".to_owned()),
            sql_text(),
        ],
        0..8,
    )
    .prop_map(|parts| parts.concat())
}

/// Edits: what replaces which piece of the text, the ends given as indexes into its character
/// boundaries.
type Edits = Vec<(prop::sample::Index, prop::sample::Index, String)>;

/// Checks that applying `edits` to `text` one by one, lexing again incrementally, gives the
/// same tokens as lexing everything after each edit.
fn check_incremental_lexing(text: String, edits: Edits) -> Result<(), TestCaseError> {
    let mut incremental = highlighter(&text);
    let mut current = text;
    for (a, b, with) in edits {
        let boundaries: Vec<usize> = current
            .char_indices()
            .map(|(at, _)| at)
            .chain(std::iter::once(current.len()))
            .collect();
        let a = boundaries[a.index(boundaries.len())];
        let b = boundaries[b.index(boundaries.len())];
        let (change, next) = edit(&current, a.min(b)..a.max(b), &with);
        incremental.apply(Some(&change), &Rope::from_str(&next));
        prop_assert_eq!(
            &incremental.tokens,
            &highlighter(&next).tokens,
            "after editing into {:?}",
            next
        );
        current = next;
    }
    Ok(())
}

proptest! {
    // At least 512 cases, or more when `PROPTEST_CASES` asks for them.
    #![proptest_config(ProptestConfig {
        cases: ProptestConfig::default().cases.max(512),
        ..ProptestConfig::default()
    })]

    #[test]
    fn incremental_lexing_matches_lexing_everything(
        text in sql_text(),
        edits in prop::collection::vec((any::<prop::sample::Index>(), any::<prop::sample::Index>(), sql_text()), 1..4),
    ) {
        check_incremental_lexing(text, edits)?;
    }

    #[test]
    fn incremental_lexing_matches_lexing_everything_around_lone_dollars(
        text in dollar_text(),
        edits in prop::collection::vec((any::<prop::sample::Index>(), any::<prop::sample::Index>(), dollar_text()), 1..4),
    ) {
        check_incremental_lexing(text, edits)?;
    }

    #[test]
    fn highlights_are_ordered_and_inside_the_range(text in sql_text(), a in 0usize..200, b in 0usize..200) {
        let highlighter = highlighter(&text);
        let range = a.min(b).min(text.len())..a.max(b).min(text.len());
        let mut at = range.start;
        for (span, _) in highlighter.highlights(&range) {
            prop_assert!(span.start >= at && span.end > span.start && span.end <= range.end);
            at = span.end;
        }
    }
}
