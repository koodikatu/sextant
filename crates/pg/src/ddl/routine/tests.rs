//! The function and aggregate renderer on synthetic catalog contents. `tests/pg_ddl.rs`
//! compares it with the real `pg_dump` on every supported version.

use super::*;
use proptest::prelude::*;

fn keywords() -> Keywords {
    Keywords::new(["select", "from", "user", "order"])
}

fn function(name: &str, arguments: &str) -> FunctionDef {
    FunctionDef {
        schema: "shop".into(),
        name: name.into(),
        kind: 'f',
        arguments: arguments.into(),
        identity_arguments: arguments.into(),
        result: Some("integer".into()),
        language: "sql".into(),
        transforms: Vec::new(),
        volatility: 'v',
        strict: false,
        security_definer: false,
        leakproof: false,
        cost: "100".into(),
        rows: "0".into(),
        returns_set: false,
        support: "-".into(),
        parallel: 'u',
        config: Vec::new(),
        body: FunctionBody::Source {
            source: "SELECT 1".into(),
            library: String::new(),
        },
        comment: None,
        argument_count: 0,
    }
}

fn aggregate(name: &str, arguments: &str, argument_count: i16) -> AggregateDef {
    AggregateDef {
        schema: "shop".into(),
        name: name.into(),
        arguments: arguments.into(),
        identity_arguments: arguments.into(),
        argument_count,
        kind: 'n',
        transition: "int4pl".into(),
        state_type: "integer".into(),
        state_space: 0,
        initial: None,
        final_function: "-".into(),
        final_extra: false,
        final_modify: 'r',
        combine: "-".into(),
        serial: "-".into(),
        deserial: "-".into(),
        moving_transition: "-".into(),
        moving_inverse: "-".into(),
        moving_state_type: "-".into(),
        moving_state_space: 0,
        moving_initial: None,
        moving_final: "-".into(),
        moving_final_extra: false,
        moving_final_modify: 'r',
        sort_operator: None,
        support: "-".into(),
        parallel: 'u',
        comment: None,
    }
}

#[test]
fn a_function_with_every_clause() {
    let mut f = function("user", "\"from\" text, n integer DEFAULT 1");
    f.identity_arguments = "\"from\" text, n integer".into();
    f.result = Some("SETOF text".into());
    f.language = "plpgsql".into();
    f.transforms = vec!["hstore".into(), "shop.\"Mood\"".into()];
    f.volatility = 's';
    f.strict = true;
    f.security_definer = true;
    f.leakproof = true;
    f.cost = "2.5".into();
    f.rows = "20".into();
    f.returns_set = true;
    f.support = "shop.planner_support".into();
    f.parallel = 'r';
    f.config = vec![
        "search_path=shop, \"$user\", \"Odd \"\"one\"\"\"".into(),
        "Work_Mem=64MB".into(),
        "temp_tablespaces=".into(),
        "statement_timeout=it's".into(),
        "malformed".into(),
    ];
    f.body = FunctionBody::Source {
        source: "BEGIN\n    RETURN NEXT 'a $$ b $_ c';\nEND".into(),
        library: String::new(),
    };
    f.comment = Some("Doesn't matter".into());
    insta::assert_snapshot!(render_function(&f, &keywords()));
}

#[test]
fn defaults_are_left_out() {
    // The cost of a function in C or `internal` defaults to 1, any other's to 100; rows only
    // count for a set-returning function, where 1000 is the default.
    let mut internal = function("plain", "integer");
    internal.language = "internal".into();
    internal.cost = "1".into();
    internal.rows = "1000".into();
    internal.returns_set = true;
    let sql = render_function(&internal, &keywords());
    assert!(!sql.contains("COST") && !sql.contains("ROWS"), "{sql}");

    let mut costly = function("costly", "");
    costly.cost = "1".into();
    costly.rows = "50".into();
    let sql = render_function(&costly, &keywords());
    assert!(sql.contains(" COST 1") && !sql.contains("ROWS"), "{sql}");
}

#[test]
fn procedures_and_window_functions() {
    let mut procedure = function("archive", "IN days integer DEFAULT 30");
    procedure.kind = 'p';
    procedure.identity_arguments = "IN days integer".into();
    procedure.result = None;
    procedure.comment = Some("Moves".into());
    procedure.body = FunctionBody::Sql("BEGIN ATOMIC\n SELECT 1;\nEND".into());
    assert_eq!(
        render_function(&procedure, &keywords()),
        "CREATE PROCEDURE shop.archive(IN days integer DEFAULT 30)\n    LANGUAGE sql\n    \
         BEGIN ATOMIC\n SELECT 1;\nEND;\n\n\
         COMMENT ON PROCEDURE shop.archive(IN days integer) IS 'Moves';\n"
    );

    let mut window = function("running", "");
    window.kind = 'w';
    window.volatility = 'i';
    window.result = Some("bigint".into());
    assert!(render_function(&window, &keywords()).starts_with(
        "CREATE FUNCTION shop.running() RETURNS bigint\n    LANGUAGE sql WINDOW IMMUTABLE\n"
    ),);
}

#[test]
fn a_c_function_names_its_library_and_symbol() {
    let mut f = function("handler", "");
    f.language = "c".into();
    f.cost = "1".into();
    f.body = FunctionBody::Source {
        source: "call_handler".into(),
        library: "$libdir/it's".into(),
    };
    assert!(
        render_function(&f, &keywords()).contains("\n    AS '$libdir/it''s', 'call_handler';\n"),
    );
    // A symbol that needs quoting is dollar-quoted; a missing one is left out.
    f.body = FunctionBody::Source {
        source: "odd'symbol".into(),
        library: "lib".into(),
    };
    assert!(render_function(&f, &keywords()).contains("\n    AS 'lib', $$odd'symbol$$;\n"));
    f.body = FunctionBody::Source {
        source: String::new(),
        library: "lib".into(),
    };
    assert!(render_function(&f, &keywords()).contains("\n    AS 'lib';\n"));
}

#[test]
fn an_aggregate_with_every_option() {
    let mut a = aggregate("order", "integer", 1);
    a.state_space = 16;
    a.initial = Some("{0,'0'}".into());
    a.final_function = "shop.finish".into();
    a.final_extra = true;
    a.final_modify = 's';
    a.combine = "shop.combine".into();
    a.serial = "shop.serialize".into();
    a.deserial = "shop.deserialize".into();
    a.moving_transition = "shop.add".into();
    a.moving_inverse = "shop.remove".into();
    a.moving_state_type = "bigint[]".into();
    a.moving_state_space = 32;
    a.moving_initial = Some("{}".into());
    a.moving_final = "shop.finish".into();
    a.moving_final_extra = true;
    a.moving_final_modify = 'w';
    a.sort_operator = Some(("Shop".into(), ">".into()));
    a.support = "shop.agg_support".into();
    a.parallel = 's';
    a.comment = Some("All of it".into());
    insta::assert_snapshot!(render_aggregate(&a, &keywords()));
}

#[test]
fn aggregates_without_arguments_and_ordered_sets() {
    let mut count = aggregate("everything", "", 0);
    count.comment = Some("Counts".into());
    assert_eq!(
        render_aggregate(&count, &keywords()),
        "CREATE AGGREGATE shop.everything(*) (\n    SFUNC = int4pl,\n    STYPE = integer\n);\n\n\
         COMMENT ON AGGREGATE shop.everything(*) IS 'Counts';\n"
    );

    // An ordered-set aggregate modifies its state by default, so only read-only is written.
    let mut ordered = aggregate("median", "double precision ORDER BY double precision", 2);
    ordered.kind = 'o';
    ordered.final_function = "shop.median_final".into();
    ordered.final_modify = 'w';
    ordered.parallel = 'x';
    let sql = render_aggregate(&ordered, &keywords());
    assert!(
        !sql.contains("MODIFY") && !sql.contains("PARALLEL"),
        "{sql}"
    );
    ordered.final_modify = 'r';
    ordered.kind = 'h';
    let sql = render_aggregate(&ordered, &keywords());
    assert!(
        sql.contains("FINALFUNC_MODIFY = READ_ONLY,\n    HYPOTHETICAL\n"),
        "{sql}"
    );
    // A flag the renderer doesn't know is left out rather than guessed.
    ordered.final_modify = '?';
    assert!(!render_aggregate(&ordered, &keywords()).contains("MODIFY"));
}

#[test]
fn dollar_quotes_avoid_the_text() {
    assert_eq!(dollar_quote("SELECT 1"), "$$SELECT 1$$");
    assert_eq!(dollar_quote("a $$ b"), "$_$a $$ b$_$");
    assert_eq!(dollar_quote("$ and $_"), "$_X$$ and $_$_X$");
    assert_eq!(dollar_quote(""), "$$$$");
}

#[test]
fn guc_lists_split_like_pg_dump() {
    let split = |value: &str| split_guc_list(value);
    assert_eq!(split(""), Some(vec![]));
    assert_eq!(split("  "), Some(vec![]));
    assert_eq!(
        split(" shop ,\t\"$user\", \"a \"\"b\"\"\" "),
        Some(vec!["shop".into(), "$user".into(), "a \"b\"".into()])
    );
    assert_eq!(split("\"\""), Some(vec![String::new()]));
    assert_eq!(split("a b"), None, "words need a comma between them");
    assert_eq!(split("a,"), None, "a comma needs a word after it");
    assert_eq!(split(",a"), None);
    assert_eq!(split("\"open"), None, "quotes must close");
}

/// A list element as the server writes it into `proconfig`: quoted unless it is a plain
/// lower-case word.
fn server_quoted(element: &str) -> String {
    let plain = !element.is_empty()
        && element
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if plain {
        element.to_owned()
    } else {
        format!("\"{}\"", element.replace('"', "\"\""))
    }
}

proptest! {
    #[test]
    fn dollar_quoting_keeps_the_text_and_its_tag_out_of_it(text in ".*") {
        let quoted = dollar_quote(&text);
        let tag_end = quoted[1..].find('$').map(|at| at + 2).unwrap_or(quoted.len());
        let tag = &quoted[..tag_end];
        prop_assert!(quoted.starts_with(tag) && quoted.ends_with(tag));
        prop_assert_eq!(&quoted[tag.len()..quoted.len() - tag.len()], text.as_str());
        prop_assert!(!text.contains(&tag[..tag.len() - 1]));
    }

    #[test]
    fn guc_lists_round_trip(
        elements in prop::collection::vec("[a-z_]{1,6}|[ -~]{0,6}", 1..5),
        spaces in prop::collection::vec("[ \t]{0,2}", 1..5),
    ) {
        let value = elements
            .iter()
            .enumerate()
            .map(|(at, element)| {
                format!("{}{}", server_quoted(element), spaces[at % spaces.len()])
            })
            .collect::<Vec<_>>()
            .join(", ");
        prop_assert_eq!(split_guc_list(&value), Some(elements));
    }
}
