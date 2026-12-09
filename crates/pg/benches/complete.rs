//! Completion on every keystroke, against a catalog of 10,000 tables: it must fit in a frame
//! (16 ms) with room to spare. Run with `cargo bench -p sextant-pg --bench complete`.

#![allow(missing_docs)]

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use sextant_core::schema::{
    Column, Function, FunctionKind, ObjectId, Oid, Persistence, Schema, Table, TableKind,
    Volatility,
};
use sextant_pg::complete::{SchemaIndex, SchemaObjects, complete};

const TABLES: u32 = 10_000;
const PUBLIC: u32 = 2200;
const CATALOG: u32 = 11;

fn schema(oid: u32, name: &str) -> Schema {
    Schema {
        id: ObjectId::new(oid, name),
        owner: "app".into(),
        is_system: oid == CATALOG,
        comment: None,
    }
}

fn table(oid: u32, name: String) -> Table {
    Table {
        id: ObjectId::new(oid, name),
        schema: Oid(PUBLIC),
        kind: TableKind::Ordinary,
        persistence: Persistence::Permanent,
        is_partition: false,
        estimated_rows: None,
        owner: "app".into(),
        comment: None,
    }
}

fn function(oid: u32, name: String) -> Function {
    Function {
        id: ObjectId::new(oid, name),
        schema: Oid(CATALOG),
        kind: FunctionKind::Function,
        arguments: String::new(),
        result: Some("integer".into()),
        language: "internal".into(),
        volatility: Volatility::Immutable,
        security_definer: false,
        owner: "postgres".into(),
        comment: None,
    }
}

fn column(position: i16, name: String) -> Column {
    Column {
        position,
        name,
        data_type: "integer".into(),
        type_oid: Oid(23),
        nullable: true,
        default: None,
        identity: None,
        generated: None,
        collation: None,
        comment: None,
    }
}

/// 10,000 tables named like a real application's, 3,000 built-in functions, and the columns of
/// the tables the benchmarks query.
fn index() -> SchemaIndex {
    let words = [
        "order", "customer", "invoice", "product", "audit", "event", "user",
    ];
    let tables: Vec<Table> = (0..TABLES)
        .map(|i| {
            let word = words[i as usize % words.len()];
            table(100_000 + i, format!("{word}_{i:05}_details"))
        })
        .collect();
    let functions: Vec<Function> = (0..3000)
        .map(|i| function(10_000 + i, format!("fn_{i:04}")))
        .collect();
    let mut index = SchemaIndex::new(vec!["public".into()]);
    index.set_schemas(&[schema(CATALOG, "pg_catalog"), schema(PUBLIC, "public")]);
    index.set_objects(Oid(PUBLIC), SchemaObjects::new(&tables, &[], &[], &[]));
    index.set_objects(Oid(CATALOG), SchemaObjects::new(&[], &[], &[], &functions));
    for oid in [100_000, 104_242] {
        let columns: Vec<Column> = (1..=40).map(|n| column(n, format!("column_{n}"))).collect();
        index.set_columns(Oid(oid), &columns);
    }
    index
}

fn bench(c: &mut Criterion) {
    let index = index();
    let mut group = c.benchmark_group("complete");
    let cases = [
        ("every_table", "SELECT * FROM "),
        ("table_prefix", "SELECT * FROM inv"),
        ("table_fuzzy", "SELECT * FROM cu42d"),
        (
            "alias_columns",
            "SELECT o.col FROM order_00000_details o JOIN audit_04242_details a ON a.",
        ),
        (
            "where_columns",
            "SELECT * FROM order_00000_details o JOIN audit_04242_details a ON true WHERE co",
        ),
        (
            "functions_and_keywords",
            "SELECT * FROM order_00000_details WHERE f",
        ),
    ];
    for (name, text) in cases {
        group.bench_function(name, |b| {
            b.iter(|| black_box(complete(&index, black_box(text), text.len(), 100)));
        });
    }
    // The cursor at the end of a 10,000-line script: the whole text is lexed.
    let mut script = "SELECT id, name FROM order_00000_details WHERE id = 1;\n".repeat(10_000);
    script.push_str("SELECT o.col FROM order_00000_details o WHERE o.");
    group.bench_function("long_script", |b| {
        b.iter(|| black_box(complete(&index, black_box(&script), script.len(), 100)));
    });
    group.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
