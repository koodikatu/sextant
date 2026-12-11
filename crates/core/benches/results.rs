//! The results grid's data pipeline on a million rows: storing batches as they stream in,
//! formatting the cells of one screen, sorting and filtering the fetched rows, and copying a
//! selection. Run with `cargo bench -p sextant-core --bench results`.
//!
//! Drawing one frame of the grid costs one "viewport" iteration plus layout and painting;
//! sorting, filtering and copying run in the background and must only stay fast enough not to
//! keep the user waiting.

#![allow(missing_docs, clippy::unwrap_used)]

use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use sextant_core::query::{Column, Row};
use sextant_core::results::{
    CopyFormat, RowBuffer, RowFilter, SortDirection, SortKey, copy_text, order_rows,
};
use sextant_core::value::{DisplayContext, TimeZone, Value};

const ROWS: usize = 1_000_000;
/// The query engine's batch size.
const BATCH: usize = 1_000;
/// Rows and columns of a screenful of grid.
const SCREEN_ROWS: usize = 50;
const SCREEN_COLUMNS: usize = 6;

fn columns() -> Arc<[Column]> {
    ["id", "name", "score", "active", "note", "parent"]
        .iter()
        .zip(["int8", "text", "float8", "bool", "text", "int4"])
        .map(|(name, type_name)| Column {
            name: (*name).into(),
            type_oid: 0,
            type_name: type_name.into(),
            table_oid: None,
            column_id: None,
            enum_labels: None,
        })
        .collect()
}

/// A row of mixed types, with some NULLs and some long text, the way real tables look.
fn row(id: usize) -> Row {
    // A cheap scramble, so sorting has work to do.
    let key = (id.wrapping_mul(2_654_435_761)) % ROWS;
    vec![
        Value::Int8(id as i64),
        Value::Text(format!("customer {key:07}")),
        Value::Float8(key as f64 / 7.0),
        Value::Bool(id.is_multiple_of(2)),
        if id.is_multiple_of(5) {
            Value::Null
        } else {
            Value::Text("a longer note that runs past the width of its column ".repeat(3))
        },
        if id.is_multiple_of(3) {
            Value::Null
        } else {
            Value::Int4((key % 1000) as i32)
        },
    ]
}

fn batches() -> Vec<Vec<Row>> {
    (0..ROWS / BATCH)
        .map(|batch| (batch * BATCH..(batch + 1) * BATCH).map(row).collect())
        .collect()
}

fn filled() -> RowBuffer {
    let mut buffer = RowBuffer::new(columns());
    for batch in batches() {
        buffer.push(batch);
    }
    buffer
}

fn streaming(c: &mut Criterion) {
    let mut group = c.benchmark_group("results/stream");
    group.sample_size(10);
    group.throughput(Throughput::Elements(ROWS as u64));
    group.bench_function("push 1M rows in batches", |b| {
        b.iter_batched(
            batches,
            |batches| {
                let mut buffer = RowBuffer::new(columns());
                for batch in batches {
                    buffer.push(batch);
                }
                buffer
            },
            BatchSize::LargeInput,
        );
    });
    group.finish();
}

fn viewport(c: &mut Criterion) {
    let buffer = filled();
    let display = DisplayContext::new(TimeZone::UTC).with_max_chars(256);
    let mut group = c.benchmark_group("results/viewport");
    group.throughput(Throughput::Elements((SCREEN_ROWS * SCREEN_COLUMNS) as u64));
    // A screen anywhere in the result, as when the user drags the scrollbar.
    let mut top = 0usize;
    group.bench_function("format one screen of 1M rows", |b| {
        b.iter(|| {
            top = (top + 104_729) % (ROWS - SCREEN_ROWS);
            let mut chars = 0;
            for row in top..top + SCREEN_ROWS {
                for column in 0..SCREEN_COLUMNS {
                    let value = buffer.value(row, column).unwrap();
                    chars += value.display(&display).text.len();
                }
            }
            black_box(chars)
        });
    });
    group.finish();
}

fn ordering(c: &mut Criterion) {
    let buffer = filled();
    let abandoned = AtomicBool::new(false);
    let mut group = c.benchmark_group("results/order");
    group.sample_size(10);
    group.throughput(Throughput::Elements(ROWS as u64));
    for (name, column) in [
        ("sort 1M rows by int4", 5),
        ("sort 1M rows by text", 1),
        ("sort 1M rows by float8", 2),
    ] {
        let sort = SortKey {
            column,
            direction: SortDirection::Descending,
        };
        group.bench_function(name, |b| {
            b.iter(|| order_rows(&buffer, Some(sort), None, &TimeZone::UTC, &abandoned).unwrap());
        });
    }
    let filter = RowFilter::new("customer 00042").unwrap();
    group.bench_function("filter 1M rows", |b| {
        b.iter(|| order_rows(&buffer, None, Some(&filter), &TimeZone::UTC, &abandoned).unwrap());
    });
    group.finish();
}

fn copying(c: &mut Criterion) {
    let buffer = filled();
    let names: Vec<&str> = buffer.columns().iter().map(|c| c.name.as_str()).collect();
    let mut group = c.benchmark_group("results/copy");
    group.sample_size(10);
    const COPIED: usize = 100_000;
    group.throughput(Throughput::Elements(COPIED as u64));
    for (name, format) in [
        ("copy 100k rows as TSV", CopyFormat::Tsv),
        ("copy 100k rows as JSON", CopyFormat::Json),
    ] {
        group.bench_function(name, |b| {
            b.iter(|| {
                let rows = buffer.rows().take(COPIED).map(|row| row.values());
                copy_text(format, &names, rows, &TimeZone::UTC)
            });
        });
    }
    group.finish();
}

criterion_group!(benches, streaming, viewport, ordering, copying);
criterion_main!(benches);
