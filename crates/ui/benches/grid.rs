//! Drawing the results grid over a million rows: one frame after the cursor jumps a page, as
//! when the user scrolls with the keyboard. Run with
//! `cargo bench -p sextant-ui --bench grid`.
//!
//! The frame runs on gpui's headless test platform, which lays out and paints elements but
//! shapes text with a stand-in and draws nothing, so the times cover the grid's own work and
//! the element tree, not glyph rasterization or the GPU.

#![allow(missing_docs, clippy::unwrap_used)]

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};
use sextant_core::query::Column;
use sextant_core::value::{TimeZone, Value};
use sextant_pg::{Event, Outcome};
use sextant_ui::results::{Motion, ResultsPanel, ScriptEvents};

const ROWS: usize = 1_000_000;
const BATCH: usize = 1_000;

/// A finished query whose events are all ready.
struct Ready(std::vec::IntoIter<Event>);

impl ScriptEvents for Ready {
    fn next(&mut self) -> Pin<Box<dyn Future<Output = Option<Event>> + '_>> {
        let event = self.0.next();
        Box::pin(async move { event })
    }

    fn canceler(&self) -> Box<dyn Fn()> {
        Box::new(|| {})
    }
}

fn events() -> Vec<Event> {
    let columns: Arc<[Column]> = ["id", "name", "amount", "note"]
        .iter()
        .zip(["int8", "text", "float8", "text"])
        .map(|(name, type_name)| Column {
            name: (*name).into(),
            type_oid: 0,
            type_name: type_name.into(),
            table_oid: None,
            column_id: None,
            enum_labels: None,
        })
        .collect();
    let mut events = vec![
        Event::Started { statement: 0 },
        Event::Columns {
            statement: 0,
            columns,
        },
    ];
    for batch in 0..ROWS / BATCH {
        let rows = (batch * BATCH..(batch + 1) * BATCH)
            .map(|id| {
                vec![
                    Value::Int8(id as i64),
                    Value::Text(format!("customer {id}")),
                    Value::Float8(id as f64 / 3.0),
                    if id.is_multiple_of(4) {
                        Value::Null
                    } else {
                        Value::Text("a note".into())
                    },
                ]
            })
            .collect();
        events.push(Event::Rows { statement: 0, rows });
    }
    events.push(Event::Ended(Outcome::Completed));
    events
}

fn frame(c: &mut Criterion) {
    let mut cx = TestAppContext::single();
    cx.update(sextant_ui::init);
    let window = cx.add_window(ResultsPanel::new);
    let panel = window.root(&mut cx).unwrap();
    window
        .update(&mut cx, |panel, window, cx| {
            panel.set_fetch_limit(ROWS);
            panel.show(Ready(events().into_iter()), TimeZone::UTC, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        panel.read_with(&cx, |panel, cx| panel
            .read_active(cx, |grid| grid.set().fetched())),
        Some(ROWS)
    );

    let mut group = c.benchmark_group("results/grid");
    group.bench_function("page down and draw a frame of 1M rows", |b| {
        b.iter(|| {
            let panel = panel.clone();
            cx.update_window(window.into(), |_, window, cx| {
                panel.update(cx, |panel, cx| {
                    panel.move_cursor(Motion::PageDown(0), false, cx)
                });
                window.render_frame(cx);
            })
            .unwrap();
        });
    });
    group.bench_function("jump to the end and draw a frame of 1M rows", |b| {
        let mut down = true;
        b.iter(|| {
            let motion = if down { Motion::Bottom } else { Motion::Top };
            down = !down;
            let panel = panel.clone();
            cx.update_window(window.into(), |_, window, cx| {
                panel.update(cx, |panel, cx| panel.move_cursor(motion, false, cx));
                window.render_frame(cx);
            })
            .unwrap();
        });
    });
    group.finish();
}

criterion_group!(benches, frame);
criterion_main!(benches);
