use proptest::prelude::*;

use super::*;
use crate::schema::{Generated, GeneratedKind};

const TABLE: u32 = 16_384;

fn table_column(position: i16, name: &str, nullable: bool) -> TableColumn {
    TableColumn {
        position,
        name: name.into(),
        data_type: "integer".into(),
        type_oid: Oid(23),
        nullable,
        default: None,
        identity: None,
        generated: None,
        collation: None,
        comment: None,
    }
}

/// `people (id int PRIMARY KEY, email text NOT NULL UNIQUE, name text, total int GENERATED,
/// serial int GENERATED ALWAYS AS IDENTITY, nick text UNIQUE)`.
fn people() -> EditTarget {
    let mut total = table_column(4, "total", true);
    total.generated = Some(Generated {
        kind: GeneratedKind::Stored,
        expression: "id * 2".into(),
    });
    let mut serial = table_column(5, "serial", false);
    serial.identity = Some(Identity::Always);
    let mut by_default = table_column(7, "ticket", false);
    by_default.identity = Some(Identity::ByDefault);
    EditTarget {
        oid: Oid(TABLE),
        schema: "public".into(),
        name: "people".into(),
        kind: RelationKind::Table,
        columns: vec![
            table_column(1, "id", false),
            table_column(2, "email", false),
            table_column(3, "name", true),
            total,
            serial,
            table_column(6, "nick", true),
            by_default,
        ],
        keys: vec![
            UniqueKey {
                name: "people_pkey".into(),
                primary: true,
                columns: vec![1],
            },
            UniqueKey {
                name: "people_nick_key".into(),
                primary: false,
                columns: vec![6],
            },
            UniqueKey {
                name: "people_email_key".into(),
                primary: false,
                columns: vec![2],
            },
        ],
    }
}

/// A result column from the table at `position`, or computed when `None`.
fn column(name: &str, position: Option<i16>) -> Column {
    Column {
        name: name.into(),
        type_oid: 23,
        type_name: "int4".into(),
        table_oid: position.map(|_| TABLE),
        column_id: position,
        enum_labels: None,
    }
}

#[test]
fn the_source_table_is_the_one_table_every_table_column_comes_from() {
    let other = Column {
        table_oid: Some(99),
        ..column("x", Some(1))
    };
    assert_eq!(
        source_table(&[column("one", None)]),
        Err(NotEditable::NoTable)
    );
    assert_eq!(source_table(&[]), Err(NotEditable::NoTable));
    let zero = Column {
        table_oid: Some(0),
        ..column("zero", None)
    };
    assert_eq!(source_table(&[zero]), Err(NotEditable::NoTable));
    assert_eq!(
        source_table(&[column("id", Some(1)), other]),
        Err(NotEditable::SeveralTables)
    );
    assert_eq!(
        source_table(&[
            column("id", Some(1)),
            column("n", None),
            column("name", Some(3))
        ]),
        Ok(TABLE)
    );
}

#[test]
fn the_primary_key_finds_rows_when_the_result_shows_it() {
    let columns = [
        column("name", Some(3)),
        column("id", Some(1)),
        column("double", None),
        column("total", Some(4)),
        column("serial", Some(5)),
        column("id_again", Some(1)),
        column("ticket", Some(7)),
    ];
    let mapping = Mapping::new(&columns, Some(people())).unwrap();
    assert!(mapping.key().primary);
    assert_eq!(mapping.key_columns(), [1]);
    assert_eq!(mapping.target().display_name(), "public.people");
    let editable: Vec<bool> = (0..columns.len() + 1)
        .map(|c| mapping.is_editable(c))
        .collect();
    assert_eq!(
        editable,
        [true, true, false, false, false, false, true, false],
        "computed, generated, always-identity and repeated columns are read-only"
    );
    assert_eq!(
        mapping.table_column(0).map(|c| c.name.as_str()),
        Some("name")
    );
    assert_eq!(mapping.table_column(2), None);
    assert_eq!(mapping.table_column(99), None);
    let shown: Vec<(usize, &str)> = mapping
        .shown_columns()
        .map(|(index, column)| (index, column.name.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            (0, "name"),
            (1, "id"),
            (3, "total"),
            (4, "serial"),
            (6, "ticket")
        ]
    );
    assert_eq!(mapping.same_column(1), [1, 5]);
    assert_eq!(mapping.same_column(5), [1, 5]);
    assert!(mapping.same_column(2).is_empty());
}

#[test]
fn a_unique_key_on_not_null_columns_stands_in_for_a_missing_primary_key() {
    // The nullable `nick` key is skipped: NULLs don't identify a row.
    let columns = [column("email", Some(2)), column("name", Some(3))];
    let mapping = Mapping::new(&columns, Some(people())).unwrap();
    assert_eq!(mapping.key().name, "people_email_key");
    assert_eq!(mapping.key_columns(), [0]);

    let columns = [column("nick", Some(6)), column("name", Some(3))];
    assert_eq!(
        Mapping::new(&columns, Some(people())),
        Err(NotEditable::KeyNotShown {
            table: "public.people".into(),
            columns: vec!["id".into()],
        })
    );
}

#[test]
fn results_without_a_usable_table_or_key_say_why() {
    let columns = [column("id", Some(1))];
    assert_eq!(Mapping::new(&columns, None), Err(NotEditable::TableGone));

    let view = EditTarget {
        kind: RelationKind::View,
        ..people()
    };
    assert_eq!(
        Mapping::new(&columns, Some(view)),
        Err(NotEditable::NotATable {
            table: "public.people".into(),
            kind: RelationKind::View
        })
    );
    let keyless = EditTarget {
        keys: vec![UniqueKey {
            name: "people_nick_key".into(),
            primary: false,
            columns: vec![6],
        }],
        ..people()
    };
    assert_eq!(
        Mapping::new(&columns, Some(keyless)),
        Err(NotEditable::NoKey {
            table: "public.people".into()
        })
    );
    let partitioned = EditTarget {
        kind: RelationKind::PartitionedTable,
        ..people()
    };
    assert!(Mapping::new(&columns, Some(partitioned)).is_ok());
    for kind in [
        RelationKind::MaterializedView,
        RelationKind::ForeignTable,
        RelationKind::Other,
    ] {
        assert!(!kind.is_table());
    }
}

#[test]
fn a_key_must_have_columns_that_exist() {
    let broken = EditTarget {
        keys: vec![
            UniqueKey {
                name: "empty".into(),
                primary: false,
                columns: vec![],
            },
            UniqueKey {
                name: "gone".into(),
                primary: false,
                columns: vec![42],
            },
        ],
        ..people()
    };
    assert!(matches!(
        Mapping::new(&[column("id", Some(1))], Some(broken)),
        Err(NotEditable::NoKey { .. })
    ));
}

#[test]
fn staged_values_equal_to_the_original_drop_the_change() {
    let tz = TimeZone::UTC;
    let mut edits = PendingEdits::default();
    assert!(edits.is_empty());
    let row = RowId::Fetched(3);
    let original = Value::Int4(7);
    assert!(edits.set(row, 0, NewValue::Text("8".into()), Some(&original), &tz));
    assert!(!edits.set(row, 0, NewValue::Text("8".into()), Some(&original), &tz));
    assert_eq!(edits.row_state(row), RowState::Edited);
    assert_eq!(edits.value(row, 0), Some(&NewValue::Text("8".into())));
    assert!(edits.set(row, 0, NewValue::Text("7".into()), Some(&original), &tz));
    assert_eq!(edits.row_state(row), RowState::Unchanged);
    assert!(edits.is_empty());
    assert!(!edits.set(row, 0, NewValue::Text("7".into()), Some(&original), &tz));

    // NULL is the same as NULL only.
    assert!(!edits.set(row, 1, NewValue::Null, Some(&Value::Null), &tz));
    assert!(edits.set(row, 1, NewValue::Null, Some(&original), &tz));
    assert!(edits.set(
        row,
        2,
        NewValue::Text(String::new()),
        Some(&Value::Null),
        &tz
    ));
    assert_eq!(edits.counts().updated, 1);
    assert!(edits.clear(row, 1));
    assert!(!edits.clear(row, 1));
    assert!(edits.clear(row, 2));
    assert!(edits.is_empty());
    assert!(!edits.clear(RowId::Fetched(9), 0));
}

#[test]
fn new_rows_take_values_and_go_away_when_deleted() {
    let tz = TimeZone::UTC;
    let mut edits = PendingEdits::default();
    let first = edits.add_row();
    let second = edits.add_row();
    let third = edits.add_row();
    assert_eq!((first, third), (RowId::New(0), RowId::New(2)));
    assert_eq!(edits.row_state(second), RowState::New);
    assert!(edits.set(second, 1, NewValue::Text("b".into()), None, &tz));
    assert!(edits.set(third, 1, NewValue::Text("c".into()), None, &tz));
    assert!(!edits.set(RowId::New(7), 1, NewValue::Null, None, &tz));
    assert_eq!(
        edits.counts(),
        EditCounts {
            updated: 0,
            inserted: 3,
            deleted: 0
        }
    );
    assert!(edits.delete([first, first]));
    assert_eq!(edits.new_row_count(), 2);
    // The rows after the removed one moved up.
    assert_eq!(
        edits.value(RowId::New(0), 1),
        Some(&NewValue::Text("b".into()))
    );
    assert!(edits.clear(RowId::New(0), 1));
    assert!(!edits.clear(RowId::New(0), 1));
    assert!(!edits.clear(RowId::New(9), 1));
    assert!(edits.discard([RowId::New(1)]));
    assert!(!edits.discard([RowId::New(5)]));
    assert_eq!(edits.new_rows().count(), 1);
}

#[test]
fn deleting_a_row_drops_its_new_values_and_discarding_restores_it() {
    let tz = TimeZone::UTC;
    let mut edits = PendingEdits::default();
    let row = RowId::Fetched(0);
    edits.set(row, 0, NewValue::Null, Some(&Value::Int4(1)), &tz);
    assert!(edits.delete([row, RowId::Fetched(4)]));
    assert!(!edits.delete([row]));
    assert_eq!(edits.row_state(row), RowState::Deleted);
    assert_eq!(edits.value(row, 0), None);
    assert!(
        !edits.set(row, 0, NewValue::Null, Some(&Value::Int4(1)), &tz),
        "deleted rows can't be edited"
    );
    assert_eq!(edits.deleted().collect::<Vec<_>>(), [0, 4]);
    assert_eq!(edits.counts().total(), 2);
    assert!(edits.discard([row]));
    assert!(!edits.discard([row]));
    assert_eq!(edits.row_state(row), RowState::Unchanged);
    edits.set(RowId::Fetched(2), 1, NewValue::Null, None, &tz);
    assert_eq!(edits.updates().count(), 1);
    edits.add_row();
    edits.discard_all();
    assert!(edits.is_empty());
}

proptest! {
    /// Whatever is staged, a value equal to the original never stays staged, and discarding
    /// every row leaves nothing.
    #[test]
    fn staging_never_keeps_unchanged_values(
        steps in proptest::collection::vec((0usize..4, 0usize..3, proptest::option::of(0i32..3)), 0..40)
    ) {
        let tz = TimeZone::UTC;
        let original = |row: usize, column: usize| Value::Int4((row + column) as i32 % 3);
        let mut edits = PendingEdits::default();
        for (row, column, value) in steps {
            let value = value.map_or(NewValue::Null, |v| NewValue::Text(v.to_string()));
            edits.set(RowId::Fetched(row), column, value, Some(&original(row, column)), &tz);
        }
        for (row, cells) in edits.updates() {
            for (column, value) in cells {
                prop_assert!(!value.is_same_as(&original(row, *column), &tz));
            }
            prop_assert!(!cells.is_empty());
        }
        edits.discard((0..4).map(RowId::Fetched));
        prop_assert!(edits.is_empty());
    }
}
