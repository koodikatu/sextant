//! The DDL renderer on synthetic catalog contents. `tests/pg_ddl.rs` compares it with the real
//! `pg_dump` on every supported version.

use super::*;
use proptest::prelude::*;

fn keywords() -> Keywords {
    Keywords::new(["select", "from", "user", "order"])
}

fn column(name: &str, data_type: &str) -> ColumnDef {
    ColumnDef {
        name: name.into(),
        data_type: data_type.into(),
        not_null: false,
        not_null_name: None,
        default: None,
        default_is_separate: false,
        generated: String::new(),
        collation: None,
        comment: None,
    }
}

fn constraint(name: &str, kind: char, definition: &str) -> ConstraintDef {
    ConstraintDef {
        name: name.into(),
        kind,
        definition: definition.into(),
        validated: true,
        comment: None,
    }
}

fn sequence(name: &str, data_type: &str) -> SequenceDef {
    SequenceDef {
        schema: "shop".into(),
        name: name.into(),
        data_type: data_type.into(),
        start: 1,
        increment: 1,
        min: 1,
        max: match data_type {
            "smallint" => 32_767,
            "integer" => 2_147_483_647,
            _ => i64::MAX,
        },
        cache: 1,
        cycles: false,
        unlogged: false,
        owner: None,
        comment: None,
    }
}

fn relation(name: &str, kind: RelationKind) -> Relation {
    Relation {
        schema: "shop".into(),
        name: name.into(),
        kind,
        options: Vec::new(),
        toast_options: Vec::new(),
        comment: None,
        columns: Vec::new(),
        constraints: Vec::new(),
        indexes: Vec::new(),
        sequences: Vec::new(),
    }
}

fn owner(column: &str, identity: Option<Identity>) -> Option<SequenceOwnerDef> {
    Some(SequenceOwnerDef {
        table_schema: "shop".into(),
        table: "orders".into(),
        column: column.into(),
        identity,
    })
}

/// A table with one of everything `pg_dump` writes for a table.
fn orders() -> Relation {
    let mut id = column("id", "bigint");
    id.not_null = true;
    let mut number = column("number", "integer");
    number.not_null = true;
    number.default = Some("nextval('shop.orders_number_seq'::regclass)".into());
    number.default_is_separate = true;
    let mut status = column("status", "text");
    status.default = Some("'new'::text".into());
    status.not_null = true;
    status.not_null_name = Some("status required".into());
    status.collation = Some(("pg_catalog".into(), "C".into()));
    status.comment = Some("Where it's at".into());
    let mut total = column("total", "numeric");
    total.default = Some("(price * (2)::numeric)".into());
    total.generated = "s".into();
    let mut half = column("half", "numeric");
    half.default = Some("(price / (2)::numeric)".into());
    half.generated = "v".into();
    let mut sequence_id = sequence("orders_id_seq", "bigint");
    sequence_id.owner = owner("id", Some(Identity::ByDefault));
    sequence_id.start = 100;
    sequence_id.cache = 5;
    let mut sequence_number = sequence("orders_number_seq", "integer");
    sequence_number.owner = owner("number", None);
    sequence_number.comment = Some("Order numbers".into());
    let mut not_valid = constraint(
        "orders_total_check",
        'c',
        "CHECK ((total > (0)::numeric)) NOT VALID",
    );
    not_valid.validated = false;
    let mut pkey = constraint("orders_pkey", 'p', "PRIMARY KEY (id)");
    pkey.comment = Some("The key".into());
    let mut positive = constraint("orders_number_check", 'c', "CHECK ((number > 0))");
    positive.comment = Some("Positive".into());
    Relation {
        options: vec!["fillfactor=70".into()],
        toast_options: vec!["autovacuum_enabled=false".into()],
        comment: Some("Orders, 'quoted'".into()),
        columns: vec![
            id,
            number,
            status,
            total,
            half,
            column("user", "shop.\"Mood\""),
        ],
        constraints: vec![
            constraint(
                "orders_user_fkey",
                'f',
                "FOREIGN KEY (\"user\") REFERENCES shop.users(id) ON DELETE CASCADE",
            ),
            pkey,
            not_valid,
            constraint(
                "orders_status_key",
                'u',
                "UNIQUE NULLS NOT DISTINCT (status)",
            ),
            positive,
            constraint("a_check", 'c', "CHECK ((number < 1000))"),
        ],
        indexes: vec![
            IndexDef {
                name: "orders_total_idx".into(),
                definition: "CREATE INDEX orders_total_idx ON shop.orders USING btree (total)"
                    .into(),
                comment: Some("For reports".into()),
            },
            IndexDef {
                name: "orders_half_idx".into(),
                definition: "CREATE INDEX orders_half_idx ON shop.orders USING btree (half)".into(),
                comment: None,
            },
        ],
        sequences: vec![sequence_id, sequence_number],
        ..relation("orders", RelationKind::Table { unlogged: false })
    }
}

#[test]
fn a_table_comes_out_as_pg_dump_writes_it() {
    insta::assert_snapshot!(render(&orders(), &keywords()));
}

#[test]
fn an_unlogged_table_without_columns() {
    let relation = relation("Empty", RelationKind::Table { unlogged: true });
    assert_eq!(
        render(&relation, &keywords()),
        "CREATE UNLOGGED TABLE shop.\"Empty\" (\n);\n"
    );
}

#[test]
fn a_view_with_options_and_a_check_option() {
    let mut view = relation(
        "big_orders",
        RelationKind::View {
            definition: " SELECT id,\n    total\n   FROM shop.orders\n  WHERE (total > 10);".into(),
            check_option: Some("LOCAL".into()),
        },
    );
    view.options = vec!["security_barrier=true".into()];
    view.comment = Some("Large".into());
    let mut total = column("total", "numeric");
    total.comment = Some("Sum".into());
    view.columns = vec![column("id", "bigint"), total];
    insta::assert_snapshot!(render(&view, &keywords()));
}

#[test]
fn a_materialized_view_is_created_without_data_before_its_indexes() {
    let mut view = relation(
        "totals",
        RelationKind::MaterializedView {
            definition: " SELECT 1 AS one;".into(),
        },
    );
    view.comment = Some("Totals".into());
    view.indexes = vec![IndexDef {
        name: "totals_idx".into(),
        definition: "CREATE INDEX totals_idx ON shop.totals USING btree (one)".into(),
        comment: None,
    }];
    insta::assert_snapshot!(render(&view, &keywords()));
}

#[test]
fn a_sequence_alone_leaves_out_its_owner() {
    let mut counter = sequence("counter", "integer");
    counter.increment = -5;
    counter.start = -1;
    counter.min = -1000;
    counter.max = -1;
    counter.cycles = true;
    counter.unlogged = true;
    counter.owner = owner("number", None);
    counter.comment = Some("Counts down".into());
    let mut relation = relation("counter", RelationKind::Sequence);
    relation.sequences = vec![counter];
    insta::assert_snapshot!(render(&relation, &keywords()));
}

#[test]
fn sequence_bounds_are_left_out_when_they_are_the_defaults() {
    let mut small = sequence("s", "smallint");
    assert_eq!(
        sequence_options(&small, true),
        "    AS smallint\n    START WITH 1\n    INCREMENT BY 1\n    NO MINVALUE\n    \
         NO MAXVALUE\n    CACHE 1"
    );
    small.increment = -1;
    small.min = i64::from(i16::MIN);
    small.max = -1;
    assert!(sequence_options(&small, true).contains("NO MINVALUE\n    NO MAXVALUE"));
    small.max = 10;
    small.min = 2;
    assert!(sequence_options(&small, false).contains("MINVALUE 2\n    MAXVALUE 10"));
    assert!(!sequence_options(&small, false).contains("AS smallint"));
    let big = sequence("b", "bigint");
    assert!(!sequence_options(&big, true).contains(" AS "));
}

#[test]
fn identifiers_are_quoted_only_when_they_must_be() {
    let keywords = keywords();
    for (ident, quoted) in [
        ("orders", "orders"),
        ("_tmp2", "_tmp2"),
        ("Orders", "\"Orders\""),
        ("2fast", "\"2fast\""),
        ("with space", "\"with space\""),
        ("dollar$", "\"dollar$\""),
        ("select", "\"select\""),
        ("say \"hi\"", "\"say \"\"hi\"\"\""),
        ("", "\"\""),
        ("é", "\"é\""),
    ] {
        assert_eq!(keywords.quote(ident), quoted, "{ident}");
    }
    assert_eq!(keywords.qualify("public", "order"), "public.\"order\"");
    assert_eq!(Keywords::default().quote("select"), "select");
    assert!(keywords.contains("from") && !keywords.contains("orders"));
    assert_eq!(keywords.len(), 4);
    assert!(!keywords.is_empty() && Keywords::default().is_empty());
}

#[test]
fn literals_double_their_quotes() {
    assert_eq!(quote_literal("it's"), "'it''s'");
    assert_eq!(quote_literal(r"C:\dir"), r"'C:\dir'");
}

#[test]
fn view_definitions_lose_their_final_semicolon() {
    assert_eq!(strip_semicolon(" SELECT 1;\n"), " SELECT 1");
    assert_eq!(strip_semicolon(" SELECT 1"), " SELECT 1");
}

#[test]
fn storage_parameters_quote_their_values() {
    let keywords = keywords();
    assert_eq!(reloption("fillfactor=70", "", &keywords), "fillfactor='70'");
    assert_eq!(reloption("odd", "toast.", &keywords), "toast.odd=''");
}

/// Undoes [`Keywords::quote`], as PostgreSQL reads an identifier.
fn unquote(quoted: &str) -> String {
    match quoted.strip_prefix('"').and_then(|q| q.strip_suffix('"')) {
        Some(inner) => inner.replace("\"\"", "\""),
        None => quoted.to_owned(),
    }
}

proptest! {
    #[test]
    fn quoting_round_trips(ident in "\\PC{0,12}") {
        let keywords = keywords();
        let quoted = keywords.quote(&ident);
        prop_assert_eq!(unquote(&quoted), ident.clone());
        // Unquoted names are folded to lower case, so only those survive without quotes.
        if quoted == ident.as_str() {
            prop_assert_eq!(ident.to_lowercase(), ident.clone());
            prop_assert!(!keywords.contains(&ident));
        }
    }
}
