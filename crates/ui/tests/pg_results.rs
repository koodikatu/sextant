//! The results panel against a real server: rows stream in from the query engine, fetching
//! pauses at the fetch limit with the server waiting, more rows are fetched on request, and a
//! cancel stops the query. Runs against every supported major version.

// The harness's helpers aren't tests themselves, but a failure in them is a test failure.
#![allow(clippy::unwrap_used)]

use futures_util::StreamExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, TestAppContext};
use sextant_core::value::Value;
use sextant_pg::sql::Script;
use sextant_pg::test_support::TestDatabase;
use sextant_pg::{Connection, Outcome, Runtime};
use sextant_ui::results::{Cell, FetchState, ResultsPanel};

/// A test database, a connection to it, and the main window's results panel.
struct Harness {
    window: AnyWindowHandle,
    panel: Entity<ResultsPanel>,
    connection: Connection,
    _runtime: Runtime,
    /// Taken in `drop`: a database that owns its server's container removes it on drop, which
    /// needs Tokio.
    db: Option<TestDatabase>,
    tokio: tokio::runtime::Runtime,
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _tokio = self.tokio.enter();
        self.db.take();
    }
}

impl Harness {
    async fn open(cx: &mut TestAppContext) -> Harness {
        // The query engine runs on its own threads; the test waits for them.
        cx.executor().allow_parking();
        let tokio = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let db = tokio.block_on(TestDatabase::create()).unwrap();
        let runtime = Runtime::new().unwrap();
        let connection = runtime.connect(db.connect_params()).await.unwrap();

        cx.update(sextant_ui::init);
        let (window, workspace) = cx.update(sextant_ui::open_main_window).await.unwrap();
        let panel = workspace.read_with(cx, |workspace, _| workspace.results().clone());
        let harness = Harness {
            window,
            panel,
            connection,
            _runtime: runtime,
            db: Some(db),
            tokio,
        };
        harness.render(cx);
        harness.press(cx, "secondary-3");
        harness
    }

    fn render(&self, cx: &mut TestAppContext) {
        cx.run_until_parked();
        cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        cx.simulate_keystrokes(self.window, keys);
        self.render(cx);
    }

    /// Runs `sql` on the user's session and shows it in the panel.
    fn run(&self, cx: &mut TestAppContext, sql: &str) {
        let session = self.connection.user().clone();
        let panel = self.panel.clone();
        cx.update_window(self.window, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                panel.run(&session, Script::new(sql), window, cx);
            });
        })
        .unwrap();
    }

    /// Waits until the panel is in a state `done` accepts. The panel changes as events arrive
    /// from the query engine's threads.
    async fn until(
        &self,
        cx: &mut TestAppContext,
        mut done: impl FnMut(&ResultsPanel, &App) -> bool,
    ) {
        let mut changes = cx.notifications(&self.panel);
        loop {
            cx.run_until_parked();
            if self.panel.read_with(cx, |panel, cx| done(panel, cx)) {
                break;
            }
            changes.next().await;
        }
        self.render(cx);
    }

    async fn until_ended(&self, cx: &mut TestAppContext) {
        self.until(cx, |panel, _| panel.outcome().is_some()).await;
    }

    fn outcome(&self, cx: &mut TestAppContext) -> Option<Outcome> {
        self.panel
            .read_with(cx, |panel, _| panel.outcome().cloned())
    }

    fn fetch_state(&self, cx: &mut TestAppContext) -> Option<(usize, FetchState)> {
        self.panel.read_with(cx, |panel, cx| {
            panel.read_active(cx, |grid| (grid.set().fetched(), grid.set().fetch_state()))
        })
    }

    fn value(&self, cx: &mut TestAppContext, cell: Cell) -> Option<Value> {
        self.panel.read_with(cx, |panel, cx| {
            panel
                .read_active(cx, |grid| grid.set().value(cell).cloned())
                .flatten()
        })
    }
}

#[gpui_kit::test]
async fn a_huge_result_pauses_at_the_fetch_limit_and_fetches_more_on_request(
    cx: &mut TestAppContext,
) {
    let ws = Harness::open(cx).await;
    ws.panel.update(cx, |panel, _| panel.set_fetch_limit(2500));
    // Small batches: the limit falls inside one, and the rest of it is held back.
    cx.update(|cx| sextant_ui::settings::update(cx, |settings| settings.fetch_size = 300));
    // Far more rows than the limit: streaming them all would take minutes. In the select list,
    // `generate_series` makes rows one at a time, so the server does no work ahead.
    ws.run(
        cx,
        "select g, 'row ' || g as label from (select generate_series(1, 100000000) as g) s",
    );
    ws.until(cx, |panel, _| panel.is_paused()).await;
    assert_eq!(ws.fetch_state(cx), Some((2500, FetchState::Paused)));
    assert_eq!(
        ws.value(cx, Cell::new(2499, 1)),
        Some(Value::Text("row 2500".into()))
    );
    assert!(ws.panel.read_with(cx, |panel, _| panel.is_running()));

    ws.press(cx, "alt-m");
    ws.until(cx, |panel, _| panel.is_paused()).await;
    assert_eq!(ws.fetch_state(cx), Some((5000, FetchState::Paused)));

    // Escape sends a cancel request; the rows fetched so far stay.
    ws.press(cx, "escape");
    ws.until_ended(cx).await;
    assert_eq!(ws.outcome(cx), Some(Outcome::Canceled));
    assert_eq!(ws.fetch_state(cx), Some((5000, FetchState::Canceled)));
    let status = ws
        .panel
        .read_with(cx, |panel, cx| panel.status(cx).to_string());
    assert_eq!(status, "Canceled after 5000 rows");

    // The session is ready for the next query.
    ws.run(cx, "select 42 as answer");
    ws.until_ended(cx).await;
    assert_eq!(ws.outcome(cx), Some(Outcome::Completed));
    assert_eq!(ws.value(cx, Cell::new(0, 0)), Some(Value::Int4(42)));
}

#[gpui_kit::test]
async fn each_result_set_gets_a_tab_and_a_failed_statement_shows_its_error(
    cx: &mut TestAppContext,
) {
    let ws = Harness::open(cx).await;
    ws.run(
        cx,
        "select 1 as n, null::text as nothing, '{\"a\": 1}'::jsonb as doc;\n\
         create temporary table t (id int);\n\
         select 'b' as letter union all select 'a';\n\
         select 1 / n from (values (0)) v(n);",
    );
    ws.until_ended(cx).await;
    assert_eq!(ws.outcome(cx), Some(Outcome::Failed { statement: 3 }));
    let error = ws.panel.read_with(cx, |panel, cx| {
        panel.error(cx).map(|error| error.to_string())
    });
    assert_eq!(
        error.as_deref(),
        Some("Statement 4 failed: division by zero")
    );
    // A tab for each statement that returns rows, the failed one included.
    assert_eq!(ws.panel.read_with(cx, |panel, _| panel.result_count()), 3);
    assert_eq!(ws.value(cx, Cell::new(0, 1)), Some(Value::Null));

    // Copying formats the server's values: NULL as an empty field, and a field with quotes
    // quoted, so spreadsheets read it back whole.
    ws.press(cx, "shift-right shift-right secondary-c");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("1\t\t\"{\"\"a\"\": 1}\""));

    // Sorting runs on the fetched rows.
    ws.press(cx, "alt-pagedown alt-s");
    ws.until(cx, |panel, cx| {
        panel.read_active(cx, |grid| !grid.set().is_ordering()) == Some(true)
    })
    .await;
    assert_eq!(ws.value(cx, Cell::new(0, 0)), Some(Value::Text("a".into())));
    assert_eq!(ws.value(cx, Cell::new(1, 0)), Some(Value::Text("b".into())));
}
