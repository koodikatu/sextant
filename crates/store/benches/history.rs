//! Searching a query history of 100,000 entries, as the history views do on every keystroke.
//! Run with `cargo bench -p sextant-store --bench history`.
//!
//! The acceptance criterion is that searching 100,000 entries feels instant: each search must
//! stay well under 100 ms, and the common ones (recent entries, a word most entries contain)
//! under a frame.

#![allow(missing_docs, clippy::unwrap_used)]

use std::time::{Duration, UNIX_EPOCH};

use criterion::{Criterion, criterion_group, criterion_main};
use sextant_core::connection::ProfileId;
use sextant_store::queries::{HistoryFilter, NewEntry, QueryStore, Status};

const ENTRIES: u64 = 100_000;
/// As many as the history views show at once.
const SHOWN: usize = 200;

const TABLES: [&str; 8] = [
    "orders",
    "customers",
    "invoices",
    "products",
    "shipments",
    "payments",
    "accounts",
    "audit_log",
];

/// A history of [`ENTRIES`] statements of a few hundred bytes each, on four connections, one
/// minute apart.
fn store() -> QueryStore {
    let mut store = QueryStore::open_in_memory().unwrap();
    for i in 0..ENTRIES {
        let table = TABLES[(i % TABLES.len() as u64) as usize];
        let sql = format!(
            "SELECT o.id, o.created_at, o.total, c.name, c.email\n  FROM {table} o\n  JOIN customers c ON c.id = o.customer_id\n WHERE o.created_at > now() - interval '{i} days'\n   AND o.status IN ('open', 'paid', 'shipped')\n ORDER BY o.created_at DESC\n LIMIT {}",
            i % 1000
        );
        let status = match i % 20 {
            0 => Status::Failed,
            1 => Status::Canceled,
            _ => Status::Succeeded,
        };
        store
            .record(&NewEntry {
                connection: ProfileId::new(format!("connection-{}", i % 4)),
                sql,
                executed_at: UNIX_EPOCH + Duration::from_secs(1_800_000_000 + i * 60),
                duration: Duration::from_millis(i % 500),
                rows: Some(i % 1000),
                status,
                error: None,
            })
            .unwrap();
    }
    store
}

fn search(c: &mut Criterion) {
    let store = store();
    c.bench_function("history/connections", |b| {
        b.iter(|| store.history_connections().unwrap())
    });
    let mut search = |name: &str, filter: HistoryFilter| {
        c.bench_function(name, |b| {
            b.iter(|| store.search_history(&filter, SHOWN).unwrap())
        });
    };
    let text = |text: &str| HistoryFilter {
        text: text.to_owned(),
        ..HistoryFilter::default()
    };
    search("history/latest", HistoryFilter::default());
    search("history/common word", text("customers"));
    search("history/two words", text("invoices shipped"));
    search("history/rare word", text("'99999 days'"));
    search("history/no match", text("nothing_matches_this"));
    search(
        "history/connection and status",
        HistoryFilter {
            connection: Some(ProfileId::new("connection-2")),
            status: Some(Status::Failed),
            ..HistoryFilter::default()
        },
    );
    search(
        "history/last day",
        HistoryFilter {
            since: Some(UNIX_EPOCH + Duration::from_secs(1_800_000_000 + (ENTRIES - 1440) * 60)),
            text: String::from("payments"),
            ..HistoryFilter::default()
        },
    );
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(20).measurement_time(Duration::from_secs(3));
    targets = search
}
criterion_main!(benches);
