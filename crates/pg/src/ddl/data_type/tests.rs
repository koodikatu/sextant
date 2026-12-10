//! The data type renderer on synthetic catalog contents. `tests/pg_ddl.rs` compares it with
//! the real `pg_dump` on every supported version.

use super::*;

fn keywords() -> Keywords {
    Keywords::new(["select", "from", "user", "order"])
}

fn data_type(name: &str, kind: TypeDefKind) -> TypeDef {
    TypeDef {
        schema: "shop".into(),
        name: name.into(),
        kind,
        comment: None,
    }
}

fn constraint(name: &str, kind: char, definition: &str) -> DomainConstraintDef {
    DomainConstraintDef {
        name: name.into(),
        kind,
        definition: definition.into(),
        validated: true,
        comment: None,
    }
}

fn base(length: i16) -> BaseDef {
    BaseDef {
        length,
        input: "shop.thing_in".into(),
        output: "shop.thing_out".into(),
        receive: None,
        send: None,
        typmod_in: None,
        typmod_out: None,
        analyze: None,
        collatable: false,
        default: None,
        subscript: None,
        element: None,
        category: "U".into(),
        preferred: false,
        delimiter: ",".into(),
        align: 'i',
        storage: 'p',
        by_value: false,
    }
}

#[test]
fn enums_and_composite_types() {
    let mut mood = data_type(
        "Mood",
        TypeDefKind::Enum {
            labels: vec!["sad".into(), "it's ok".into()],
        },
    );
    mood.comment = Some("How it went".into());
    let empty = data_type("empty", TypeDefKind::Enum { labels: vec![] });
    let mut address = data_type(
        "address",
        TypeDefKind::Composite {
            attributes: vec![
                AttributeDef {
                    name: "street".into(),
                    data_type: "text".into(),
                    collation: Some(("pg_catalog".into(), "C".into())),
                    comment: None,
                },
                AttributeDef {
                    name: "order".into(),
                    data_type: "integer".into(),
                    collation: None,
                    comment: Some("Which one".into()),
                },
            ],
        },
    );
    address.comment = Some("Where".into());
    let nothing = data_type("nothing", TypeDefKind::Composite { attributes: vec![] });
    let shell = data_type("unfinished", TypeDefKind::Shell);
    let text: Vec<String> = [mood, empty, address, nothing, shell]
        .iter()
        .map(|ty| render_type(ty, &keywords()))
        .collect();
    insta::assert_snapshot!(text.join("\n-----\n"));
}

#[test]
fn a_domain_with_every_clause() {
    let mut not_round = constraint("not_round", 'c', "CHECK ((VALUE <> 100)) NOT VALID");
    not_round.validated = false;
    not_round.comment = Some("Later".into());
    let mut positive = constraint("positive_check", 'c', "CHECK ((VALUE > 0))");
    positive.comment = Some("Strictly".into());
    let mut required = constraint("required", 'n', "NOT NULL");
    required.comment = Some("Always".into());
    let mut domain = data_type(
        "amount",
        TypeDefKind::Domain(DomainDef {
            base_type: "numeric(10,2)".into(),
            collation: None,
            not_null: true,
            default: Some("1".into()),
            constraints: vec![
                constraint("below_max", 'c', "CHECK ((VALUE < 1000))"),
                not_round,
                positive,
                required,
            ],
        }),
    );
    domain.comment = Some("Money".into());
    insta::assert_snapshot!(render_type(&domain, &keywords()));
}

#[test]
fn a_domain_not_null_is_named_only_when_its_name_is_not_the_default() {
    let domain = |constraints: Vec<DomainConstraintDef>| {
        let ty = data_type(
            "code",
            TypeDefKind::Domain(DomainDef {
                base_type: "text".into(),
                collation: Some(("pg_catalog".into(), "C".into())),
                not_null: true,
                default: Some("'x'::text".into()),
                constraints,
            }),
        );
        render_type(&ty, &keywords())
    };
    let expected = "CREATE DOMAIN shop.code AS text COLLATE pg_catalog.\"C\" NOT NULL DEFAULT \
                    'x'::text;\n";
    // Before PostgreSQL 17 there is no constraint; from 17 it has the name PostgreSQL chose.
    assert_eq!(domain(vec![]), expected);
    assert_eq!(
        domain(vec![constraint("code_not_null", 'n', "NOT NULL")]),
        expected
    );
    assert_eq!(
        domain(vec![constraint("Code required", 'n', "NOT NULL")]),
        "CREATE DOMAIN shop.code AS text COLLATE pg_catalog.\"C\" CONSTRAINT \"Code required\" \
         NOT NULL DEFAULT 'x'::text;\n"
    );
    // One that isn't validated yet is added after the domain.
    let mut later = constraint("code_not_null", 'n', "NOT NULL NOT VALID");
    later.validated = false;
    assert_eq!(
        domain(vec![later]),
        "CREATE DOMAIN shop.code AS text COLLATE pg_catalog.\"C\" DEFAULT 'x'::text;\n\n\
         ALTER DOMAIN shop.code\n    ADD CONSTRAINT code_not_null NOT NULL NOT VALID;\n"
    );
}

#[test]
fn range_types() {
    let mut full = data_type(
        "text_range",
        TypeDefKind::Range(RangeDef {
            subtype: "text".into(),
            multirange: Some("shop.text_ranges".into()),
            opclass: Some(("pg_catalog".into(), "text_pattern_ops".into())),
            collation: Some(("pg_catalog".into(), "C".into())),
            canonical: "shop.text_range_canonical".into(),
            subtype_diff: "shop.text_diff".into(),
        }),
    );
    full.comment = Some("Words".into());
    let plain = data_type(
        "float_range",
        TypeDefKind::Range(RangeDef {
            subtype: "double precision".into(),
            multirange: None,
            opclass: None,
            collation: None,
            canonical: "-".into(),
            subtype_diff: "-".into(),
        }),
    );
    let text = format!(
        "{}\n-----\n{}",
        render_type(&full, &keywords()),
        render_type(&plain, &keywords())
    );
    insta::assert_snapshot!(text);
}

#[test]
fn base_types() {
    let mut every = base(-1);
    every.receive = Some("shop.thing_recv".into());
    every.send = Some("shop.thing_send".into());
    every.typmod_in = Some("shop.thing_typmod_in".into());
    every.typmod_out = Some("shop.thing_typmod_out".into());
    every.analyze = Some("shop.thing_analyze".into());
    every.collatable = true;
    every.default = Some("'none'".into());
    every.subscript = Some("raw_array_subscript_handler".into());
    every.element = Some("integer".into());
    every.category = "S".into();
    every.preferred = true;
    every.delimiter = ";".into();
    every.align = 'd';
    every.storage = 'x';
    let mut thing = data_type("thing", TypeDefKind::Base(every));
    thing.comment = Some("Anything".into());
    insta::assert_snapshot!(render_type(&thing, &keywords()));

    // Each alignment and storage, and a fixed length passed by value.
    for (align, storage, expected) in [
        ('c', 'e', "ALIGNMENT = char,\n    STORAGE = external"),
        ('s', 'm', "ALIGNMENT = int2,\n    STORAGE = main"),
        ('i', 'p', "ALIGNMENT = int4,\n    STORAGE = plain"),
    ] {
        let mut fixed = base(2);
        fixed.align = align;
        fixed.storage = storage;
        fixed.by_value = true;
        let sql = render_type(&data_type("small", TypeDefKind::Base(fixed)), &keywords());
        assert!(sql.contains("INTERNALLENGTH = 2,"), "{sql}");
        assert!(sql.contains(expected), "{sql}");
        assert!(sql.ends_with(",\n    PASSEDBYVALUE\n);\n"), "{sql}");
    }
    // Codes the renderer doesn't know are left out rather than guessed.
    let mut unknown = base(4);
    unknown.align = '?';
    unknown.storage = '?';
    let sql = render_type(&data_type("odd", TypeDefKind::Base(unknown)), &keywords());
    assert!(
        !sql.contains("ALIGNMENT") && !sql.contains("STORAGE"),
        "{sql}"
    );
}
