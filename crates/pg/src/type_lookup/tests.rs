use super::*;
use proptest::prelude::*;

/// A catalog row for a type in `public`, of `typtype`, with nothing else set.
fn row(oid: Oid, name: &str, typtype: u8) -> CatalogType {
    CatalogType {
        oid,
        name: name.to_owned(),
        schema: "public".to_owned(),
        typtype,
        element: 0,
        range_subtype: None,
        base: 0,
        relation: 0,
        labels: Vec::new(),
        fields: Vec::new(),
    }
}

fn mood() -> CatalogType {
    CatalogType {
        labels: vec!["sad".into(), "ok".into(), "happy".into()],
        ..row(20_000, "mood", b'e')
    }
}

fn built(oids: &[Oid], catalog: &[CatalogType]) -> Vec<Type> {
    build(oids, catalog)
}

fn mood_type() -> Type {
    Type::new(
        "mood".into(),
        20_000,
        Kind::Enum(vec!["sad".into(), "ok".into(), "happy".into()]),
        "public".into(),
    )
}

#[test]
fn types_are_built_as_the_driver_builds_them() {
    let positive = CatalogType {
        base: Type::INT4.oid(),
        ..row(20_001, "positive", b'd')
    };
    let moods = CatalogType {
        element: 20_000,
        ..row(20_002, "_mood", b'b')
    };
    let pair = CatalogType {
        relation: 30_000,
        fields: vec![("feeling".into(), 20_002), ("score".into(), 20_001)],
        ..row(20_003, "pair", b'c')
    };
    let span = CatalogType {
        range_subtype: Some(20_000),
        ..row(20_004, "moodrange", b'r')
    };
    let citext = CatalogType {
        schema: "ext".into(),
        ..row(20_005, "citext", b'b')
    };
    let trigger = row(20_006, "handler", b'p');
    let catalog = [mood(), positive, moods, pair, span, citext, trigger];

    let positive = Type::new(
        "positive".into(),
        20_001,
        Kind::Domain(Type::INT4),
        "public".into(),
    );
    let moods = Type::new(
        "_mood".into(),
        20_002,
        Kind::Array(mood_type()),
        "public".into(),
    );
    assert_eq!(
        built(
            &[20_000, 20_001, 20_002, 20_003, 20_004, 20_005, 20_006],
            &catalog
        ),
        [
            mood_type(),
            positive.clone(),
            moods.clone(),
            Type::new(
                "pair".into(),
                20_003,
                Kind::Composite(vec![
                    Field::new("feeling".into(), moods),
                    Field::new("score".into(), positive),
                ]),
                "public".into(),
            ),
            Type::new(
                "moodrange".into(),
                20_004,
                Kind::Range(mood_type()),
                "public".into(),
            ),
            Type::new("citext".into(), 20_005, Kind::Simple, "ext".into()),
            Type::new("handler".into(), 20_006, Kind::Pseudo, "public".into()),
        ]
    );
}

#[test]
fn the_kind_is_decided_in_the_drivers_order() {
    // An enum is an enum whatever else its row says; a domain's base type wins over an element.
    let odd_enum = CatalogType {
        base: Type::INT4.oid(),
        ..mood()
    };
    assert_eq!(built(&[20_000], &[odd_enum]), [mood_type()]);
    let domain = CatalogType {
        base: Type::TEXT.oid(),
        element: Type::INT4.oid(),
        ..row(20_001, "d", b'd')
    };
    assert_eq!(
        built(&[20_001], &[domain])[0].kind(),
        &Kind::Domain(Type::TEXT)
    );
}

#[test]
fn built_in_types_are_the_drivers_own() {
    assert_eq!(
        built(&[Type::INT4.oid(), Type::TEXT_ARRAY.oid()], &[]),
        [Type::INT4, Type::TEXT_ARRAY]
    );
}

#[test]
fn types_made_of_a_missing_type_are_left_out() {
    let moods = CatalogType {
        element: 20_000,
        ..row(20_002, "_mood", b'b')
    };
    let pair = CatalogType {
        relation: 30_000,
        fields: vec![("a".into(), Type::INT4.oid()), ("b".into(), 20_000)],
        ..row(20_003, "pair", b'c')
    };
    assert_eq!(built(&[20_002, 20_003, 20_009], &[moods, pair]), []);
}

#[test]
fn a_type_made_of_itself_is_left_out() {
    let ouroboros = CatalogType {
        base: 20_001,
        ..row(20_001, "ouroboros", b'd')
    };
    let first = CatalogType {
        element: 20_003,
        ..row(20_002, "first", b'b')
    };
    let second = CatalogType {
        element: 20_002,
        ..row(20_003, "second", b'b')
    };
    assert_eq!(built(&[20_001, 20_002], &[ouroboros, first, second]), []);
}

#[test]
fn a_type_used_twice_is_built_once() {
    let pair = CatalogType {
        relation: 30_000,
        fields: vec![("a".into(), 20_000), ("b".into(), 20_000)],
        ..row(20_003, "pair", b'c')
    };
    let types = built(&[20_003, 20_000], &[mood(), pair]);
    let Kind::Composite(fields) = types[0].kind() else {
        panic!("not a composite: {types:?}");
    };
    assert_eq!(fields[0].type_(), &mood_type());
    assert_eq!(fields[1].type_(), &mood_type());
    assert_eq!(types[1], mood_type());
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn without_a_metadata_session_only_the_cache_answers() {
    let source = TypeSource::default();
    source.remember(mood_type());
    let control = Control::for_test();
    let types = runtime().block_on(source.look_up(&control, vec![20_000, 20_001]));
    assert_eq!(types, [mood_type()]);
    let none = runtime().block_on(source.look_up(&control, vec![20_001]));
    assert_eq!(none, []);
}

#[test]
fn statements_that_can_change_types_are_told_apart() {
    for sql in [
        "ALTER TYPE mood ADD VALUE 'meh'",
        "alter type public.mood rename value 'ok' to 'fine'",
        "CREATE TYPE fresh AS ENUM ('new')",
        "DROP TYPE IF EXISTS mood",
        "ALTER DOMAIN cheerful DROP CONSTRAINT happy",
        "CREATE EXTENSION hstore",
        "DROP TABLE diary CASCADE",
    ] {
        assert!(changes_types(sql), "{sql}");
    }
    for sql in [
        "SELECT 'ALTER TYPE mood ADD VALUE ''meh'''",
        "-- ALTER TYPE mood ADD VALUE 'meh'\nSELECT 1",
        "ALTER TABLE diary ADD COLUMN mood mood",
        "CREATE SCHEMA app",
        "CREATE INDEX ON diary (feeling)",
        "INSERT INTO diary VALUES (3, 'sad', 'Meh')",
        "COMMIT",
        "",
    ] {
        assert!(!changes_types(sql), "{sql}");
    }
}

/// Whether `source` still answers with [`mood_type`] from its cache.
fn remembers_mood(source: &TypeSource) -> bool {
    let types = runtime().block_on(source.look_up(&Control::for_test(), vec![20_000]));
    types == [mood_type()]
}

#[test]
fn changing_types_forgets_them_now_and_when_the_transaction_ends() {
    let source = TypeSource::default();
    source.remember(mood_type());
    assert!(!source.waits_for_transaction_end());
    source.transaction_is(TransactionState::Idle);
    assert!(
        remembers_mood(&source),
        "an ordinary statement forgets nothing"
    );

    source.types_changed();
    assert!(!remembers_mood(&source));
    assert!(source.waits_for_transaction_end());

    // Found again while the change is still uncommitted, so the metadata session saw the type
    // as it was before.
    source.remember(mood_type());
    source.transaction_is(TransactionState::InTransaction);
    source.transaction_is(TransactionState::Failed);
    assert!(remembers_mood(&source));
    assert!(source.waits_for_transaction_end());

    source.transaction_is(TransactionState::Idle);
    assert!(!remembers_mood(&source), "the transaction ended");
    assert!(!source.waits_for_transaction_end());

    source.remember(mood_type());
    source.transaction_is(TransactionState::Idle);
    assert!(remembers_mood(&source), "forgotten once per change");
}

#[test]
fn forgetting_on_request_leaves_the_transaction_alone() {
    let source = TypeSource::default();
    source.remember(mood_type());
    source.forget();
    assert!(!remembers_mood(&source));
    assert!(
        !source.waits_for_transaction_end(),
        "nothing waits for a transaction to end"
    );

    // Forgotten while the session's own change waits for its transaction to end: that still
    // forgets once more.
    source.types_changed();
    source.forget();
    source.remember(mood_type());
    source.transaction_is(TransactionState::Idle);
    assert!(!remembers_mood(&source));
}

#[test]
fn a_lookup_that_started_before_the_types_were_forgotten_is_not_remembered() {
    let source = TypeSource::default();
    let started = source.generation();
    source.forget();
    source.store(started, &[mood_type()]);
    assert!(!remembers_mood(&source), "it may have seen the old labels");

    source.store(source.generation(), &[mood_type()]);
    assert!(remembers_mood(&source));

    // The session's own type changes forget the same way.
    let started = source.generation();
    source.types_changed();
    source.store(started, &[mood_type()]);
    assert!(!remembers_mood(&source));
    let started = source.generation();
    source.transaction_is(TransactionState::Idle);
    source.store(started, &[mood_type()]);
    assert!(!remembers_mood(&source));
}

/// One catalog row of up to 6 types, each with OID 20000 plus its index, that refers to any of
/// them, to missing types or to built-in ones: cycles, gaps and all.
fn any_row() -> impl Strategy<Value = CatalogType> {
    let reference = prop_oneof![
        Just(0),
        Just(Type::INT4.oid()),
        (20_000_u32..20_008).boxed(),
    ];
    (
        0_u32..6,
        prop::sample::select(vec![b'b', b'c', b'd', b'e', b'p', b'r']),
        reference.clone(),
        reference.clone(),
        proptest::option::of(reference.clone()),
        prop::collection::vec(reference, 0..3),
    )
        .prop_map(|(index, typtype, element, base, range_subtype, fields)| {
            let oid = 20_000 + index;
            CatalogType {
                element,
                base,
                range_subtype,
                relation: if fields.is_empty() { 0 } else { 30_000 + index },
                fields: fields
                    .into_iter()
                    .enumerate()
                    .map(|(i, oid)| (format!("f{i}"), oid))
                    .collect(),
                ..row(oid, &format!("t{index}"), typtype)
            }
        })
}

/// Whether `ty` and everything it is made of is built in or in `catalog`, with the name the
/// catalog gives it.
fn described_by(ty: &Type, catalog: &[CatalogType]) -> bool {
    let named = Type::from_oid(ty.oid()).is_some()
        || catalog
            .iter()
            .any(|row| row.oid == ty.oid() && row.name == ty.name());
    named
        && match ty.kind() {
            Kind::Domain(inner) | Kind::Array(inner) | Kind::Range(inner) => {
                described_by(inner, catalog)
            }
            Kind::Composite(fields) => fields
                .iter()
                .all(|field| described_by(field.type_(), catalog)),
            _ => true,
        }
}

proptest! {
    #[test]
    fn any_catalog_builds_only_what_it_describes(
        catalog in prop::collection::vec(any_row(), 0..8),
        wanted in prop::collection::vec(20_000_u32..20_008, 0..8),
    ) {
        // Later rows for the same OID replace earlier ones, as a map would.
        let mut unique: HashMap<Oid, CatalogType> = HashMap::new();
        for row in catalog {
            unique.insert(row.oid, row);
        }
        let catalog: Vec<CatalogType> = unique.into_values().collect();
        let types = build(&wanted, &catalog);
        prop_assert!(types.len() <= wanted.len());
        let mut asked = wanted.iter();
        for ty in &types {
            prop_assert!(asked.any(|oid| *oid == ty.oid()), "{ty:?} out of order");
            prop_assert!(described_by(ty, &catalog), "{ty:?}");
        }
    }
}
