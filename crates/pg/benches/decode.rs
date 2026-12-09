//! Row decoding and cell rendering: the hot path between the server and the results grid.
//!
//! Decodes a typical result of mixed column types, from the binary format the driver uses and
//! from the text format, and renders the decoded values for display. Run with
//! `cargo bench -p sextant-pg --bench decode`.

#![allow(missing_docs, clippy::unwrap_used)]

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use sextant_core::value::{DisplayContext, TimeZone, Value};
use sextant_pg::{Decoder, Format};
use tokio_postgres::types::Type;

const ROWS: usize = 1_000;

/// One column of the benchmark result: its type, and a value in each format.
struct Column {
    ty: Type,
    binary: Vec<u8>,
    text: &'static str,
}

fn columns() -> Vec<Column> {
    let numeric = {
        // 12345.67: two base-10000 digits before the point, one after, scale 2.
        let mut raw = Vec::new();
        for part in [3_i16, 1, 0, 2, 1, 2345, 6700] {
            raw.extend(part.to_be_bytes());
        }
        raw
    };
    let mut array = Vec::new();
    for part in [1_i32, 0, 23, 3, 1] {
        array.extend(part.to_be_bytes());
    }
    for element in [1_i32, 2, 3] {
        array.extend(4_i32.to_be_bytes());
        array.extend(element.to_be_bytes());
    }
    vec![
        Column {
            ty: Type::INT4,
            binary: 42_i32.to_be_bytes().to_vec(),
            text: "42",
        },
        Column {
            ty: Type::INT8,
            binary: 9_000_000_000_i64.to_be_bytes().to_vec(),
            text: "9000000000",
        },
        Column {
            ty: Type::NUMERIC,
            binary: numeric,
            text: "12345.67",
        },
        Column {
            ty: Type::TEXT,
            binary: b"a customer name".to_vec(),
            text: "a customer name",
        },
        Column {
            ty: Type::TIMESTAMPTZ,
            binary: 757_382_400_123_456_i64.to_be_bytes().to_vec(),
            text: "2024-01-01 00:00:00.123456+00",
        },
        Column {
            ty: Type::UUID,
            binary: (0..16).collect(),
            text: "00010203-0405-0607-0809-0a0b0c0d0e0f",
        },
        Column {
            ty: Type::JSONB,
            binary: b"\x01{\"id\": 1, \"tags\": [\"a\", \"b\"]}".to_vec(),
            text: "{\"id\": 1, \"tags\": [\"a\", \"b\"]}",
        },
        Column {
            ty: Type::INT4_ARRAY,
            binary: array,
            text: "{1,2,3}",
        },
    ]
}

fn decode(c: &mut Criterion) {
    let columns = columns();
    let decoders: Vec<Decoder> = columns.iter().map(|c| Decoder::new(&c.ty)).collect();
    let cells = (ROWS * columns.len()) as u64;

    let mut group = c.benchmark_group("decode");
    group.throughput(Throughput::Elements(cells));
    group.bench_function("binary", |b| {
        b.iter(|| {
            for _ in 0..ROWS {
                for (decoder, column) in decoders.iter().zip(&columns) {
                    black_box(decoder.decode(Format::Binary, Some(black_box(&column.binary))));
                }
            }
        });
    });
    group.bench_function("text", |b| {
        b.iter(|| {
            for _ in 0..ROWS {
                for (decoder, column) in decoders.iter().zip(&columns) {
                    black_box(decoder.decode_text(Some(black_box(column.text))));
                }
            }
        });
    });
    group.throughput(Throughput::Elements(columns.len() as u64));
    group.bench_function("new_decoders", |b| {
        b.iter(|| {
            for column in &columns {
                black_box(Decoder::new(black_box(&column.ty)));
            }
        });
    });
    group.finish();
}

fn render(c: &mut Criterion) {
    let columns = columns();
    let values: Vec<Value> = columns
        .iter()
        .map(|c| Decoder::new(&c.ty).decode(Format::Binary, Some(&c.binary)))
        .collect();
    let context = DisplayContext::new(TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").unwrap());

    let mut group = c.benchmark_group("render");
    group.throughput(Throughput::Elements((ROWS * values.len()) as u64));
    group.bench_function("display", |b| {
        b.iter(|| {
            for _ in 0..ROWS {
                for value in &values {
                    black_box(black_box(value).display(&context));
                }
            }
        });
    });
    let huge = Value::Bytea(vec![0xab; 16 * 1024 * 1024]);
    group.throughput(Throughput::Elements(1));
    group.bench_function("display_16_mib_bytea", |b| {
        b.iter(|| black_box(black_box(&huge).display(&context)));
    });
    group.finish();
}

criterion_group!(benches, decode, render);
criterion_main!(benches);
