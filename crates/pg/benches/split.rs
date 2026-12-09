//! Splitting scripts into statements: runs whenever the user runs a script, and on scripts as
//! large as a `pg_dump` file. Run with `cargo bench -p sextant-pg --bench split`.

#![allow(missing_docs)]

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use sextant_pg::sql::Script;

/// A script like a `pg_dump` file: DDL, functions with dollar-quoted bodies, comments, strings
/// and `COPY` blocks.
fn dump(tables: usize, rows: usize) -> String {
    let mut script = String::new();
    for t in 0..tables {
        script.push_str(&format!(
            "--\n-- Name: t{t}; Type: TABLE\n--\n\n\
             CREATE TABLE public.t{t} (\n    id integer NOT NULL,\n    note text DEFAULT 'a;b'::text,\n    \"Odd; name\" jsonb\n);\n\n\
             CREATE FUNCTION public.f{t}() RETURNS trigger LANGUAGE plpgsql AS $$\n\
             BEGIN\n  NEW.note := E'it\\'s; fine';\n  RETURN NEW;\nEND;\n$$;\n\n\
             COPY public.t{t} (id, note, \"Odd; name\") FROM stdin;\n"
        ));
        for r in 0..rows {
            script.push_str(&format!(
                "{r}\tnote {r}; with a semicolon\t{{\"k\": {r}}}\n"
            ));
        }
        script.push_str("\\.\n\n");
    }
    script
}

fn split(c: &mut Criterion) {
    let mut group = c.benchmark_group("split");
    let script = dump(200, 500);
    group.throughput(Throughput::Bytes(script.len() as u64));
    group.bench_function("dump", |b| {
        b.iter(|| black_box(Script::new(black_box(script.as_str()))));
    });
    let editor = "SELECT id, name FROM users WHERE id = 1; -- check\n".repeat(200);
    group.throughput(Throughput::Bytes(editor.len() as u64));
    group.bench_function("editor", |b| {
        b.iter(|| black_box(Script::new(black_box(editor.as_str()))));
    });
    group.finish();
}

criterion_group!(benches, split);
criterion_main!(benches);
