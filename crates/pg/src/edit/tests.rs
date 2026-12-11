use std::sync::Arc;

use sextant_core::edit::{EditTarget, RelationKind, UniqueKey};
use sextant_core::query::Column;
use sextant_core::schema::{Column as TableColumn, Generated, GeneratedKind, Oid};
use sextant_core::value::Value;

use super::*;

const TABLE: u32 = 24_601;

fn table_column(position: i16, name: &str, nullable: bool) -> TableColumn {
    TableColumn {
        position,
        name: name.into(),
        data_type: "text".into(),
        type_oid: Oid(25),
        nullable,
        default: None,
        identity: None,
        generated: None,
        collation: None,
        comment: None,
    }
}

/// `"Shop"."order" ("region" text, "id" int, "user" text, tags text[], doc jsonb, paid
/// timestamptz, blob bytea, total numeric, twice int GENERATED, PRIMARY KEY (region, id))`.
fn target() -> EditTarget {
    let mut twice = table_column(9, "twice", true);
    twice.generated = Some(Generated {
        kind: GeneratedKind::Stored,
        expression: "id * 2".into(),
    });
    EditTarget {
        oid: Oid(TABLE),
        schema: "Shop".into(),
        name: "order".into(),
        kind: RelationKind::Table,
        columns: vec![
            table_column(1, "region", false),
            table_column(2, "id", false),
            table_column(3, "user", true),
            table_column(4, "tags", true),
            table_column(5, "doc", true),
            table_column(6, "paid", true),
            table_column(7, "blob", true),
            table_column(8, "total", true),
            twice,
        ],
        keys: vec![UniqueKey {
            name: "order_pkey".into(),
            primary: true,
            columns: vec![1, 2],
        }],
    }
}

fn result_columns() -> Arc<[Column]> {
    let names = [
        "id", "region", "user", "tags", "doc", "paid", "blob", "total", "twice",
    ];
    let positions = [2, 1, 3, 4, 5, 6, 7, 8, 9];
    let mut columns: Vec<Column> = names
        .iter()
        .zip(positions)
        .map(|(name, position)| Column {
            name: (*name).into(),
            type_oid: 25,
            type_name: "text".into(),
            table_oid: Some(TABLE),
            column_id: Some(position),
            enum_labels: None,
        })
        .collect();
    columns.push(Column {
        name: "computed".into(),
        type_oid: 23,
        type_name: "int4".into(),
        table_oid: None,
        column_id: None,
        enum_labels: None,
    });
    columns.into()
}

fn keywords() -> Keywords {
    Keywords::new(["order", "user", "select"])
}

fn rows() -> RowBuffer {
    let mut rows = RowBuffer::new(result_columns());
    let row = |id: i32, region: &str| {
        vec![
            Value::Int4(id),
            Value::Text(region.into()),
            Value::Text("o'brien".into()),
            Value::Null,
            Value::Jsonb(r#"{"a": 1}"#.into()),
            Value::TimestampTz("2024-01-02 03:04:05.678901+00".parse().unwrap()),
            Value::Bytea(vec![0xde, 0xad]),
            Value::Numeric("12.50".parse().unwrap()),
            Value::Int4(id * 2),
            Value::Int4(1),
        ]
    };
    rows.push(vec![row(1, "north"), row(2, "south's"), row(3, "east")]);
    rows
}

fn mapping() -> Mapping {
    Mapping::new(&result_columns(), Some(target())).unwrap()
}

fn text(value: &str) -> NewValue {
    NewValue::Text(value.into())
}

fn plan(edits: &PendingEdits) -> EditPlan {
    EditPlan::new(&mapping(), &rows(), edits, &keywords(), &TimeZone::UTC)
}

fn script(plan: &EditPlan) -> String {
    plan.statements()
        .iter()
        .map(|statement| {
            format!(
                "-- {:?} {:?}\n{}",
                statement.kind,
                statement.row,
                statement.display()
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[test]
fn every_kind_of_change_becomes_parameterized_sql_keyed_by_the_primary_key() {
    let tz = TimeZone::UTC;
    let mut edits = PendingEdits::default();
    let rows = rows();
    let original = |row: usize, column: usize| rows.value(row, column).cloned();
    // Row 1: new text with a quote, an array, JSON, NULL and a new key value.
    for (column, value) in [
        (2, text("d'arcy")),
        (3, text(r#"{"a b",NULL,c}"#)),
        (4, text(r#"{"b": [true, null]}"#)),
        (7, NewValue::Null),
        (1, text("west")),
        // Generated and computed columns can't be given values; they are left out.
        (8, text("99")),
        (9, text("5")),
    ] {
        edits.set(
            RowId::Fetched(0),
            column,
            value,
            original(0, column).as_ref(),
            &tz,
        );
    }
    // Row 2 is deleted, row 3 is unchanged.
    edits.delete([RowId::Fetched(1)]);
    // A new row with some values, and one with only defaults.
    let new = edits.add_row();
    edits.set(new, 0, text("4"), None, &tz);
    edits.set(new, 1, text("north"), None, &tz);
    edits.set(new, 6, text(r"\xbeef"), None, &tz);
    edits.set(new, 5, NewValue::Null, None, &tz);
    edits.add_row();

    let plan = plan(&edits);
    assert_eq!(plan.returning(), [0, 1, 2, 3, 4, 5, 6, 7, 8]);
    let kinds: Vec<ChangeKind> = plan.statements().iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        [
            ChangeKind::Delete,
            ChangeKind::Update,
            ChangeKind::Insert,
            ChangeKind::Insert
        ],
        "deletes first, so a new row can reuse a deleted key"
    );
    insta::assert_snapshot!(script(&plan));
}

#[test]
fn key_values_are_sent_in_their_text_form() {
    let mut edits = PendingEdits::default();
    edits.delete([RowId::Fetched(2)]);
    let plan = plan(&edits);
    let [statement] = plan.statements() else {
        panic!("one statement");
    };
    assert_eq!(
        statement.sql,
        r#"DELETE FROM "Shop"."order" WHERE region = $1 AND id = $2"#
    );
    assert_eq!(
        statement.params,
        [Some("east".to_owned()), Some("3".to_owned())]
    );
}

#[test]
fn rows_without_editable_changes_or_that_are_gone_are_left_out() {
    let tz = TimeZone::UTC;
    let mut edits = PendingEdits::default();
    assert!(plan(&edits).is_empty());
    // Only a generated column.
    edits.set(RowId::Fetched(0), 8, text("1"), None, &tz);
    // A row past the end of the result.
    edits.set(RowId::Fetched(10), 2, text("x"), None, &tz);
    edits.delete([RowId::Fetched(11)]);
    assert!(plan(&edits).is_empty());
}

#[test]
fn a_key_value_that_is_null_is_sent_as_null() {
    // Not possible with a NOT NULL key, but a result can still hold a NULL there (an outer
    // query); the statement then finds no row, and applying fails on it.
    let mut rows = RowBuffer::new(result_columns());
    rows.push(vec![vec![Value::Null, Value::Text("north".into())]]);
    let mut edits = PendingEdits::default();
    edits.delete([RowId::Fetched(0)]);
    let plan = EditPlan::new(&mapping(), &rows, &edits, &keywords(), &TimeZone::UTC);
    assert_eq!(
        plan.statements()[0].params,
        [Some("north".to_owned()), None]
    );
    assert_eq!(
        plan.statements()[0].display(),
        "DELETE FROM \"Shop\".\"order\" WHERE region = $1 AND id = $2;\n-- $1 = 'north'\n-- $2 = NULL"
    );
}

#[test]
fn text_parameters_are_written_as_they_are_and_null_as_null() {
    let mut out = BytesMut::new();
    let param = TextParam(Some("{1,2}"));
    assert!(matches!(
        param.to_sql(&Type::INT4_ARRAY, &mut out),
        Ok(IsNull::No)
    ));
    assert_eq!(&out[..], b"{1,2}");
    assert!(matches!(
        TextParam(None).to_sql(&Type::JSONB, &mut out),
        Ok(IsNull::Yes)
    ));
    assert!(TextParam::accepts(&Type::BYTEA));
    assert!(matches!(param.encode_format(&Type::INT4), Format::Text));
    assert!(param.to_sql_checked(&Type::POINT, &mut out).is_ok());
}

#[test]
fn interruptions_fail_no_statement() {
    assert_eq!(
        interrupted(Interruption::Canceled),
        EditFailure {
            statement: None,
            error: EditError::Query(QueryError::Canceled)
        }
    );
    assert_eq!(
        interrupted(Interruption::RuntimeStopped).error,
        EditError::Query(QueryError::RuntimeStopped)
    );
    assert_eq!(
        EditError::RowNotFound.to_string(),
        "the row no longer exists"
    );
}
