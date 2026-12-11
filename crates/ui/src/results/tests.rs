//! UI tests of the results panel, driven through the keyboard and the mouse in a headless
//! main window. A scripted event source stands in for a running query; the PostgreSQL
//! integration test (`tests/pg_results.rs`) drives the same panel from a real server.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll, Waker};
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};
use sextant_core::query::{Column, Row};
use sextant_core::value::{TimeZone, Value};
use sextant_pg::{Completion, Event, Failure, Outcome, QueryError};

use super::grid::{cell_id, row_id};
use super::*;
use crate::workspace::{Area, Workspace};

mod export;
mod scrollbars;

/// What the scripted query has sent and been asked.
#[derive(Default)]
struct Feed {
    events: VecDeque<Event>,
    /// No more events come once the queue is empty.
    closed: bool,
    canceled: bool,
    waker: Option<Waker>,
}

/// A query whose events the test sends one at a time.
#[derive(Clone, Default)]
struct Script(Rc<RefCell<Feed>>);

impl Script {
    fn send(&self, event: Event) {
        let mut feed = self.0.borrow_mut();
        if matches!(event, Event::Ended(_)) {
            feed.closed = true;
        }
        feed.events.push_back(event);
        if let Some(waker) = feed.waker.take() {
            waker.wake();
        }
    }

    fn canceled(&self) -> bool {
        self.0.borrow().canceled
    }

    /// Events sent that the panel hasn't read.
    fn unread(&self) -> usize {
        self.0.borrow().events.len()
    }
}

struct NextEvent(Script);

impl Future for NextEvent {
    type Output = Option<Event>;

    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Event>> {
        let mut feed = (self.0).0.borrow_mut();
        if let Some(event) = feed.events.pop_front() {
            return Poll::Ready(Some(event));
        }
        if feed.closed {
            return Poll::Ready(None);
        }
        feed.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl ScriptEvents for Script {
    fn next(&mut self) -> Pin<Box<dyn Future<Output = Option<Event>> + '_>> {
        Box::pin(NextEvent(self.clone()))
    }

    fn canceler(&self) -> Box<dyn Fn()> {
        let feed = self.0.clone();
        Box::new(move || feed.borrow_mut().canceled = true)
    }
}

/// The text the open cell viewer shows, if it is open.
fn viewer_text(window: &mut gpui_kit::Window) -> Option<String> {
    window.try_find("results-viewer")?;
    window
        .within("results-viewer")
        .elements()
        .into_iter()
        .find_map(|element| element.value().map(String::from))
}

pub(crate) fn column(name: &str, type_name: &str) -> Column {
    Column {
        name: name.into(),
        type_oid: 0,
        type_name: type_name.into(),
        table_oid: None,
        column_id: None,
        enum_labels: None,
    }
}

/// Rows `first..first + count` of an `(id int4, name text)` result. Every third name is
/// `NULL`.
fn people(first: i32, count: i32) -> Vec<Row> {
    (first..first + count)
        .map(|id| {
            let name = if id % 3 == 0 {
                Value::Null
            } else {
                Value::Text(format!("person {id}"))
            };
            vec![Value::Int4(id), name]
        })
        .collect()
}

fn people_columns() -> Arc<[Column]> {
    vec![column("id", "int4"), column("name", "text")].into()
}

fn done(rows: u64, rows_affected: u64) -> Result<Completion, Failure> {
    Ok(Completion {
        rows,
        rows_affected,
        duration: Duration::from_millis(12),
    })
}

struct Harness {
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
    panel: Entity<ResultsPanel>,
}

impl Harness {
    /// How many notifications the window shows.
    fn notifications(&self, cx: &mut TestAppContext) -> usize {
        cx.update_window(self.window, |_, window, cx| {
            gpui_kit::component::WindowExt::notifications(window, cx).len()
        })
        .unwrap()
    }

    async fn open(cx: &mut TestAppContext) -> Self {
        cx.update(crate::init);
        let (window, workspace) = cx.update(crate::open_main_window).await.unwrap();
        let panel = workspace.read_with(cx, |workspace, _| workspace.results().clone());
        let harness = Harness {
            window,
            workspace,
            panel,
        };
        harness.render(cx);
        harness
    }

    fn render(&self, cx: &mut TestAppContext) {
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        cx.run_until_parked();
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        cx.simulate_keystrokes(self.window, keys);
        self.render(cx);
    }

    /// Shows `script` in the panel and moves focus to the results.
    fn show(&self, cx: &mut TestAppContext, script: &Script) {
        let panel = self.panel.clone();
        let script = script.clone();
        cx.update_window(self.window, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                panel.show(script, TimeZone::UTC, window, cx)
            });
        })
        .unwrap();
        self.press(cx, "secondary-3");
        assert_eq!(self.focused(cx), Some(Area::Results));
    }

    fn focused(&self, cx: &mut TestAppContext) -> Option<Area> {
        let workspace = self.workspace.clone();
        cx.update_window(self.window, |_, window, cx| {
            workspace.read(cx).focused_area(window, cx)
        })
        .unwrap()
    }

    fn panel<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&ResultsPanel, &gpui_kit::App) -> R,
    ) -> R {
        self.panel.read_with(cx, |panel, cx| f(panel, cx))
    }

    fn status(&self, cx: &mut TestAppContext) -> String {
        let status = self.panel(cx, |panel, cx| panel.status(cx).to_string());
        // The status line is drawn, and has the same text for assistive technology.
        let drawn = cx
            .update_window(self.window, |_, window, _| {
                window.find("results-status").label().map(String::from)
            })
            .unwrap();
        assert_eq!(drawn.as_deref(), Some(status.as_str()));
        status
    }

    fn cursor(&self, cx: &mut TestAppContext) -> Cell {
        self.panel(cx, |panel, cx| {
            panel.read_active(cx, |grid| grid.set().selection().cursor())
        })
        .unwrap()
    }

    fn fetched(&self, cx: &mut TestAppContext) -> usize {
        self.panel(cx, |panel, cx| {
            panel.read_active(cx, |grid| grid.set().fetched())
        })
        .unwrap_or(0)
    }

    /// The ids of the shown rows, in shown order.
    fn shown_ids(&self, cx: &mut TestAppContext) -> Vec<i32> {
        self.panel(cx, |panel, cx| {
            panel.read_active(cx, |grid| {
                let set = grid.set();
                (0..set.shown())
                    .filter_map(|row| match set.value(Cell::new(row, 0)) {
                        Some(Value::Int4(id)) => Some(*id),
                        _ => None,
                    })
                    .collect()
            })
        })
        .unwrap_or_default()
    }

    /// Whether the element `id` was drawn in the last frame.
    fn is_drawn(&self, cx: &mut TestAppContext, id: gpui_kit::ElementId) -> bool {
        cx.update_window(self.window, |_, window, _| {
            window.try_find(id).is_some_and(|element| element.visible())
        })
        .unwrap()
    }

    /// The text of a cell, which must be drawn.
    fn cell_text(&self, cx: &mut TestAppContext, cell: Cell) -> Option<String> {
        assert!(self.is_drawn(cx, cell_id(cell)), "{cell:?} is drawn");
        self.panel(cx, |panel, cx| {
            panel.read_active(cx, |grid| {
                grid.cell_text(cell, cx).map(|(text, _)| text.to_string())
            })
        })
        .flatten()
    }

    fn clipboard(&self, cx: &mut TestAppContext) -> Option<String> {
        cx.read_from_clipboard().and_then(|item| item.text())
    }

    /// Starts a one-statement script returning `rows` people, still running.
    fn stream_people(&self, cx: &mut TestAppContext, rows: i32) -> Script {
        let script = Script::default();
        self.show(cx, &script);
        script.send(Event::Started { statement: 0 });
        script.send(Event::Columns {
            statement: 0,
            columns: people_columns(),
        });
        script.send(Event::Rows {
            statement: 0,
            rows: people(1, rows),
        });
        self.render(cx);
        script
    }

    fn finish(&self, cx: &mut TestAppContext, script: &Script, rows: u64) {
        script.send(Event::Finished {
            statement: 0,
            result: done(rows, rows),
        });
        script.send(Event::Ended(Outcome::Completed));
        self.render(cx);
    }
}

#[gpui_kit::test]
async fn the_panel_says_where_results_will_show_before_a_query_runs(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    assert_eq!(ws.panel(cx, |panel, _| panel.result_count()), 0);
    assert_eq!(ws.status(cx), "");
    ws.press(cx, "secondary-3");
    assert_eq!(ws.focused(cx), Some(Area::Results));
    // Nothing to cancel: escape goes on to whatever else handles it, without effect here.
    ws.press(cx, "escape");
    assert!(!ws.panel(cx, |panel, _| panel.is_running()));
}

#[gpui_kit::test]
async fn rows_show_as_they_stream_in(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let script = Script::default();
    ws.show(cx, &script);
    assert_eq!(ws.status(cx), "Running…");

    script.send(Event::Started { statement: 0 });
    script.send(Event::Columns {
        statement: 0,
        columns: people_columns(),
    });
    script.send(Event::Rows {
        statement: 0,
        rows: people(1, 2),
    });
    ws.render(cx);
    assert_eq!(ws.status(cx), "2 rows so far…");
    assert_eq!(ws.fetched(cx), 2);

    script.send(Event::Rows {
        statement: 0,
        rows: people(3, 1),
    });
    ws.render(cx);
    assert_eq!(ws.status(cx), "3 rows so far…");
    // The rows are drawn, with their values, NULL, and row numbers.
    assert_eq!(
        ws.cell_text(cx, Cell::new(0, 1)).as_deref(),
        Some("person 1")
    );
    assert_eq!(ws.cell_text(cx, Cell::new(2, 1)).as_deref(), Some("NULL"));
    assert!(ws.is_drawn(cx, row_id(2)));
    assert!(
        !ws.is_drawn(cx, row_id(3)),
        "only rows that exist are drawn"
    );

    ws.finish(cx, &script, 3);
    assert_eq!(ws.status(cx), "3 rows in 12 ms");
    assert!(!ws.panel(cx, |panel, _| panel.is_running()));
    assert_eq!(
        ws.panel(cx, |panel, _| panel.outcome().cloned()),
        Some(Outcome::Completed)
    );
}

#[gpui_kit::test]
async fn the_keyboard_moves_the_cursor_and_extends_the_selection(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let script = ws.stream_people(cx, 50);
    ws.finish(cx, &script, 50);
    assert_eq!(ws.cursor(cx), Cell::new(0, 0));

    ws.press(cx, "down down right");
    assert_eq!(ws.cursor(cx), Cell::new(2, 1));
    ws.press(cx, "right");
    assert_eq!(
        ws.cursor(cx),
        Cell::new(2, 1),
        "the cursor stops at the last column"
    );
    ws.press(cx, "home");
    assert_eq!(ws.cursor(cx), Cell::new(2, 0));
    ws.press(cx, "end");
    assert_eq!(ws.cursor(cx), Cell::new(2, 1));
    ws.press(cx, "secondary-end");
    assert_eq!(ws.cursor(cx), Cell::new(49, 1));
    // The grid scrolls to keep the cursor in view.
    assert!(ws.is_drawn(cx, row_id(49)));
    assert!(!ws.is_drawn(cx, row_id(0)));
    ws.press(cx, "secondary-home");
    assert_eq!(ws.cursor(cx), Cell::new(0, 1));
    assert!(ws.is_drawn(cx, row_id(0)));
    ws.press(cx, "pagedown");
    let page = ws.cursor(cx).row;
    assert!(page > 1, "a page is more than a row: {page}");
    ws.press(cx, "pageup");
    assert_eq!(ws.cursor(cx), Cell::new(0, 1));

    ws.press(cx, "shift-down shift-down shift-left");
    let bounds = ws.panel(cx, |panel, cx| {
        panel.read_active(cx, |grid| grid.set().selection().bounds(50, 2))
    });
    assert_eq!(bounds, Some(Some((0..3, 0..2))));
    // Moving without shift collapses the range to the cursor.
    ws.press(cx, "up");
    let single = ws.panel(cx, |panel, cx| {
        panel.read_active(cx, |grid| grid.set().selection().is_single_cell())
    });
    assert_eq!(single, Some(true));
}

#[gpui_kit::test]
async fn copying_puts_the_selection_on_the_clipboard_in_each_format(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let script = ws.stream_people(cx, 3);
    ws.finish(cx, &script, 3);

    ws.press(cx, "right secondary-c");
    assert_eq!(ws.clipboard(cx).as_deref(), Some("person 1"));

    ws.press(cx, "shift-down shift-down shift-left secondary-c");
    assert_eq!(
        ws.clipboard(cx).as_deref(),
        Some("1\tperson 1\n2\tperson 2\n3\t")
    );
    ws.press(cx, "secondary-shift-c");
    assert_eq!(
        ws.clipboard(cx).as_deref(),
        Some("id\tname\n1\tperson 1\n2\tperson 2\n3\t")
    );
    ws.press(cx, "secondary-alt-c");
    assert_eq!(
        ws.clipboard(cx).as_deref(),
        Some("id,name\n1,person 1\n2,person 2\n3,")
    );
    ws.press(cx, "secondary-alt-v");
    assert_eq!(
        ws.clipboard(cx).as_deref(),
        Some("(1, 'person 1'),\n(2, 'person 2'),\n(3, NULL)")
    );

    // Whole rows, from shift-space, and everything, from select all.
    ws.press(cx, "secondary-home shift-space secondary-alt-j");
    assert_eq!(
        ws.clipboard(cx).as_deref(),
        Some("[\n  {\"id\": 1, \"name\": \"person 1\"}\n]")
    );
    ws.press(cx, "secondary-a secondary-c");
    assert_eq!(
        ws.clipboard(cx).as_deref(),
        Some("1\tperson 1\n2\tperson 2\n3\t")
    );
}

#[gpui_kit::test]
async fn fetching_pauses_at_the_limit_until_more_rows_are_fetched(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.panel.update(cx, |panel, _| panel.set_fetch_limit(4));
    let script = ws.stream_people(cx, 3);
    script.send(Event::Rows {
        statement: 0,
        rows: people(4, 3),
    });
    // More rows are on their way, but the panel stops reading: the server waits.
    script.send(Event::Rows {
        statement: 0,
        rows: people(7, 3),
    });
    ws.render(cx);
    assert_eq!(ws.fetched(cx), 4);
    assert!(ws.panel(cx, |panel, _| panel.is_paused()));
    assert_eq!(script.unread(), 1, "the next batch waits unread");
    assert_eq!(
        ws.status(cx),
        "Paused at the fetch limit after 4 rows. More rows are waiting."
    );
    assert!(
        cx.update_window(ws.window, |_, window, _| window
            .try_find("results-fetch-more")
            .is_some())
            .unwrap()
    );

    ws.press(cx, "alt-m");
    assert_eq!(ws.fetched(cx), 8);
    assert!(
        ws.panel(cx, |panel, _| panel.is_paused()),
        "paused again at 8"
    );
    assert_eq!(script.unread(), 0);

    // The button does the same.
    cx.update_window(ws.window, |_, window, cx| {
        window.click("results-fetch-more", cx)
    })
    .unwrap();
    ws.render(cx);
    assert_eq!(ws.fetched(cx), 9);
    assert!(!ws.panel(cx, |panel, _| panel.is_paused()));
    ws.finish(cx, &script, 9);
    assert_eq!(ws.status(cx), "9 rows in 12 ms");
    // Nothing more to fetch.
    ws.press(cx, "alt-m");
    assert_eq!(ws.fetched(cx), 9);
}

/// Sends `rows` more rows of the people result, in batches of 500, starting after row `after`.
fn send_people(script: &Script, after: i32, rows: i32) {
    for first in (after + 1..=after + rows).step_by(500) {
        script.send(Event::Rows {
            statement: 0,
            rows: people(first, 500.min(after + rows + 1 - first)),
        });
    }
}

#[gpui_kit::test]
async fn a_query_started_after_the_fetch_limit_setting_changes_pauses_at_the_new_limit(
    cx: &mut TestAppContext,
) {
    let ws = Harness::open(cx).await;
    let limit = |cx: &mut TestAppContext| ws.panel(cx, |panel, cx| panel.fetch_limit(cx));
    assert_eq!(limit(cx), 100_000, "the default");
    assert_eq!(ws.panel(cx, |panel, _| panel.running_fetch_limit()), None);

    cx.update(|cx| crate::settings::update(cx, |settings| settings.fetch_limit = 1_000));
    assert_eq!(limit(cx), 1_000);
    let first = ws.stream_people(cx, 500);
    send_people(&first, 500, 3_000);
    ws.render(cx);
    assert_eq!(ws.fetched(cx), 1_000);
    assert!(ws.panel(cx, |panel, _| panel.is_paused()));
    assert_eq!(
        ws.panel(cx, |panel, _| panel.running_fetch_limit()),
        Some(1_000)
    );

    // A query already running keeps its limit: "fetch more" adds the limit it started with.
    cx.update(|cx| crate::settings::update(cx, |settings| settings.fetch_limit = 2_000));
    assert_eq!(limit(cx), 2_000, "for the next query");
    ws.press(cx, "alt-m");
    assert_eq!(ws.fetched(cx), 2_000);
    assert!(ws.panel(cx, |panel, _| panel.is_paused()));
    assert_eq!(
        ws.panel(cx, |panel, _| panel.running_fetch_limit()),
        Some(1_000)
    );

    // The next query pauses at the new limit, and fetches as many again on request.
    let second = ws.stream_people(cx, 500);
    assert!(first.canceled(), "showing a new query cancels the old one");
    send_people(&second, 500, 4_500);
    ws.render(cx);
    assert_eq!(ws.fetched(cx), 2_000);
    assert!(ws.panel(cx, |panel, _| panel.is_paused()));
    assert_eq!(
        ws.panel(cx, |panel, _| panel.running_fetch_limit()),
        Some(2_000)
    );
    ws.press(cx, "alt-m");
    assert_eq!(ws.fetched(cx), 4_000);
    ws.press(cx, "alt-m");
    assert_eq!(ws.fetched(cx), 5_000);
    assert!(!ws.panel(cx, |panel, _| panel.is_paused()));
    ws.finish(cx, &second, 5_000);
    assert_eq!(ws.fetched(cx), 5_000);
}

#[gpui_kit::test]
async fn a_fetch_limit_set_on_the_panel_takes_the_place_of_the_setting(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    cx.update(|cx| crate::settings::update(cx, |settings| settings.fetch_limit = 1_000));
    ws.panel.update(cx, |panel, _| panel.set_fetch_limit(0));
    assert_eq!(
        ws.panel(cx, |panel, cx| panel.fetch_limit(cx)),
        1,
        "at least one row"
    );
    ws.panel.update(cx, |panel, _| panel.set_fetch_limit(3));
    cx.update(|cx| crate::settings::update(cx, |settings| settings.fetch_limit = 5_000));
    let _script = ws.stream_people(cx, 10);
    assert_eq!(ws.fetched(cx), 3);
    assert_eq!(
        ws.panel(cx, |panel, _| panel.running_fetch_limit()),
        Some(3)
    );
}

#[gpui_kit::test]
async fn escape_cancels_the_running_query_and_keeps_the_rows(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let script = ws.stream_people(cx, 5);
    assert!(!script.canceled());
    ws.press(cx, "escape");
    assert!(script.canceled(), "a cancel request was sent");

    script.send(Event::Finished {
        statement: 0,
        result: Err(Failure {
            error: QueryError::Canceled,
            position: None,
        }),
    });
    script.send(Event::Ended(Outcome::Canceled));
    ws.render(cx);
    assert_eq!(ws.status(cx), "Canceled after 5 rows");
    assert_eq!(ws.fetched(cx), 5);
    assert_eq!(
        ws.panel(cx, |panel, cx| panel.error(cx)),
        None,
        "canceling is not an error"
    );
}

#[gpui_kit::test]
async fn canceling_while_paused_reads_the_script_to_its_end(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.panel.update(cx, |panel, _| panel.set_fetch_limit(2));
    let script = ws.stream_people(cx, 5);
    assert!(ws.panel(cx, |panel, _| panel.is_paused()));

    cx.update_window(ws.window, |_, window, cx| {
        window.click("results-cancel", cx)
    })
    .unwrap();
    ws.render(cx);
    assert!(script.canceled());
    assert!(
        !ws.panel(cx, |panel, _| panel.is_paused()),
        "reading resumed"
    );
    script.send(Event::Rows {
        statement: 0,
        rows: people(6, 2),
    });
    script.send(Event::Finished {
        statement: 0,
        result: Err(Failure {
            error: QueryError::Canceled,
            position: None,
        }),
    });
    script.send(Event::Ended(Outcome::Canceled));
    ws.render(cx);
    assert_eq!(ws.fetched(cx), 2, "rows past the limit are dropped");
    assert_eq!(ws.status(cx), "Canceled after 2 rows");
}

#[gpui_kit::test]
async fn each_result_of_a_script_has_its_own_tab(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let script = ws.stream_people(cx, 2);
    script.send(Event::Finished {
        statement: 0,
        result: done(2, 2),
    });
    // A statement without rows makes no tab.
    script.send(Event::Started { statement: 1 });
    script.send(Event::Finished {
        statement: 1,
        result: done(0, 7),
    });
    script.send(Event::Started { statement: 2 });
    script.send(Event::Columns {
        statement: 2,
        columns: vec![column("total", "numeric")].into(),
    });
    script.send(Event::Rows {
        statement: 2,
        rows: vec![vec![Value::Null]],
    });
    script.send(Event::Finished {
        statement: 2,
        result: done(1, 1),
    });
    script.send(Event::Ended(Outcome::Completed));
    ws.render(cx);

    assert_eq!(ws.panel(cx, |panel, _| panel.result_count()), 2);
    assert_eq!(ws.panel(cx, |panel, _| panel.active_result()), Some(0));
    assert_eq!(ws.status(cx), "2 rows in 12 ms");
    ws.press(cx, "alt-pagedown");
    assert_eq!(ws.panel(cx, |panel, _| panel.active_result()), Some(1));
    assert_eq!(ws.status(cx), "1 row in 12 ms");
    ws.press(cx, "alt-pagedown");
    assert_eq!(
        ws.panel(cx, |panel, _| panel.active_result()),
        Some(0),
        "it wraps"
    );
    ws.press(cx, "alt-pageup");
    assert_eq!(ws.panel(cx, |panel, _| panel.active_result()), Some(1));
    // Each result keeps its own cursor.
    ws.press(cx, "alt-pageup down");
    assert_eq!(ws.cursor(cx), Cell::new(1, 0));
    ws.press(cx, "alt-pageup");
    assert_eq!(ws.cursor(cx), Cell::new(0, 0));
}

#[gpui_kit::test]
async fn a_script_without_results_says_how_it_ended(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let script = Script::default();
    ws.show(cx, &script);
    script.send(Event::Started { statement: 0 });
    script.send(Event::Finished {
        statement: 0,
        result: done(0, 1),
    });
    script.send(Event::Ended(Outcome::Completed));
    ws.render(cx);
    assert_eq!(ws.status(cx), "1 row affected in 12 ms");

    let script = Script::default();
    ws.show(cx, &script);
    script.send(Event::Started { statement: 0 });
    script.send(Event::Finished {
        statement: 0,
        result: Err(Failure {
            error: QueryError::ConnectionLost,
            position: None,
        }),
    });
    script.send(Event::Ended(Outcome::Failed { statement: 0 }));
    ws.render(cx);
    assert_eq!(
        ws.panel(cx, |panel, cx| panel.error(cx)).as_deref(),
        Some("Statement 1 failed: The connection to the server was lost.")
    );
    let alert = cx
        .update_window(ws.window, |_, window, _| {
            window.find("results-error").label().map(String::from)
        })
        .unwrap();
    assert_eq!(
        alert.as_deref(),
        Some("Statement 1 failed: The connection to the server was lost.")
    );

    let script = Script::default();
    ws.show(cx, &script);
    script.send(Event::Ended(Outcome::Interrupted(
        QueryError::RuntimeStopped,
    )));
    ws.render(cx);
    assert_eq!(ws.status(cx), "Stopped: Sextant stopped the connection.");

    let script = Script::default();
    ws.show(cx, &script);
    script.send(Event::Ended(Outcome::Canceled));
    ws.render(cx);
    assert_eq!(ws.status(cx), "Canceled");
}

#[gpui_kit::test]
async fn showing_a_new_script_cancels_the_running_one(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let first = ws.stream_people(cx, 2);
    let second = ws.stream_people(cx, 4);
    assert!(first.canceled());
    assert!(!second.canceled());
    assert_eq!(ws.fetched(cx), 4);
    // Events of the first script are no longer read.
    first.send(Event::Rows {
        statement: 0,
        rows: people(1, 9),
    });
    ws.render(cx);
    assert_eq!(ws.fetched(cx), 4);
}

#[gpui_kit::test]
async fn sorting_and_filtering_reorder_the_fetched_rows(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let script = ws.stream_people(cx, 6);
    ws.finish(cx, &script, 6);

    ws.press(cx, "alt-s");
    assert_eq!(ws.shown_ids(cx), [1, 2, 3, 4, 5, 6]);
    ws.press(cx, "alt-s");
    assert_eq!(ws.shown_ids(cx), [6, 5, 4, 3, 2, 1]);
    ws.press(cx, "alt-s");
    assert_eq!(
        ws.shown_ids(cx),
        [1, 2, 3, 4, 5, 6],
        "the third press unsorts"
    );

    // Like PostgreSQL, NULLs sort last going up and first going down.
    ws.press(cx, "right alt-s");
    assert_eq!(ws.shown_ids(cx), [1, 2, 4, 5, 3, 6]);
    ws.press(cx, "alt-s");
    assert_eq!(ws.shown_ids(cx), [3, 6, 5, 4, 2, 1]);

    // The filter box takes focus from the keyboard and filters as you type.
    ws.press(cx, "secondary-f");
    cx.simulate_input(ws.window, "PERSON 4");
    ws.render(cx);
    assert_eq!(ws.shown_ids(cx), [4]);
    assert_eq!(ws.status(cx), "6 rows in 12 ms · 1 matches the filter");
    // Enter goes back to the grid.
    ws.press(cx, "enter");
    assert_eq!(ws.focused(cx), Some(Area::Results));
    ws.press(cx, "secondary-c");
    assert_eq!(ws.clipboard(cx).as_deref(), Some("person 4"));

    ws.press(cx, "secondary-f");
    cx.simulate_input(ws.window, "x");
    ws.render(cx);
    assert_eq!(ws.shown_ids(cx), Vec::<i32>::new());
    let empty = cx
        .update_window(ws.window, |_, window, _| {
            window.find("results-no-rows").label().map(String::from)
        })
        .unwrap();
    assert_eq!(empty.as_deref(), Some("No rows match the filter"));
}

#[gpui_kit::test]
async fn rows_that_arrive_while_sorted_are_sorted_in(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let script = ws.stream_people(cx, 3);
    ws.press(cx, "alt-s alt-s");
    assert_eq!(ws.shown_ids(cx), [3, 2, 1]);
    script.send(Event::Rows {
        statement: 0,
        rows: people(4, 2),
    });
    ws.render(cx);
    assert_eq!(ws.shown_ids(cx), [5, 4, 3, 2, 1]);
}

#[gpui_kit::test]
async fn columns_are_resized_from_the_keyboard(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let script = ws.stream_people(cx, 3);
    ws.finish(cx, &script, 3);
    let width = |ws: &Harness, cx: &mut TestAppContext| {
        ws.panel(cx, |panel, cx| {
            panel.read_active(cx, |grid| grid.widths()[1])
        })
        .unwrap()
    };
    ws.press(cx, "right");
    let fitted = width(&ws, cx);
    ws.press(cx, "alt-right");
    assert_eq!(width(&ws, cx), fitted + scale_step());
    ws.press(cx, "alt-left alt-left");
    assert_eq!(width(&ws, cx), fitted - scale_step());
    for _ in 0..40 {
        cx.simulate_keystrokes(ws.window, "alt-left");
    }
    ws.render(cx);
    assert_eq!(width(&ws, cx), crate::theme::scale::SIZE_GRID_COLUMN_MIN);
    // The table draws the width the grid keeps.
    let drawn = cx
        .update_window(ws.window, |_, window, _| {
            window.find(cell_id(Cell::new(0, 1))).bounds().size.width
        })
        .unwrap();
    assert_eq!(drawn, crate::theme::scale::SIZE_GRID_COLUMN_MIN);
    ws.press(cx, "alt-=");
    assert!(width(&ws, cx) > crate::theme::scale::SIZE_GRID_COLUMN_MIN);
}

fn scale_step() -> gpui_kit::Pixels {
    crate::theme::scale::SIZE_GRID_COLUMN_STEP
}

#[gpui_kit::test]
async fn the_mouse_selects_cells_and_rows(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let script = ws.stream_people(cx, 5);
    ws.finish(cx, &script, 5);
    // Focus starts elsewhere; a click in the grid moves it to the results.
    ws.press(cx, "secondary-1");
    assert_ne!(ws.focused(cx), Some(Area::Results));

    cx.update_window(ws.window, |_, window, cx| {
        window.click(cell_id(Cell::new(1, 1)), cx);
    })
    .unwrap();
    ws.render(cx);
    assert_eq!(ws.cursor(cx), Cell::new(1, 1));
    assert_eq!(ws.focused(cx), Some(Area::Results));

    cx.update_window(ws.window, |_, window, cx| {
        window.click_with_modifiers(cell_id(Cell::new(3, 0)), gpui_kit::Modifiers::shift(), cx);
    })
    .unwrap();
    ws.render(cx);
    let bounds = ws.panel(cx, |panel, cx| {
        panel.read_active(cx, |grid| grid.set().selection().bounds(5, 2))
    });
    assert_eq!(bounds, Some(Some((1..4, 0..2))));

    cx.update_window(ws.window, |_, window, cx| window.click(row_id(4), cx))
        .unwrap();
    ws.render(cx);
    ws.press(cx, "secondary-c");
    assert_eq!(ws.clipboard(cx).as_deref(), Some("5\tperson 5"));
}

#[gpui_kit::test]
async fn enter_and_a_double_click_show_the_whole_value(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let script = Script::default();
    ws.show(cx, &script);
    script.send(Event::Columns {
        statement: 0,
        columns: vec![column("doc", "jsonb"), column("note", "text")].into(),
    });
    script.send(Event::Rows {
        statement: 0,
        rows: vec![vec![
            Value::Jsonb(r#"{"a": [1, 2]}"#.into()),
            Value::Text("line 1\nline 2".into()),
        ]],
    });
    ws.render(cx);
    // In the grid the note stays on one line.
    assert_eq!(
        ws.cell_text(cx, Cell::new(0, 1)).as_deref(),
        Some("line 1↵line 2")
    );

    ws.press(cx, "enter");
    let shown = cx
        .update_window(ws.window, |_, window, _| viewer_text(window))
        .unwrap();
    let shown = shown.expect("the viewer opened");
    assert!(shown.contains("\"a\": ["), "{shown}");
    // These results can't be edited, and the dialog says why.
    let lock = cx
        .update_window(ws.window, |_, window, _| {
            window
                .try_find("results-viewer-lock")
                .and_then(|found| found.label().map(String::from))
        })
        .unwrap();
    assert_eq!(
        lock.as_deref(),
        Some("Can't edit: These results were not run on a connection that can save changes.")
    );
    cx.update_window(ws.window, |_, window, cx| {
        window.click("results-viewer-copy", cx)
    })
    .unwrap();
    ws.render(cx);
    assert_eq!(ws.clipboard(cx).as_deref(), Some(r#"{"a": [1, 2]}"#));
    ws.press(cx, "escape");
    assert!(
        cx.update_window(ws.window, |_, window, _| window
            .try_find("results-viewer")
            .is_none())
            .unwrap()
    );

    cx.update_window(ws.window, |_, window, cx| {
        window.double_click(cell_id(Cell::new(0, 1)), cx);
    })
    .unwrap();
    ws.render(cx);
    let shown = cx
        .update_window(ws.window, |_, window, _| viewer_text(window))
        .unwrap();
    assert!(shown.is_some_and(|shown| shown.contains("line 1\nline 2")));
}

#[gpui_kit::test]
async fn the_command_palette_lists_the_grid_commands_while_it_has_focus(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let script = ws.stream_people(cx, 2);
    ws.finish(cx, &script, 2);
    ws.press(cx, "secondary-shift-p");
    let palette = ws
        .workspace
        .read_with(cx, |workspace, _| workspace.command_palette())
        .expect("the palette opened");
    let names: Vec<&str> = palette.read_with(cx, |palette, _| palette.names());
    for name in [
        "input::Copy",
        "results::FetchMore",
        "results::CancelQuery",
        "results::SortByColumn",
    ] {
        assert!(names.contains(&name), "{name} is listed");
    }
    // Running one from the palette works on the grid.
    cx.simulate_input(ws.window, "select all");
    ws.render(cx);
    ws.press(cx, "enter");
    ws.press(cx, "secondary-c");
    assert_eq!(
        ws.clipboard(cx).as_deref(),
        Some("1\tperson 1\n2\tperson 2")
    );
}

#[gpui_kit::test]
async fn scripts_fetch_rows_in_batches_of_the_fetch_size_setting(cx: &mut TestAppContext) {
    let _ws = Harness::open(cx).await;
    let batch = |cx: &mut TestAppContext| {
        cx.update(|cx| with_fetch_size(sextant_pg::sql::Script::new("SELECT 1"), cx).batch_rows())
    };
    assert_eq!(batch(cx), 1000, "the default");
    cx.update(|cx| crate::settings::update(cx, |settings| settings.fetch_size = 250));
    assert_eq!(
        batch(cx),
        250,
        "a script started after the change uses the new size"
    );
}

pub(crate) mod editing;
