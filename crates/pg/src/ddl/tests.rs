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
        local: true,
        not_null: false,
        not_null_name: None,
        not_null_local: false,
        not_null_no_inherit: false,
        not_null_comment: None,
        parent_not_null: false,
        parent_default: false,
        parent_generated_same: false,
        parent_generated_differs: false,
        fdw_options: String::new(),
        default: None,
        default_is_separate: false,
        generated: String::new(),
        collation: None,
        comment: None,
        statistics: None,
        storage: None,
        compression: None,
        options: String::new(),
    }
}

fn constraint(name: &str, kind: char, definition: &str) -> ConstraintDef {
    ConstraintDef {
        name: name.into(),
        kind,
        definition: definition.into(),
        validated: true,
        local: true,
        has_parent: false,
        comment: None,
        clustered: false,
        replica_identity: false,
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
        major: 18,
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
        replica_identity: None,
        row_security: false,
        force_row_security: false,
        statistics: Vec::new(),
        rules: Vec::new(),
        triggers: Vec::new(),
        policies: Vec::new(),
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
                of_constraint: false,
                parent: None,
                comment: Some("For reports".into()),
                clustered: false,
                replica_identity: false,
                statistics: Vec::new(),
            },
            IndexDef {
                name: "orders_half_idx".into(),
                definition: "CREATE INDEX orders_half_idx ON shop.orders USING btree (half)".into(),
                of_constraint: false,
                parent: None,
                comment: None,
                clustered: false,
                replica_identity: false,
                statistics: Vec::new(),
            },
            IndexDef {
                name: "orders_pkey".into(),
                definition: "CREATE UNIQUE INDEX orders_pkey ON shop.orders USING btree (id)"
                    .into(),
                of_constraint: true,
                parent: None,
                comment: None,
                clustered: false,
                replica_identity: false,
                statistics: Vec::new(),
            },
        ],
        sequences: vec![sequence_id, sequence_number],
        ..relation("orders", RelationKind::Table(TableDef::default()))
    }
}

#[test]
fn a_table_comes_out_as_pg_dump_writes_it() {
    insta::assert_snapshot!(render(&orders(), &keywords()));
}

#[test]
fn an_unlogged_table_without_columns() {
    let relation = relation(
        "Empty",
        RelationKind::Table(TableDef {
            unlogged: true,
            ..TableDef::default()
        }),
    );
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
        of_constraint: false,
        parent: None,
        comment: None,
        clustered: false,
        replica_identity: false,
        statistics: Vec::new(),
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

fn table_kind(def: TableDef) -> RelationKind {
    RelationKind::Table(def)
}

fn index(name: &str, definition: &str) -> IndexDef {
    IndexDef {
        name: name.into(),
        definition: definition.into(),
        of_constraint: false,
        parent: None,
        comment: None,
        clustered: false,
        replica_identity: false,
        statistics: Vec::new(),
    }
}

/// A partitioned table with a key, an identity column, keys, indexes and a foreign key.
fn events() -> Relation {
    let mut id = column("id", "bigint");
    id.not_null = true;
    let mut at = column("at", "date");
    at.not_null = true;
    let mut kind = column("kind", "text");
    kind.default = Some("'misc'::text".into());
    let mut sequence_id = sequence("events_id_seq", "bigint");
    sequence_id.owner = Some(SequenceOwnerDef {
        table_schema: "shop".into(),
        table: "events".into(),
        column: "id".into(),
        identity: Some(Identity::Always),
    });
    let mut not_valid = constraint(
        "events_kind_check",
        'c',
        "CHECK ((kind <> ''::text)) NOT VALID",
    );
    not_valid.validated = false;
    let mut pkey_index = index(
        "events_pkey",
        "CREATE UNIQUE INDEX events_pkey ON ONLY shop.events USING btree (id, at)",
    );
    pkey_index.of_constraint = true;
    Relation {
        comment: Some("Partitioned by day".into()),
        columns: vec![id, at, kind, column("customer_id", "integer")],
        constraints: vec![
            constraint(
                "events_customer_id_fkey",
                'f',
                "FOREIGN KEY (customer_id) REFERENCES shop.customers(id)",
            ),
            constraint("events_pkey", 'p', "PRIMARY KEY (id, at)"),
            constraint("events_id_check", 'c', "CHECK ((id > 0))"),
            not_valid,
        ],
        indexes: vec![
            index(
                "events_kind_idx",
                "CREATE INDEX events_kind_idx ON ONLY shop.events USING btree (kind)",
            ),
            pkey_index,
        ],
        sequences: vec![sequence_id],
        ..relation(
            "events",
            table_kind(TableDef {
                storage: TableStorage::Partitioned {
                    key: "RANGE (at)".into(),
                },
                ..TableDef::default()
            }),
        )
    }
}

#[test]
fn a_partitioned_table_names_its_key_and_its_foreign_keys_reach_its_partitions() {
    insta::assert_snapshot!(render(&events(), &keywords()));
}

#[test]
fn a_partitioned_table_is_unlogged_only_before_postgresql_18() {
    let mut events = events();
    if let RelationKind::Table(def) = &mut events.kind {
        def.unlogged = true;
    }
    events.major = 17;
    assert!(render(&events, &keywords()).starts_with("CREATE UNLOGGED TABLE shop.events ("));
    events.major = 18;
    assert!(render(&events, &keywords()).starts_with("CREATE TABLE shop.events ("));
}

/// A partition that was attached: it has every column and check of its parent, its keys and
/// indexes are attached to the parent's, and its parent's foreign key is not its own.
fn events_2025() -> Relation {
    let mut id = column("id", "bigint");
    id.not_null = true;
    id.not_null_name = Some("events_id_not_null".into());
    id.local = false;
    id.parent_not_null = true;
    let mut at = column("at", "date");
    at.not_null = true;
    at.parent_not_null = true;
    // The parent's default was not taken over.
    let mut kind = column("kind", "text");
    kind.parent_default = true;
    kind.comment = Some("What happened".into());
    let mut inherited_check = constraint("events_id_check", 'c', "CHECK ((id > 0))");
    inherited_check.local = false;
    inherited_check.comment = Some("Commented on the parent".into());
    let mut inherited_not_valid = constraint(
        "events_kind_check",
        'c',
        "CHECK ((kind <> ''::text)) NOT VALID",
    );
    inherited_not_valid.local = false;
    inherited_not_valid.validated = false;
    let mut own_check = constraint(
        "events_2025_kind_check",
        'c',
        "CHECK ((kind <> 'old'::text))",
    );
    own_check.comment = Some("Not old".into());
    let mut pkey = constraint("events_2025_pkey", 'p', "PRIMARY KEY (id, at)");
    pkey.local = false;
    pkey.has_parent = true;
    let mut inherited_fkey = constraint(
        "events_customer_id_fkey",
        'f',
        "FOREIGN KEY (customer_id) REFERENCES shop.customers(id)",
    );
    inherited_fkey.local = false;
    inherited_fkey.has_parent = true;
    let mut by_kind = index(
        "events_2025_by_kind",
        "CREATE INDEX events_2025_by_kind ON shop.events_2025 USING btree (kind)",
    );
    by_kind.parent = Some(("shop".into(), "events_kind_idx".into()));
    let mut pkey_index = index(
        "events_2025_pkey",
        "CREATE UNIQUE INDEX events_2025_pkey ON shop.events_2025 USING btree (id, at)",
    );
    pkey_index.of_constraint = true;
    pkey_index.parent = Some(("shop".into(), "events_pkey".into()));
    Relation {
        comment: Some("Last year".into()),
        columns: vec![id, at, kind],
        constraints: vec![
            inherited_fkey,
            pkey,
            inherited_check,
            inherited_not_valid,
            own_check,
        ],
        indexes: vec![
            pkey_index,
            by_kind,
            index(
                "events_2025_at_idx",
                "CREATE INDEX events_2025_at_idx ON shop.events_2025 USING btree (at)",
            ),
        ],
        ..relation(
            "events_2025",
            table_kind(TableDef {
                partition_of: Some(PartitionOf {
                    schema: "shop".into(),
                    name: "events".into(),
                    bound: "FOR VALUES FROM ('2025-01-01') TO ('2026-01-01')".into(),
                }),
                ..TableDef::default()
            }),
        )
    }
}

#[test]
fn a_partition_is_created_on_its_own_and_attached() {
    insta::assert_snapshot!(render(&events_2025(), &keywords()));
}

/// A foreign table with options, column options, a default, a check and a check not yet
/// validated.
fn supplier_stock() -> Relation {
    let mut sku = column("sku", "text");
    sku.not_null = true;
    sku.default = Some("'none'::text".into());
    sku.fdw_options = "\"Odd\" 'it''s',\n    column_name 'SKU'".into();
    sku.comment = Some("Their code".into());
    let mut note = column("note", "text");
    note.collation = Some(("pg_catalog".into(), "C".into()));
    note.fdw_options = "column_name 'remarks'".into();
    let mut not_valid = constraint(
        "supplier_stock_sku_check",
        'c',
        "CHECK ((sku <> ''::text)) NOT VALID",
    );
    not_valid.validated = false;
    Relation {
        comment: Some("At the supplier".into()),
        columns: vec![sku, column("quantity", "integer"), note],
        constraints: vec![
            constraint(
                "supplier_stock_quantity_check",
                'c',
                "CHECK ((quantity >= 0))",
            ),
            not_valid,
        ],
        ..relation(
            "supplier_stock",
            table_kind(TableDef {
                storage: TableStorage::Foreign {
                    server: "Shop Server".into(),
                    options: "schema_name 'remote',\n    table_name 'stock'".into(),
                },
                ..TableDef::default()
            }),
        )
    }
}

#[test]
fn a_foreign_table_names_its_server_and_options() {
    insta::assert_snapshot!(render(&supplier_stock(), &keywords()));
}

#[test]
fn foreign_column_options_apply_to_the_table_only_from_postgresql_17() {
    let mut stock = supplier_stock();
    stock.major = 16;
    let sql = render(&stock, &keywords());
    assert!(sql.contains("\nALTER FOREIGN TABLE shop.supplier_stock ALTER COLUMN sku OPTIONS"));
    stock.major = 17;
    let sql = render(&stock, &keywords());
    assert!(sql.contains("\nALTER FOREIGN TABLE ONLY shop.supplier_stock ALTER COLUMN sku"));
}

#[test]
fn a_foreign_table_without_columns_or_options() {
    let relation = relation(
        "plain",
        table_kind(TableDef {
            storage: TableStorage::Foreign {
                server: "shop_server".into(),
                options: String::new(),
            },
            ..TableDef::default()
        }),
    );
    assert_eq!(
        render(&relation, &keywords()),
        "CREATE FOREIGN TABLE shop.plain (\n)\nSERVER shop_server;\n"
    );
}

/// A table that inherits from two parents: it writes only the columns and checks it defines
/// itself, sets the defaults of the others separately and leaves out what it inherits.
fn child(major: u32) -> Relation {
    // Merged with the parent's column: written, with the child's default and `NOT NULL`.
    let mut id = column("id", "integer");
    id.not_null = true;
    id.not_null_local = major >= 18;
    id.parent_not_null = true;
    // Only inherited, with a default of the child's own.
    let mut label = column("label", "text");
    label.local = false;
    label.default = Some("'other'::text".into());
    // Only inherited, generated as in the parent: nothing to write.
    let mut total = column("total", "numeric");
    total.local = false;
    total.default = Some("((id * 2))::numeric".into());
    total.generated = "s".into();
    total.parent_generated_same = true;
    // Only inherited, without the default the parent has.
    let mut note = column("note", "text");
    note.local = false;
    note.parent_default = true;
    note.comment = Some("Inherited".into());
    // Only inherited, with a `NOT NULL` of the child's own.
    let mut code = column("code", "text");
    code.local = false;
    code.not_null = true;
    code.not_null_local = major >= 18;
    let mut inherited_check = constraint("base_id_check", 'c', "CHECK ((id > 0))");
    inherited_check.local = false;
    Relation {
        major,
        comment: Some("Inherits".into()),
        columns: vec![id, label, total, note, code, column("extra", "integer")],
        constraints: vec![
            inherited_check,
            constraint("child_extra_check", 'c', "CHECK ((extra > 0))"),
        ],
        ..relation(
            "child",
            table_kind(TableDef {
                inherits: vec![
                    ("shop".into(), "base".into()),
                    ("other".into(), "Extra".into()),
                ],
                ..TableDef::default()
            }),
        )
    }
}

#[test]
fn an_inheriting_table_leaves_out_what_it_inherits() {
    insta::assert_snapshot!("inheriting_table_18", render(&child(18), &keywords()));
    insta::assert_snapshot!("inheriting_table_17", render(&child(17), &keywords()));
}

#[test]
fn a_typed_table_writes_only_the_options_of_its_columns() {
    let mut street = column("street", "text");
    street.not_null = true;
    street.default = Some("'main'::text".into());
    let mut city = column("city", "text");
    city.comment = Some("Town".into());
    let mut zip = column("zip", "integer");
    zip.not_null = true;
    let typed = |columns: Vec<ColumnDef>, constraints: Vec<ConstraintDef>| Relation {
        columns,
        constraints,
        ..relation(
            "addresses",
            table_kind(TableDef {
                of_type: Some("shop.address_type".into()),
                ..TableDef::default()
            }),
        )
    };
    insta::assert_snapshot!(render(
        &typed(
            vec![street, city.clone(), zip],
            vec![
                constraint("addresses_pkey", 'p', "PRIMARY KEY (zip)"),
                constraint("addresses_city_check", 'c', "CHECK ((city <> ''::text))"),
            ],
        ),
        &keywords()
    ));
    // Nothing but the type: no column list at all.
    assert_eq!(
        render(
            &typed(vec![column("street", "text")], Vec::new()),
            &keywords()
        ),
        "CREATE TABLE shop.addresses OF shop.address_type;\n"
    );
    // Only a check: the list holds it alone.
    assert_eq!(
        render(
            &typed(
                vec![column("city", "text")],
                vec![constraint(
                    "addresses_city_check",
                    'c',
                    "CHECK ((city <> ''::text))"
                )],
            ),
            &keywords()
        ),
        "CREATE TABLE shop.addresses OF shop.address_type (\n    \
         CONSTRAINT addresses_city_check CHECK ((city <> ''::text))\n);\n"
    );
}

#[test]
fn inherited_generation_expressions_are_left_out_as_each_version_decides() {
    let def = TableDef::default();
    let mut total = column("total", "numeric");
    total.default = Some("((id * 3))::numeric".into());
    total.generated = "s".into();
    // One parent has the same expression and another a different one.
    total.parent_generated_same = true;
    total.parent_generated_differs = true;
    assert_eq!(ColumnPlan::new(&total, &def, 15).default, None);
    assert_eq!(
        ColumnPlan::new(&total, &def, 16).default,
        Some("((id * 3))::numeric")
    );
    // A parent's different expression is enough before PostgreSQL 16.
    total.parent_generated_same = false;
    assert_eq!(ColumnPlan::new(&total, &def, 15).default, None);
    assert!(ColumnPlan::new(&total, &def, 16).default.is_some());
    // Only the same expression: inherited in every version, but a partition writes it.
    total.parent_generated_same = true;
    total.parent_generated_differs = false;
    assert_eq!(ColumnPlan::new(&total, &def, 18).default, None);
    let partition = TableDef {
        partition_of: Some(PartitionOf {
            schema: "shop".into(),
            name: "measures".into(),
            bound: "DEFAULT".into(),
        }),
        ..TableDef::default()
    };
    assert!(ColumnPlan::new(&total, &partition, 18).default.is_some());
}

#[test]
fn an_inherited_not_null_is_left_to_the_parent() {
    let def = TableDef::default();
    let mut id = column("id", "integer");
    id.not_null = true;
    id.parent_not_null = true;
    assert!(!ColumnPlan::new(&id, &def, 17).not_null);
    // From PostgreSQL 18, a constraint the child defines too is its own.
    id.not_null_local = true;
    assert!(ColumnPlan::new(&id, &def, 18).not_null);
    // Without a parent's, it is the child's in every version.
    id.not_null_local = false;
    id.parent_not_null = false;
    assert!(ColumnPlan::new(&id, &def, 15).not_null);
}

fn trigger(name: &str, firing: &str) -> TriggerDef {
    TriggerDef {
        name: name.into(),
        definition: format!(
            "CREATE TRIGGER {name} AFTER DELETE ON shop.tuned FOR EACH ROW EXECUTE FUNCTION \
             shop.touch()"
        ),
        firing: firing.into(),
        inherited: false,
        comment: None,
    }
}

fn policy(name: &str) -> PolicyDef {
    PolicyDef {
        name: name.into(),
        command: None,
        permissive: true,
        roles: None,
        using: None,
        check: None,
        comment: None,
    }
}

/// A table with every setting, and every object on it, that `pg_dump` writes after
/// `CREATE TABLE`.
fn tuned() -> Relation {
    let mut id = column("id", "integer");
    id.not_null = true;
    let mut body = column("body", "text");
    body.statistics = Some(500);
    body.storage = Some("EXTERNAL".into());
    body.comment = Some("Body".into());
    let mut payload = column("payload", "jsonb");
    payload.compression = Some("pglz".into());
    let mut n = column("n", "integer");
    n.statistics = Some(0);
    n.options = "n_distinct=100, n_distinct_inherited=-0.5".into();
    let mut user = column("user", "text");
    user.storage = Some("MAIN".into());
    let mut pkey = constraint("tuned_pkey", 'p', "PRIMARY KEY (id)");
    pkey.clustered = true;
    pkey.replica_identity = true;
    pkey.comment = Some("The key".into());
    let mut clustered = index(
        "tuned_n_idx",
        "CREATE INDEX tuned_n_idx ON shop.tuned USING btree (n, lower(\"user\"), ((n + 1)))",
    );
    clustered.clustered = true;
    clustered.statistics = vec![(2, 30), (3, 300)];
    clustered.comment = Some("By n".into());
    let mut identity = index(
        "tuned_user_idx",
        "CREATE UNIQUE INDEX tuned_user_idx ON shop.tuned USING btree (\"user\")",
    );
    identity.replica_identity = true;
    let mut targets = index(
        "tuned_expr_idx",
        "CREATE INDEX tuned_expr_idx ON shop.tuned USING btree (lower(body))",
    );
    targets.statistics = vec![(1, 10)];
    let mut pkey_index = index(
        "tuned_pkey",
        "CREATE UNIQUE INDEX tuned_pkey ON shop.tuned USING btree (id)",
    );
    pkey_index.of_constraint = true;
    let mut touch = trigger("tuned_touch", "ENABLE");
    touch.definition = "CREATE TRIGGER tuned_touch BEFORE INSERT ON shop.tuned FOR EACH ROW \
                        WHEN ((new.n > 0)) EXECUTE FUNCTION shop.touch()"
        .into();
    touch.comment = Some("Touches".into());
    let mut read = policy("tuned_read");
    read.command = Some("SELECT".into());
    read.roles = Some("clerk, \"Auditor\"".into());
    read.using = Some("(n > 0)".into());
    read.comment = Some("Clerks read".into());
    let mut all = policy("All rows");
    all.permissive = false;
    all.using = Some("true".into());
    all.check = Some("(n < 100)".into());
    let mut insert = policy("zz_insert");
    insert.command = Some("INSERT".into());
    insert.check = Some("(\"user\" <> ''::text)".into());
    Relation {
        columns: vec![id, body, payload, n, user],
        constraints: vec![
            constraint(
                "tuned_n_fkey",
                'f',
                "FOREIGN KEY (n) REFERENCES shop.numbers(n)",
            ),
            pkey,
        ],
        indexes: vec![identity, clustered, targets, pkey_index],
        replica_identity: Some("FULL".into()),
        row_security: true,
        force_row_security: true,
        statistics: vec![
            StatisticsDef {
                schema: "stats".into(),
                name: "a_expr".into(),
                definition: "CREATE STATISTICS stats.a_expr ON (n * 2), lower(\"user\") FROM \
                             shop.tuned"
                    .into(),
                target: None,
                comment: None,
            },
            StatisticsDef {
                schema: "shop".into(),
                name: "tuned_stats".into(),
                definition: "CREATE STATISTICS shop.tuned_stats (ndistinct, dependencies) ON n, \
                             \"user\" FROM shop.tuned"
                    .into(),
                target: Some(200),
                comment: Some("Pairs".into()),
            },
        ],
        rules: vec![
            RuleDef {
                name: "tuned_log".into(),
                definition: "CREATE RULE tuned_log AS\n    ON DELETE TO shop.tuned DO\n NOTIFY \
                             tuned;"
                    .into(),
                firing: "ENABLE".into(),
                comment: Some("Logs".into()),
            },
            RuleDef {
                name: "a_quiet".into(),
                definition: "CREATE RULE a_quiet AS\n    ON UPDATE TO shop.tuned\n   WHERE \
                             (new.n = 0) DO INSTEAD NOTHING;"
                    .into(),
                firing: "DISABLE".into(),
                comment: None,
            },
        ],
        triggers: vec![
            touch,
            trigger("c_replica", "ENABLE REPLICA"),
            trigger("a_off", "DISABLE"),
            trigger("b_always", "ENABLE ALWAYS"),
        ],
        policies: vec![read, insert, all],
        ..relation("tuned", table_kind(TableDef::default()))
    }
}

#[test]
fn what_alter_table_sets_and_the_objects_on_a_table_follow_it_in_pg_dump_order() {
    insta::assert_snapshot!(render(&tuned(), &keywords()));
}

#[test]
fn a_replica_identity_of_nothing_and_row_security_alone() {
    let mut table = relation("tuned", table_kind(TableDef::default()));
    table.columns = vec![column("x", "integer")];
    table.replica_identity = Some("NOTHING".into());
    table.row_security = true;
    // A policy named like its table comes after the statement that enables row-level security.
    table.policies = vec![policy("tuned"), policy("a_first")];
    assert_eq!(
        render(&table, &keywords()),
        "CREATE TABLE shop.tuned (\n    x integer\n);\n\n\
         ALTER TABLE ONLY shop.tuned REPLICA IDENTITY NOTHING;\n\n\
         CREATE POLICY a_first ON shop.tuned;\n\n\
         ALTER TABLE shop.tuned ENABLE ROW LEVEL SECURITY;\n\n\
         CREATE POLICY tuned ON shop.tuned;\n"
    );
}

#[test]
fn a_foreign_table_alters_its_columns_and_triggers_as_a_foreign_table() {
    let mut relation = supplier_stock();
    relation.columns[1].statistics = Some(10);
    relation.columns[1].storage = Some("EXTERNAL".into());
    let mut touch = trigger("stock_touch", "DISABLE");
    touch.definition = "CREATE TRIGGER stock_touch AFTER INSERT ON shop.supplier_stock FOR EACH \
                        ROW EXECUTE FUNCTION shop.touch()"
        .into();
    relation.triggers = vec![touch];
    insta::assert_snapshot!(render(&relation, &keywords()));
}

#[test]
fn a_partition_only_sets_how_its_parents_trigger_fires() {
    let mut relation = events_2025();
    let mut audit = trigger("events_audit", "DISABLE");
    audit.inherited = true;
    let mut enabled = trigger("events_enabled", "ENABLE");
    enabled.inherited = true;
    relation.triggers = vec![enabled, audit];
    let sql = render(&relation, &keywords());
    assert!(
        sql.ends_with(
            "ALTER TABLE shop.events_2025 DISABLE TRIGGER events_audit;\n\n\
             ALTER TABLE shop.events_2025 ENABLE TRIGGER events_enabled;\n"
        ),
        "{sql}"
    );
    assert!(!sql.contains("CREATE TRIGGER"), "{sql}");
}

#[test]
fn not_null_constraints_of_postgresql_18_keep_their_names_for_comments() {
    let mut a = column("a", "integer");
    a.not_null = true;
    a.not_null_local = true;
    a.not_null_name = Some("a_required".into());
    a.not_null_comment = Some("Named".into());
    let mut b = column("b", "integer");
    b.not_null = true;
    b.not_null_local = true;
    b.not_null_name = Some("checked_b_not_null".into());
    b.not_null_comment = Some("Required".into());
    let mut c = column("c", "integer");
    c.not_null = true;
    c.not_null_local = true;
    c.not_null_no_inherit = true;
    let mut e = column("e", "integer");
    e.not_null = true;
    e.not_null_local = true;
    e.not_null_no_inherit = true;
    e.not_null_name = Some("E required".into());
    let mut x = column("x", "integer");
    x.comment = Some("Positive".into());
    let mut check = constraint("checked_x_check", 'c', "CHECK ((x > 0))");
    check.comment = Some("Checked".into());
    let mut later = constraint("d_later", 'n', "NOT NULL d NOT VALID");
    later.validated = false;
    later.comment = Some("Later".into());
    let table = Relation {
        comment: Some("Not null".into()),
        columns: vec![a, b, c, column("d", "integer"), e, x],
        constraints: vec![check, later],
        ..relation("checked", table_kind(TableDef::default()))
    };
    insta::assert_snapshot!(render(&table, &keywords()));
}

#[test]
fn a_view_sets_its_defaults_after_it_then_has_its_rules_and_triggers() {
    let mut view = relation(
        "big_orders",
        RelationKind::View {
            definition: " SELECT id,\n    quantity\n   FROM shop.orders;".into(),
            check_option: None,
        },
    );
    let mut quantity = column("quantity", "integer");
    quantity.default = Some("1".into());
    quantity.comment = Some("How many".into());
    let mut user = column("user", "text");
    user.default = Some("'x'::text".into());
    view.columns = vec![column("id", "bigint"), quantity, user];
    view.rules = vec![RuleDef {
        name: "big_orders_delete".into(),
        definition: "CREATE RULE big_orders_delete AS\n    ON DELETE TO shop.big_orders DO \
                     INSTEAD NOTHING;"
            .into(),
        firing: "ENABLE".into(),
        comment: None,
    }];
    let mut update = trigger("big_orders_update", "ENABLE");
    update.definition = "CREATE TRIGGER big_orders_update INSTEAD OF UPDATE ON shop.big_orders \
                         FOR EACH ROW EXECUTE FUNCTION shop.touch()"
        .into();
    view.triggers = vec![update];
    insta::assert_snapshot!(render(&view, &keywords()));
}

#[test]
fn a_materialized_view_sets_its_columns_identity_clustering_and_statistics() {
    let mut view = relation(
        "order_counts",
        RelationKind::MaterializedView {
            definition: " SELECT 1 AS orders;".into(),
        },
    );
    let mut orders = column("orders", "integer");
    orders.statistics = Some(50);
    view.columns = vec![orders];
    view.replica_identity = Some("FULL".into());
    let mut by_orders = index(
        "order_counts_idx",
        "CREATE INDEX order_counts_idx ON shop.order_counts USING btree (orders)",
    );
    by_orders.clustered = true;
    view.indexes = vec![by_orders];
    view.statistics = vec![StatisticsDef {
        schema: "shop".into(),
        name: "order_counts_stats".into(),
        definition: "CREATE STATISTICS shop.order_counts_stats ON orders, orders FROM \
                     shop.order_counts"
            .into(),
        target: None,
        comment: None,
    }];
    insta::assert_snapshot!(render(&view, &keywords()));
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
