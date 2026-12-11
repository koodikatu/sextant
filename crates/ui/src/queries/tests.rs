//! UI tests for the query history and saved queries: a real main window, driven headlessly by
//! the keyboard, a query database in memory, and a scripted executor in place of a server. The
//! full path against a real server is in `tests/pg_history.rs`.

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, ElementId, Role, TestAppContext};
use jiff::tz::TimeZone;
use sextant_core::connection::{ConnectionProfile, Environment};
use sextant_core::query::Column;
use sextant_core::secret::Secret;
use sextant_pg::sql::Script;
use sextant_pg::{Completion, Event, Failure, Outcome, QueryError, ServerError};
use sextant_store::keychain::{Keychain, KeychainError};
use sextant_store::profiles::PROFILES_FILE;
use sextant_store::queries::HistoryEntry;
use tokio::sync::mpsc;

use super::history_view::Period;
use super::*;
use crate::results::ScriptEvents;
use crate::sql_editor::{Readiness, ScriptExecutor, Started};

/// A keychain that keeps nothing: the test connections have no password.
struct NoKeychain;

impl Keychain for NoKeychain {
    fn get(&self, _: &str) -> Result<Option<Secret>, KeychainError> {
        Ok(None)
    }

    fn set(&self, _: &str, _: &Secret) -> Result<(), KeychainError> {
        Ok(())
    }

    fn delete(&self, _: &str) -> Result<(), KeychainError> {
        Ok(())
    }
}

struct ScriptedEvents(mpsc::UnboundedReceiver<Event>);

impl ScriptEvents for ScriptedEvents {
    fn next(&mut self) -> Pin<Box<dyn Future<Output = Option<Event>> + '_>> {
        Box::pin(self.0.recv())
    }

    fn canceler(&self) -> Box<dyn Fn()> {
        Box::new(|| {})
    }
}

/// An executor whose connections are always open, and whose scripts' events the test sends.
#[derive(Default)]
struct Scripted {
    runs: RefCell<Vec<mpsc::UnboundedSender<Event>>>,
}

impl ScriptExecutor for Scripted {
    fn readiness(&self, _: &ProfileId, _: &App) -> Readiness {
        Readiness::Open
    }

    fn connect(&self, _: &ProfileId, _: &mut Window, _: &mut App) {}

    fn execute(&self, _: &ProfileId, _: Script, _: &mut App) -> Option<Started> {
        let (sender, receiver) = mpsc::unbounded_channel();
        self.runs.borrow_mut().push(sender);
        Some(Started {
            events: Box::new(ScriptedEvents(receiver)),
            time_zone: TimeZone::UTC,
            edits: None,
        })
    }
}

struct Harness {
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
    executor: Rc<Scripted>,
    dev: ProfileId,
    prod: ProfileId,
    _dir: tempfile::TempDir,
}

impl Harness {
    /// A main window with two connections: "Local dev", and "Shop prod", which keeps no history.
    async fn open(cx: &mut TestAppContext) -> Self {
        cx.update(crate::init);
        cx.update(open_in_memory).await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PROFILES_FILE);
        cx.update(|cx| crate::connections::load(path, || NoKeychain, cx))
            .await;
        let create = |cx: &mut TestAppContext, name: &str, environment, keep_history| {
            let mut profile = ConnectionProfile::new(name, "db.example.test");
            profile.environment = Some(environment);
            profile.keep_history = keep_history;
            cx.update(|cx| manager(cx).update(cx, |m, cx| m.create(profile, None, cx)))
        };
        let dev = create(cx, "Local dev", Environment::Development, true)
            .await
            .unwrap();
        let prod = create(cx, "Shop prod", Environment::Production, false)
            .await
            .unwrap();
        let (window, workspace) = cx.update(crate::open_main_window).await.unwrap();
        let harness = Self {
            window,
            workspace,
            executor: Rc::default(),
            dev,
            prod,
            _dir: dir,
        };
        harness.render(cx);
        harness
    }

    fn render(&self, cx: &mut TestAppContext) {
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
                .ok();
        }
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        cx.simulate_keystrokes(self.window, keys);
        self.render(cx);
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        cx.simulate_input(self.window, text);
        self.render(cx);
    }

    /// Opens a new editor on `connection`, with `text` and the whole text selected when
    /// `select_all`, else the caret at its end.
    fn editor(
        &self,
        cx: &mut TestAppContext,
        connection: &ProfileId,
        text: &str,
    ) -> Entity<SqlEditor> {
        self.press(cx, "secondary-n");
        let editor = self
            .workspace
            .read_with(cx, |workspace, _| workspace.tabs_of::<SqlEditor>().last())
            .expect("an editor opened");
        let executor: Rc<dyn ScriptExecutor> = self.executor.clone();
        let connection = connection.clone();
        editor.update(cx, |editor, cx| {
            editor.set_executor(executor);
            editor.set_connection(Some(connection), cx);
        });
        let state = editor.read_with(cx, |editor, _| editor.editor().clone());
        let text = text.to_owned();
        cx.update_window(self.window, |_, window, cx| {
            state.update(cx, |state, cx| {
                let end = text.len();
                state.set_value(text, window, cx);
                state.set_selected_range(end..end, cx);
            });
        })
        .unwrap();
        self.render(cx);
        editor
    }

    fn send(&self, cx: &mut TestAppContext, events: impl IntoIterator<Item = Event>) {
        let runs = self.executor.runs.borrow();
        let run = runs.last().expect("a script started");
        for event in events {
            run.send(event).ok();
        }
        drop(runs);
        self.render(cx);
    }

    async fn history(&self, cx: &mut TestAppContext, filter: HistoryFilter) -> Vec<HistoryEntry> {
        let search = cx.update(|cx| library(cx).read(cx).search_history(filter, 1000, cx));
        search.await.unwrap().entries
    }

    async fn history_texts(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.history(cx, HistoryFilter::default())
            .await
            .into_iter()
            .map(|entry| entry.sql)
            .collect()
    }

    /// Records a finished statement directly, as if it ran `seconds` after a time 30 days ago.
    fn record(
        &self,
        cx: &mut TestAppContext,
        connection: &ProfileId,
        sql: &str,
        seconds: u64,
        status: Status,
    ) {
        let entry = NewEntry {
            connection: connection.clone(),
            sql: sql.to_owned(),
            executed_at: SystemTime::now() - Duration::from_secs(30 * 24 * 60 * 60)
                + Duration::from_secs(seconds),
            duration: Duration::from_millis(7),
            rows: (status == Status::Succeeded).then_some(1),
            status,
            error: None,
        };
        cx.update(|cx| library(cx).update(cx, |library, cx| library.record(entry, cx)));
        self.render(cx);
    }

    async fn save(
        &self,
        cx: &mut TestAppContext,
        name: &str,
        sql: &str,
        tags: &[&str],
    ) -> SavedQuery {
        let query = NewSavedQuery {
            name: name.to_owned(),
            sql: sql.to_owned(),
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            connection: Some(self.dev.clone()),
        };
        let saving =
            cx.update(|cx| library(cx).update(cx, |library, cx| library.save_query(query, cx)));
        let saved = saving.await.unwrap();
        self.render(cx);
        saved
    }

    fn saved(&self, cx: &mut TestAppContext) -> Vec<SavedQuery> {
        cx.update(|cx| library(cx).read(cx).saved_queries().to_vec())
    }

    fn text(&self, cx: &mut TestAppContext, editor: &Entity<SqlEditor>) -> String {
        editor.read_with(cx, |editor, cx| editor.text(cx))
    }

    fn editors(&self, cx: &mut TestAppContext) -> Vec<Entity<SqlEditor>> {
        self.workspace.read_with(cx, |workspace, _| {
            workspace.tabs_of::<SqlEditor>().collect()
        })
    }

    fn has_dialog(&self, cx: &mut TestAppContext) -> bool {
        cx.update_window(self.window, |_, window, cx| {
            gpui_kit::component::WindowExt::has_active_dialog(window, cx)
        })
        .unwrap()
    }

    /// The rows the query history's list highlights, by their label.
    fn highlighted(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.highlighted_in(cx, "query-history")
    }

    /// The rows the list of the view `view` highlights, by their label.
    fn highlighted_in(&self, cx: &mut TestAppContext, view: &str) -> Vec<String> {
        let view = ElementId::Name(view.to_owned().into());
        cx.update_window(self.window, |_, window, _| {
            window
                .find_all_by_role(Role::ListBoxOption)
                .into_iter()
                .filter(|row| row.path().contains(&view) && row.selected() == Some(true))
                .filter_map(|row| row.label().map(str::to_owned))
                .collect()
        })
        .unwrap()
    }

    fn label(&self, cx: &mut TestAppContext, id: &str) -> Option<String> {
        let id = ElementId::Name(id.to_owned().into());
        cx.update_window(self.window, |_, window, _| {
            window
                .try_find(id)
                .and_then(|found| found.label().map(str::to_owned))
        })
        .unwrap()
    }
}

fn int_column() -> Arc<[Column]> {
    vec![Column {
        name: "n".into(),
        type_oid: 23,
        type_name: "int4".into(),
        table_oid: None,
        column_id: None,
        enum_labels: None,
    }]
    .into()
}

fn done(rows: u64, rows_affected: u64) -> Result<Completion, Failure> {
    Ok(Completion {
        rows,
        rows_affected,
        duration: Duration::from_millis(42),
    })
}

fn failed(error: QueryError) -> Result<Completion, Failure> {
    Err(Failure {
        error,
        position: None,
    })
}

fn server_error() -> QueryError {
    QueryError::Server(Box::new(ServerError {
        code: "42P01".into(),
        severity: "ERROR".into(),
        message: "relation \"missing\" does not exist".into(),
        detail: None,
        hint: None,
        position: None,
        context: None,
    }))
}

#[gpui_kit::test]
async fn statements_run_from_an_editor_are_recorded_with_how_they_ended(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let dev = app.dev.clone();
    let before = SystemTime::now() - Duration::from_secs(1);
    app.editor(
        cx,
        &dev,
        "SELECT n FROM t;\nUPDATE t SET n = 1;\nSELECT * FROM missing;\nSELECT pg_sleep(9)",
    );
    app.press(cx, "secondary-shift-enter");
    app.send(
        cx,
        [
            Event::Started { statement: 0 },
            Event::Columns {
                statement: 0,
                columns: int_column(),
            },
            Event::Finished {
                statement: 0,
                result: done(3, 3),
            },
            Event::Started { statement: 1 },
            Event::Finished {
                statement: 1,
                result: done(0, 12),
            },
            Event::Started { statement: 2 },
            Event::Finished {
                statement: 2,
                result: failed(server_error()),
            },
            Event::Started { statement: 3 },
            Event::Finished {
                statement: 3,
                result: failed(QueryError::Canceled),
            },
            Event::Ended(Outcome::Canceled),
        ],
    );

    let entries = app.history(cx, HistoryFilter::default()).await;
    let found: Vec<(&str, Status, Option<u64>)> = entries
        .iter()
        .map(|entry| (entry.sql.as_str(), entry.status, entry.rows))
        .collect();
    // Most recent first; statements recorded in the same millisecond keep their order.
    assert_eq!(
        found.iter().rev().cloned().collect::<Vec<_>>(),
        [
            ("SELECT n FROM t", Status::Succeeded, Some(3)),
            ("UPDATE t SET n = 1", Status::Succeeded, Some(12)),
            ("SELECT * FROM missing", Status::Failed, None),
            ("SELECT pg_sleep(9)", Status::Canceled, None),
        ]
    );
    for entry in &entries {
        assert_eq!(entry.connection, dev);
        assert!(entry.executed_at >= before, "recorded when it ran");
    }
    let select = entries
        .iter()
        .find(|entry| entry.sql == "SELECT n FROM t")
        .unwrap();
    assert_eq!(select.duration, Duration::from_millis(42));
    let missing = entries
        .iter()
        .find(|entry| entry.status == Status::Failed)
        .unwrap();
    assert_eq!(
        missing.error.as_deref(),
        Some("relation \"missing\" does not exist")
    );
}

#[gpui_kit::test]
async fn a_connection_that_keeps_no_history_records_nothing(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let prod = app.prod.clone();
    app.editor(cx, &prod, "SELECT secret FROM payroll");
    app.press(cx, "secondary-enter");
    app.send(
        cx,
        [
            Event::Started { statement: 0 },
            Event::Finished {
                statement: 0,
                result: done(1, 1),
            },
            Event::Ended(Outcome::Completed),
        ],
    );
    assert!(app.history_texts(cx).await.is_empty());

    // Turning the history on again records what runs from then on.
    cx.update(|cx| {
        let mut profile = manager(cx).read(cx).profile(&prod).unwrap().clone();
        profile.keep_history = true;
        manager(cx).update(cx, |m, cx| {
            m.update(
                prod.clone(),
                profile,
                sextant_store::profiles::PasswordChange::Keep,
                cx,
            )
        })
    })
    .await
    .unwrap();
    app.press(cx, "secondary-enter");
    app.send(
        cx,
        [
            Event::Started { statement: 0 },
            Event::Finished {
                statement: 0,
                result: done(1, 1),
            },
            Event::Ended(Outcome::Completed),
        ],
    );
    assert_eq!(app.history_texts(cx).await, ["SELECT secret FROM payroll"]);
}

#[gpui_kit::test]
async fn search_puts_a_history_entry_into_the_editor(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let dev = app.dev.clone();
    app.record(
        cx,
        &dev,
        "SELECT * FROM orders WHERE paid",
        1,
        Status::Succeeded,
    );
    app.record(cx, &dev, "SELECT * FROM customers", 2, Status::Succeeded);
    app.record(
        cx,
        &dev,
        "DELETE FROM orders WHERE id = 4",
        3,
        Status::Failed,
    );
    let editor = app.editor(cx, &dev, "-- next\n");

    app.press(cx, "secondary-e");
    let dialog = app
        .workspace
        .read_with(cx, |workspace, _| workspace.query_search())
        .expect("the search opened");
    assert_eq!(
        dialog.read_with(cx, |dialog, _| dialog.texts()),
        [
            "DELETE FROM orders WHERE id = 4",
            "SELECT * FROM customers",
            "SELECT * FROM orders WHERE paid"
        ],
        "most recent first"
    );
    app.type_text(cx, "orders sel");
    assert_eq!(
        dialog.read_with(cx, |dialog, _| dialog.texts()),
        ["SELECT * FROM orders WHERE paid"]
    );
    app.press(cx, "enter");
    assert!(!app.has_dialog(cx), "choosing closes the dialog");
    assert_eq!(
        app.text(cx, &editor),
        "-- next\nSELECT * FROM orders WHERE paid"
    );

    // Nothing matches: the dialog says so.
    app.press(cx, "secondary-e");
    app.type_text(cx, "invoices");
    assert_eq!(
        app.label(cx, "query-search-no-match").as_deref(),
        Some("No saved query or history entry matches")
    );
    app.press(cx, "escape escape");
}

#[gpui_kit::test]
async fn saved_queries_lead_the_search_and_open_on_their_connection(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let dev = app.dev.clone();
    app.record(
        cx,
        &dev,
        "SELECT sum(total) FROM orders",
        1,
        Status::Succeeded,
    );
    app.save(
        cx,
        "Monthly revenue",
        "SELECT sum(total) FROM orders GROUP BY 1",
        &["finance"],
    )
    .await;
    app.save(cx, "Active users", "SELECT * FROM users", &[])
        .await;

    // No editor is open: the chosen query opens in a new one, on its connection.
    app.press(cx, "secondary-e");
    let dialog = app
        .workspace
        .read_with(cx, |workspace, _| workspace.query_search())
        .unwrap();
    app.type_text(cx, "revenue");
    assert_eq!(
        dialog.read_with(cx, |dialog, _| dialog.texts()),
        ["SELECT sum(total) FROM orders GROUP BY 1"]
    );
    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "finance");
    assert_eq!(
        dialog.read_with(cx, |dialog, _| dialog.texts()),
        ["SELECT sum(total) FROM orders GROUP BY 1"],
        "found by its tag"
    );
    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "orders");
    assert_eq!(
        dialog.read_with(cx, |dialog, _| dialog.texts()),
        [
            "SELECT sum(total) FROM orders GROUP BY 1",
            "SELECT sum(total) FROM orders"
        ],
        "saved queries come before the history"
    );
    app.press(cx, "enter");
    let editors = app.editors(cx);
    let [editor] = editors.as_slice() else {
        panic!("one editor opened");
    };
    assert_eq!(
        app.text(cx, editor),
        "SELECT sum(total) FROM orders GROUP BY 1"
    );
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.connection().cloned()),
        Some(dev)
    );
}

#[gpui_kit::test]
async fn the_editor_saves_its_selection_or_its_text_as_a_named_query(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let dev = app.dev.clone();
    let editor = app.editor(cx, &dev, "  SELECT id\n  FROM orders  \n");

    app.press(cx, "secondary-alt-s");
    assert!(app.has_dialog(cx), "the save dialog opened");
    // The name starts as the query's first words, selected: typing replaces it.
    app.type_text(cx, "Order ids");
    app.press(cx, "tab");
    app.type_text(cx, "report, #orders report");
    app.press(cx, "enter");

    let saved = app.saved(cx);
    let [query] = saved.as_slice() else {
        panic!("one query saved: {saved:?}");
    };
    assert_eq!(query.name, "Order ids");
    assert_eq!(query.sql, "SELECT id\n  FROM orders");
    assert_eq!(query.tags, ["report", "orders"]);
    assert_eq!(query.connection, Some(dev));

    // With a selection, only the selection is saved; an empty name keeps the dialog open.
    let state = editor.read_with(cx, |editor, _| editor.editor().clone());
    state.update(cx, |state, cx| state.set_selected_range(2..11, cx));
    app.render(cx);
    app.press(cx, "secondary-alt-s");
    app.press(cx, "backspace enter");
    assert_eq!(
        app.label(cx, "save-query-name-missing").as_deref(),
        Some("Give the query a name.")
    );
    app.type_text(cx, "Just ids");
    app.press(cx, "enter");
    let names: Vec<(String, String)> = app
        .saved(cx)
        .into_iter()
        .map(|query| (query.name, query.sql))
        .collect();
    assert_eq!(
        names,
        [
            ("Just ids".to_owned(), "SELECT id".to_owned()),
            (
                "Order ids".to_owned(),
                "SELECT id\n  FROM orders".to_owned()
            ),
        ]
    );
}

#[gpui_kit::test]
async fn the_history_tab_filters_inserts_saves_and_deletes(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let (dev, prod) = (app.dev.clone(), app.prod.clone());
    // Long ago, so the period filters leave them out.
    app.record(cx, &dev, "SELECT 1 AS old", 1, Status::Succeeded);
    app.record(cx, &prod, "SELECT 2 AS prod_query", 2, Status::Failed);
    let now = SystemTime::now();
    let recent = NewEntry {
        connection: dev.clone(),
        sql: String::from("SELECT 3 AS recent"),
        executed_at: now,
        duration: Duration::from_millis(1),
        rows: None,
        status: Status::Canceled,
        error: None,
    };
    cx.update(|cx| library(cx).update(cx, |library, cx| library.record(recent, cx)));
    let editor = app.editor(cx, &dev, "");

    app.press(cx, "secondary-shift-h");
    let view = app
        .workspace
        .read_with(cx, |workspace, _| workspace.history_view())
        .expect("the history opened");
    app.render(cx);
    let texts = |cx: &mut TestAppContext| {
        view.read_with(cx, |view, _| {
            view.entries()
                .iter()
                .map(|entry| entry.sql.clone())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(
        texts(cx),
        [
            "SELECT 3 AS recent",
            "SELECT 2 AS prod_query",
            "SELECT 1 AS old"
        ]
    );
    assert_eq!(
        app.label(cx, "history-status").as_deref(),
        Some("3 statements")
    );
    assert_eq!(
        app.label(cx, "history-detail-sql").as_deref(),
        Some("SELECT 3 AS recent"),
        "the first entry is selected and shown"
    );

    let set =
        |cx: &mut TestAppContext,
         change: &dyn Fn(&mut QueryHistoryView, &mut Context<QueryHistoryView>)| {
            view.update(cx, |view, cx| change(view, cx));
            app.render(cx);
        };
    set(cx, &|view, cx| {
        view.set_connection_filter(Some(prod.clone()), cx)
    });
    assert_eq!(texts(cx), ["SELECT 2 AS prod_query"]);
    set(cx, &|view, cx| view.set_connection_filter(None, cx));
    set(cx, &|view, cx| {
        view.set_status_filter(Some(Status::Canceled), cx)
    });
    assert_eq!(texts(cx), ["SELECT 3 AS recent"]);
    set(cx, &|view, cx| view.set_status_filter(None, cx));
    set(cx, &|view, cx| view.set_period(Period::Week, cx));
    assert_eq!(texts(cx), ["SELECT 3 AS recent"]);
    set(cx, &|view, cx| view.set_period(Period::AnyTime, cx));

    // Typing searches; arrows select; Enter puts the entry into the editor worked in last.
    // The entry found stays selected when the search is cleared.
    app.type_text(cx, "as OLD");
    assert_eq!(texts(cx), ["SELECT 1 AS old"]);
    app.press(cx, "secondary-a backspace");
    assert_eq!(app.highlighted(cx), ["SELECT 1 AS old"]);
    app.press(cx, "up");
    assert_eq!(
        view.read_with(cx, |view, _| view.selected_entry().map(|e| e.sql.clone())),
        Some("SELECT 2 AS prod_query".to_owned())
    );
    app.press(cx, "enter");
    assert_eq!(app.text(cx, &editor), "SELECT 2 AS prod_query");

    // Back in the history: open the selected entry in a new editor, on its connection.
    app.press(cx, "secondary-shift-h");
    app.press(cx, "secondary-enter");
    let editors = app.editors(cx);
    assert_eq!(editors.len(), 2);
    let opened = editors.last().unwrap();
    assert_eq!(app.text(cx, opened), "SELECT 2 AS prod_query");
    assert_eq!(
        opened.read_with(cx, |editor, _| editor.connection().cloned()),
        Some(prod.clone())
    );

    // Save the selected entry as a named query.
    app.press(cx, "secondary-shift-h");
    app.press(cx, "secondary-alt-s");
    app.type_text(cx, "Failing prod query");
    app.press(cx, "enter");
    let saved = app.saved(cx);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].name, "Failing prod query");
    assert_eq!(saved[0].sql, "SELECT 2 AS prod_query");
    assert_eq!(saved[0].connection, Some(prod));

    // Delete the selected entry.
    app.press(cx, "secondary-shift-backspace");
    assert_eq!(texts(cx), ["SELECT 3 AS recent", "SELECT 1 AS old"]);
    assert_eq!(app.history_texts(cx).await.len(), 2);
}

#[gpui_kit::test]
async fn statements_on_another_database_are_recorded_under_it_and_shown_by_both_names(
    cx: &mut TestAppContext,
) {
    let app = Harness::open(cx).await;
    let dev = app.dev.clone();
    let archive = cx
        .update(|cx| manager(cx).update(cx, |m, cx| m.on_database(&dev, "archive", cx)))
        .unwrap();
    app.editor(cx, &archive, "SELECT 1");
    app.press(cx, "secondary-shift-enter");
    app.send(
        cx,
        [
            Event::Started { statement: 0 },
            Event::Finished {
                statement: 0,
                result: done(1, 1),
            },
            Event::Ended(Outcome::Completed),
        ],
    );
    let entries = app.history(cx, HistoryFilter::default()).await;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].connection, archive);
    assert_eq!(
        entries[0].connection.on_database_of(),
        Some((dev.clone(), "archive")),
        "the entry names the saved connection and the database"
    );

    app.press(cx, "secondary-shift-h");
    let view = app
        .workspace
        .read_with(cx, |workspace, _| workspace.history_view())
        .expect("the history opened");
    app.render(cx);
    assert_eq!(
        app.label(cx, "history-detail-connection").as_deref(),
        Some("Local dev · archive")
    );
    // The database open now is offered once, after the saved connections.
    let choices = view.read_with(cx, |view, _| {
        view.connection_choices()
            .map(|(label, id)| (label.to_owned(), id.cloned()))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        choices,
        [
            ("All connections".to_owned(), None),
            ("Local dev".to_owned(), Some(dev.clone())),
            ("Shop prod".to_owned(), Some(app.prod.clone())),
            ("Local dev · archive".to_owned(), Some(archive)),
        ]
    );
}

#[gpui_kit::test]
async fn entries_on_another_database_keep_their_connection_after_a_restart(
    cx: &mut TestAppContext,
) {
    let app = Harness::open(cx).await;
    let dev = app.dev.clone();
    // The history in a file, opened again below as the next run of the app would.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DATABASE_FILE);
    let open_file = |cx: &mut TestAppContext| {
        let path = path.clone();
        cx.update(|cx| {
            library(cx).update(cx, |library, cx| {
                library.open_with(move || QueryStore::open(&path), cx)
            })
        })
    };
    open_file(cx).await;
    // Ids recorded in an earlier run: no profile of this run has them. The second one's saved
    // connection was deleted since.
    let reports = ProfileId::on_database(&dev, "reports");
    let gone = ProfileId::on_database(&ProfileId::new("zz-deleted"), "reports");
    app.record(cx, &dev, "SELECT 1 AS on_dev", 1, Status::Succeeded);
    app.record(cx, &reports, "SELECT 2 AS on_reports", 2, Status::Succeeded);
    app.record(cx, &gone, "SELECT 3 AS on_gone", 3, Status::Failed);
    open_file(cx).await;
    app.render(cx);
    assert_eq!(
        cx.update(|cx| library(cx).read(cx).history_connections().to_vec()),
        [dev.clone(), reports.clone(), gone.clone()],
        "the reopened history knows its connections"
    );
    assert!(
        cx.update(|cx| manager(cx).read(cx).profile(&reports).is_none()),
        "showing the history opens nothing"
    );

    app.press(cx, "secondary-shift-h");
    let view = app
        .workspace
        .read_with(cx, |workspace, _| workspace.history_view())
        .expect("the history opened");
    app.render(cx);
    let texts = |cx: &mut TestAppContext| {
        view.read_with(cx, |view, _| {
            view.entries()
                .iter()
                .map(|entry| entry.sql.clone())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(
        app.label(cx, "history-detail-connection").as_deref(),
        Some("Deleted connection"),
        "an entry whose saved connection is gone says so"
    );
    app.press(cx, "down");
    assert_eq!(
        app.label(cx, "history-detail-connection").as_deref(),
        Some("Local dev · reports")
    );

    // The filter offers the database of the earlier run, and selects its entries.
    let choices = view.read_with(cx, |view, _| {
        view.connection_choices()
            .map(|(label, id)| (label.to_owned(), id.cloned()))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        choices,
        [
            ("All connections".to_owned(), None),
            ("Local dev".to_owned(), Some(dev.clone())),
            ("Shop prod".to_owned(), Some(app.prod.clone())),
            ("Local dev · reports".to_owned(), Some(reports.clone())),
        ]
    );
    view.update(cx, |view, cx| {
        view.set_connection_filter(Some(reports.clone()), cx)
    });
    app.render(cx);
    assert_eq!(texts(cx), ["SELECT 2 AS on_reports"]);
    assert_eq!(
        app.label(cx, "history-clear").as_deref(),
        Some("Clear history of Local dev · reports")
    );

    // Opening the entry in a new editor opens that database again, as the schema browser does.
    app.press(cx, "secondary-enter");
    let opened = app.editors(cx).last().cloned().expect("an editor opened");
    assert_eq!(app.text(cx, &opened), "SELECT 2 AS on_reports");
    assert_eq!(
        opened.read_with(cx, |editor, _| editor.connection().cloned()),
        Some(reports.clone())
    );
    let profile = cx.update(|cx| manager(cx).read(cx).profile(&reports).cloned());
    let profile = profile.expect("the database's profile is made again");
    assert_eq!(profile.name, "Local dev · reports");
    assert_eq!(profile.database, "reports");

    // An entry of a deleted connection opens on it still, not on another connection. Back on
    // every connection, the highlight stays on the entry opened above, and the deleted
    // connection's entry is the one above it.
    view.update(cx, |view, cx| view.set_connection_filter(None, cx));
    app.press(cx, "secondary-shift-h");
    assert_eq!(app.highlighted(cx), ["SELECT 2 AS on_reports"]);
    app.press(cx, "up");
    assert_eq!(app.highlighted(cx), ["SELECT 3 AS on_gone"]);
    let before = app.editors(cx);
    app.press(cx, "secondary-enter");
    let opened = app
        .editors(cx)
        .into_iter()
        .find(|editor| !before.contains(editor))
        .expect("an editor opened");
    assert_eq!(app.text(cx, &opened), "SELECT 3 AS on_gone");
    assert_eq!(
        opened.read_with(cx, |editor, _| editor.connection().cloned()),
        Some(gone)
    );
}

#[gpui_kit::test]
async fn the_highlighted_history_row_is_the_entry_acted_on_whenever_the_entries_change(
    cx: &mut TestAppContext,
) {
    let app = Harness::open(cx).await;
    let (dev, prod) = (app.dev.clone(), app.prod.clone());
    app.record(cx, &dev, "SELECT 1 AS one", 1, Status::Succeeded);
    app.record(cx, &prod, "SELECT 2 AS two", 2, Status::Succeeded);
    app.record(cx, &dev, "SELECT 3 AS three", 3, Status::Failed);
    app.press(cx, "secondary-shift-h");
    let view = app
        .workspace
        .read_with(cx, |workspace, _| workspace.history_view())
        .expect("the history opened");
    app.render(cx);
    let set =
        |cx: &mut TestAppContext,
         change: &dyn Fn(&mut QueryHistoryView, &mut Context<QueryHistoryView>)| {
            view.update(cx, |view, cx| change(view, cx));
            app.render(cx);
        };
    // The highlighted row, and the entry open, save and delete act on.
    let selection = |cx: &mut TestAppContext| {
        let selected = view.read_with(cx, |view, _| view.selected_entry().map(|e| e.sql.clone()));
        (app.highlighted(cx), selected)
    };
    let selected = |sql: &str| (vec![sql.to_owned()], Some(sql.to_owned()));
    assert_eq!(selection(cx), selected("SELECT 3 AS three"));

    // The selected entry is filtered out: the first row is selected, not the row of the same
    // number.
    app.press(cx, "down");
    assert_eq!(selection(cx), selected("SELECT 2 AS two"));
    set(cx, &|view, cx| {
        view.set_connection_filter(Some(dev.clone()), cx)
    });
    assert_eq!(selection(cx), selected("SELECT 3 AS three"));
    // The arrows move from the highlighted row.
    app.press(cx, "down");
    assert_eq!(selection(cx), selected("SELECT 1 AS one"));

    // The selected entry is still listed, in another row: it stays selected.
    set(cx, &|view, cx| view.set_connection_filter(None, cx));
    assert_eq!(selection(cx), selected("SELECT 1 AS one"));
    // Also when a new statement is recorded above it.
    let now = SystemTime::now();
    let newest = NewEntry {
        connection: dev.clone(),
        sql: String::from("SELECT 4 AS four"),
        executed_at: now,
        duration: Duration::from_millis(1),
        rows: Some(1),
        status: Status::Succeeded,
        error: None,
    };
    cx.update(|cx| library(cx).update(cx, |library, cx| library.record(newest, cx)));
    app.render(cx);
    assert_eq!(
        view.read_with(cx, |view, _| view.entries().len()),
        4,
        "the new statement is listed"
    );
    assert_eq!(selection(cx), selected("SELECT 1 AS one"));
    app.press(cx, "up");
    assert_eq!(selection(cx), selected("SELECT 2 AS two"));

    // Deleting removes the highlighted entry; the first row is selected next.
    app.press(cx, "secondary-shift-backspace");
    assert_eq!(
        app.history_texts(cx).await,
        ["SELECT 4 AS four", "SELECT 3 AS three", "SELECT 1 AS one"]
    );
    assert_eq!(selection(cx), selected("SELECT 4 AS four"));

    // Typing a search selects the first match.
    app.press(cx, "down down");
    assert_eq!(selection(cx), selected("SELECT 1 AS one"));
    app.type_text(cx, "three");
    app.render(cx);
    assert_eq!(selection(cx), selected("SELECT 3 AS three"));
    app.press(cx, "secondary-a backspace");
    assert_eq!(selection(cx), selected("SELECT 3 AS three"));

    // With no entries nothing is selected, and open, save and delete do nothing.
    set(cx, &|view, cx| {
        view.set_status_filter(Some(Status::Canceled), cx)
    });
    assert_eq!(selection(cx), (Vec::new(), None));
    let editors = app.editors(cx).len();
    app.press(cx, "secondary-enter");
    assert_eq!(app.editors(cx).len(), editors, "no editor opened");
    app.press(cx, "secondary-alt-s");
    assert!(!app.has_dialog(cx), "no save dialog opened");
    app.press(cx, "secondary-shift-backspace");
    assert_eq!(app.history_texts(cx).await.len(), 3, "nothing was deleted");

    // Entries again: the first row is selected, and opens in a new editor.
    set(cx, &|view, cx| view.set_status_filter(None, cx));
    assert_eq!(selection(cx), selected("SELECT 4 AS four"));
    app.press(cx, "down");
    assert_eq!(selection(cx), selected("SELECT 3 AS three"));
    app.press(cx, "secondary-enter");
    let opened = app.editors(cx).last().cloned().expect("an editor opened");
    assert_eq!(app.text(cx, &opened), "SELECT 3 AS three");
}

#[gpui_kit::test]
async fn clearing_the_history_asks_first(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let (dev, prod) = (app.dev.clone(), app.prod.clone());
    app.record(cx, &dev, "SELECT 1", 1, Status::Succeeded);
    app.record(cx, &prod, "SELECT 2", 2, Status::Succeeded);
    app.save(cx, "Kept", "SELECT 3", &[]).await;

    // From the history tab, filtered to one connection: only its history goes.
    app.press(cx, "secondary-shift-h");
    let view = app
        .workspace
        .read_with(cx, |workspace, _| workspace.history_view())
        .unwrap();
    view.update(cx, |view, cx| {
        view.set_connection_filter(Some(prod.clone()), cx)
    });
    app.render(cx);
    assert_eq!(
        app.label(cx, "history-clear").as_deref(),
        Some("Clear history of Shop prod")
    );
    cx.update_window(app.window, |_, window, cx| {
        history_view::confirm_clear(Some(prod.clone()), window, cx);
    })
    .unwrap();
    app.render(cx);
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    app.render(cx);
    assert_eq!(app.history_texts(cx).await, ["SELECT 2", "SELECT 1"]);
    cx.update_window(app.window, |_, window, cx| {
        history_view::confirm_clear(Some(prod.clone()), window, cx);
    })
    .unwrap();
    app.render(cx);
    cx.simulate_prompt_answer("Clear history");
    app.render(cx);
    assert_eq!(app.history_texts(cx).await, ["SELECT 1"]);

    // The command clears everything; saved queries stay.
    cx.update_window(app.window, |_, window, cx| {
        window.dispatch_action(Box::new(ClearQueryHistory), cx);
    })
    .unwrap();
    app.render(cx);
    cx.simulate_prompt_answer("Clear history");
    app.render(cx);
    assert!(app.history_texts(cx).await.is_empty());
    assert_eq!(app.saved(cx).len(), 1);
    assert_eq!(
        view.read_with(cx, |view, _| view.entries().len()),
        0,
        "the open history follows"
    );
}

#[gpui_kit::test]
async fn the_saved_queries_tab_renames_tags_opens_and_deletes(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let dev = app.dev.clone();
    app.save(cx, "Revenue", "SELECT sum(total) FROM orders", &["finance"])
        .await;
    app.save(cx, "active users", "SELECT * FROM users WHERE active", &[])
        .await;
    let editor = app.editor(cx, &dev, "");

    app.press(cx, "secondary-shift-o");
    let view = app
        .workspace
        .read_with(cx, |workspace, _| workspace.saved_view())
        .expect("the saved queries opened");
    assert_eq!(
        view.read_with(cx, |view, _| view.names()),
        ["active users", "Revenue"]
    );
    app.type_text(cx, "rev");
    assert_eq!(view.read_with(cx, |view, _| view.names()), ["Revenue"]);
    assert_eq!(
        app.label(cx, "saved-detail-tags").as_deref(),
        Some("finance")
    );

    // F2 renames and retags.
    app.press(cx, "f2");
    app.type_text(cx, "Revenue by month");
    app.press(cx, "tab secondary-a backspace");
    app.type_text(cx, "finance monthly");
    app.press(cx, "enter");
    let revenue = app
        .saved(cx)
        .into_iter()
        .find(|query| query.sql.contains("sum"))
        .unwrap();
    assert_eq!(revenue.name, "Revenue by month");
    assert_eq!(revenue.tags, ["finance", "monthly"]);

    // Enter opens the selected query in a new editor.
    app.press(cx, "secondary-shift-o");
    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "users");
    app.press(cx, "enter");
    let editors = app.editors(cx);
    assert_eq!(editors.len(), 2);
    assert_eq!(
        app.text(cx, editors.last().unwrap()),
        "SELECT * FROM users WHERE active"
    );
    assert_eq!(app.text(cx, &editor), "", "the other editor is untouched");

    // Shift-Delete deletes it.
    app.press(cx, "secondary-shift-o");
    app.press(cx, "secondary-shift-backspace");
    assert_eq!(
        app.saved(cx)
            .into_iter()
            .map(|query| query.name)
            .collect::<Vec<_>>(),
        ["Revenue by month"]
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.names()),
        Vec::<String>::new()
    );
}

#[gpui_kit::test]
async fn the_highlighted_saved_query_is_the_one_acted_on_whenever_the_queries_change(
    cx: &mut TestAppContext,
) {
    let app = Harness::open(cx).await;
    app.save(cx, "Revenue", "SELECT sum(total) FROM orders", &["finance"])
        .await;
    app.save(cx, "active users", "SELECT * FROM users WHERE active", &[])
        .await;
    app.press(cx, "secondary-shift-o");
    let view = app
        .workspace
        .read_with(cx, |workspace, _| workspace.saved_view())
        .expect("the saved queries opened");
    let names = |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.names());
    // The highlighted row, and the query open, edit and delete act on.
    let selection = |cx: &mut TestAppContext| {
        let selected = view.read_with(cx, |view, _| {
            view.selected_query().map(|query| query.name.clone())
        });
        (app.highlighted_in(cx, "saved-queries"), selected)
    };
    let selected = |name: &str| (vec![name.to_owned()], Some(name.to_owned()));
    let rename = |cx: &mut TestAppContext, id: SavedQueryId, name: &str| {
        let name = name.to_owned();
        cx.update(|cx| {
            library(cx).update(cx, |library, cx| {
                library.update_query(id, name, Vec::new(), cx)
            })
        })
    };
    let delete = |cx: &mut TestAppContext, id: SavedQueryId| {
        cx.update(|cx| library(cx).update(cx, |library, cx| library.delete_query(id, cx)))
    };
    assert_eq!(selection(cx), selected("active users"));
    app.press(cx, "down");
    assert_eq!(selection(cx), selected("Revenue"));

    // A query saved elsewhere lands above the selected one, which stays selected and
    // highlighted in its new row.
    let customers = app
        .save(cx, "Customers", "SELECT * FROM customers", &[])
        .await;
    assert_eq!(names(cx), ["active users", "Customers", "Revenue"]);
    assert_eq!(selection(cx), selected("Revenue"));
    // The arrows move from the highlighted row.
    app.press(cx, "up");
    assert_eq!(selection(cx), selected("Customers"));

    // Renamed elsewhere, the selected query moves to another row and stays selected.
    assert!(rename(cx, customers.id, "Zebra customers").await);
    app.render(cx);
    assert_eq!(names(cx), ["active users", "Revenue", "Zebra customers"]);
    assert_eq!(selection(cx), selected("Zebra customers"));
    app.press(cx, "up");
    assert_eq!(selection(cx), selected("Revenue"));

    // Deleted elsewhere: the first row is selected.
    let revenue = view
        .read_with(cx, |view, _| view.selected_query().cloned())
        .expect("a query is selected");
    delete(cx, revenue.id).await;
    app.render(cx);
    assert_eq!(names(cx), ["active users", "Zebra customers"]);
    assert_eq!(selection(cx), selected("active users"));

    // Deleting with the shortcut removes the highlighted query.
    app.press(cx, "down");
    assert_eq!(selection(cx), selected("Zebra customers"));
    app.press(cx, "secondary-shift-backspace");
    assert_eq!(names(cx), ["active users"]);
    assert_eq!(selection(cx), selected("active users"));

    // A changed search selects its best match.
    app.save(cx, "Orders", "SELECT * FROM orders", &[]).await;
    assert_eq!(names(cx), ["active users", "Orders"]);
    assert_eq!(selection(cx), selected("active users"));
    app.type_text(cx, "orders");
    assert_eq!(names(cx), ["Orders"]);
    assert_eq!(selection(cx), selected("Orders"));
    app.press(cx, "secondary-a backspace");
    assert_eq!(selection(cx), selected("active users"));
    app.press(cx, "down");
    assert_eq!(selection(cx), selected("Orders"));

    // With no queries listed nothing is selected, and open, edit and delete do nothing.
    for query in app.saved(cx) {
        delete(cx, query.id).await;
    }
    app.render(cx);
    assert_eq!(names(cx), Vec::<String>::new());
    assert_eq!(selection(cx), (Vec::new(), None));
    let editors = app.editors(cx).len();
    app.press(cx, "secondary-enter");
    app.press(cx, "enter");
    assert_eq!(app.editors(cx).len(), editors, "no editor opened");
    app.press(cx, "f2");
    assert!(!app.has_dialog(cx), "no rename dialog opened");

    // Queries again: the first one is selected, and stays so as another lands above it.
    app.save(cx, "Orders by day", "SELECT 1 AS by_day", &[])
        .await;
    assert_eq!(selection(cx), selected("Orders by day"));
    app.save(cx, "Customers", "SELECT 2 AS customers", &[])
        .await;
    assert_eq!(names(cx), ["Customers", "Orders by day"]);
    assert_eq!(selection(cx), selected("Orders by day"));
    app.press(cx, "up");
    assert_eq!(selection(cx), selected("Customers"));
    app.press(cx, "down");
    assert_eq!(selection(cx), selected("Orders by day"));
    // Open acts on the highlighted query.
    app.press(cx, "secondary-enter");
    let opened = app.editors(cx).last().cloned().expect("an editor opened");
    assert_eq!(app.text(cx, &opened), "SELECT 1 AS by_day");
}

#[gpui_kit::test]
async fn statements_recorded_while_the_database_opens_are_kept(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let library = cx.update(library);
    let opening = library.update(cx, |library, cx| {
        library.open_with(QueryStore::open_in_memory, cx)
    });
    assert_eq!(
        library.read_with(cx, |l, _| l.state().clone()),
        LibraryState::Opening
    );
    let entry = NewEntry {
        connection: ProfileId::new("p"),
        sql: String::from("SELECT 1"),
        executed_at: SystemTime::now(),
        duration: Duration::ZERO,
        rows: Some(1),
        status: Status::Succeeded,
        error: None,
    };
    library.update(cx, |library, cx| library.record(entry, cx));
    opening.await;
    cx.run_until_parked();
    assert_eq!(
        library.read_with(cx, |l, _| l.state().clone()),
        LibraryState::Open
    );
    let search = library.read_with(cx, |library, cx| {
        library.search_history(HistoryFilter::default(), 10, cx)
    });
    let page = search.await.unwrap();
    assert_eq!(page.entries.len(), 1);
}

#[gpui_kit::test]
async fn a_database_that_cannot_be_opened_keeps_nothing_and_says_why(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("file");
    std::fs::write(&blocker, b"x").unwrap();
    cx.update(|cx| open(blocker.join(DATABASE_FILE), cx)).await;
    let state = cx.update(|cx| library(cx).read(cx).state().clone());
    assert!(matches!(state, LibraryState::Unavailable(_)), "{state:?}");

    let dev = app.dev.clone();
    app.record(cx, &dev, "SELECT 1", 1, Status::Succeeded);
    app.press(cx, "secondary-shift-h");
    let message = app.label(cx, "history-empty").unwrap();
    assert!(
        message.starts_with("The query history is not available: cannot create"),
        "{message}"
    );
    // Saving does nothing rather than pretend.
    let saving = cx.update(|cx| {
        library(cx).update(cx, |library, cx| {
            library.save_query(
                NewSavedQuery {
                    name: "x".into(),
                    sql: "SELECT 1".into(),
                    tags: Vec::new(),
                    connection: None,
                },
                cx,
            )
        })
    });
    assert_eq!(saving.await, None);
}

#[gpui_kit::test]
async fn retention_limits_from_the_settings_apply_as_statements_are_recorded(
    cx: &mut TestAppContext,
) {
    let app = Harness::open(cx).await;
    cx.update(|cx| {
        crate::settings::update(cx, |settings| settings.history_max_entries = 100);
    });
    let dev = app.dev.clone();
    for second in 0..2 * u64::from(RETENTION_INTERVAL) {
        app.record(
            cx,
            &dev,
            &format!("SELECT {second}"),
            second,
            Status::Succeeded,
        );
    }
    let texts = app.history_texts(cx).await;
    assert_eq!(texts.len(), 100, "the oldest went");
    assert_eq!(texts.first().map(String::as_str), Some("SELECT 199"));
    assert_eq!(texts.last().map(String::as_str), Some("SELECT 100"));
}

#[test]
fn previews_collapse_white_space_and_stop_at_the_limit() {
    assert_eq!(preview("  SELECT *\n\tFROM   t  ", 100), "SELECT * FROM t");
    assert_eq!(preview("SELECT * FROM orders", 10), "SELECT * F…");
    assert_eq!(preview("SELECT 1", 8), "SELECT 1");
    assert_eq!(preview("SELECT 1 x", 8), "SELECT 1");
    assert_eq!(preview("", 8), "");
    assert_eq!(preview("é".repeat(5).as_str(), 3), "ééé…");
}

#[test]
fn word_ranges_find_every_word_or_nothing() {
    assert_eq!(
        word_ranges("SELECT * FROM orders o", "orders SEL"),
        [0..3, 14..20]
    );
    assert_eq!(word_ranges("abcabc", "bc"), [1..3, 4..6]);
    let merged = word_ranges("abcd", "abc bcd");
    assert_eq!(merged.len(), 1, "overlaps merge: {merged:?}");
    assert_eq!(merged[0], 0..4);
    assert!(word_ranges("SELECT 1", "orders").is_empty());
    assert!(word_ranges("SELECT 1", "").is_empty());
}

#[test]
fn saved_queries_rank_by_name_then_tags_then_text() {
    let query = |id: i64, name: &str, sql: &str, tags: &[&str]| SavedQuery {
        id: SavedQueryId(id),
        name: name.into(),
        sql: sql.into(),
        tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        connection: None,
        created_at: UNIX_EPOCH,
        updated_at: UNIX_EPOCH,
        description: None,
        created_by: None,
        changed_by: None,
        revision: 1,
    };
    let saved = [
        query(
            1,
            "Unpaid orders",
            "SELECT * FROM orders WHERE NOT paid",
            &[],
        ),
        query(
            2,
            "Revenue",
            "SELECT sum(total) FROM orders",
            &["orders", "finance"],
        ),
        query(3, "Orders by day", "SELECT day, count(*) FROM orders", &[]),
        query(4, "Users", "SELECT * FROM users", &[]),
    ];
    let names = |query: &str| -> Vec<&str> {
        rank_saved(&saved, query)
            .into_iter()
            .map(|found| saved[found.index].name.as_str())
            .collect()
    };
    assert_eq!(
        names("orders"),
        ["Orders by day", "Unpaid orders", "Revenue"]
    );
    assert_eq!(names("finance"), ["Revenue"]);
    assert_eq!(names("count"), ["Orders by day"], "found by its text");
    assert_eq!(names("").len(), 4);
    assert!(names("invoices").is_empty());
    let first = &rank_saved(&saved, "obd")[0];
    assert_eq!(saved[first.index].name, "Orders by day");
    assert!(!first.highlights.is_empty());
}

#[test]
fn periods_count_back_from_now() {
    let now = UNIX_EPOCH + Duration::from_secs(100 * 24 * 60 * 60);
    assert_eq!(Period::AnyTime.since(now), None);
    let day = Duration::from_secs(24 * 60 * 60);
    assert_eq!(Period::Day.since(now), Some(now - day));
    assert_eq!(Period::Week.since(now), Some(now - 7 * day));
    assert_eq!(Period::Month.since(now), Some(now - 30 * day));
}

#[gpui_kit::test]
async fn the_scrollbar_leaves_the_end_of_each_query_row_free(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let dev = app.dev.clone();
    for i in 0..30 {
        let sql = format!("SELECT * FROM orders WHERE customer_id = {i} ORDER BY created_at DESC");
        app.record(cx, &dev, &sql, i, Status::Succeeded);
        app.save(cx, &format!("Orders of customer {i:02}"), &sql, &[])
            .await;
    }
    app.editor(cx, &dev, "");
    let rows_clear = |cx: &mut TestAppContext, scope: &str| {
        cx.update_window(app.window, |_, window, _| {
            crate::list_gutter::assert_rows_clear_the_scrollbar(window, scope, "command")
        })
        .unwrap()
    };

    app.press(cx, "secondary-e");
    let checked = rows_clear(cx, "query-search");
    assert!(checked > 5, "search: {checked} rows checked");
    app.press(cx, "escape");

    app.press(cx, "secondary-shift-h");
    let checked = rows_clear(cx, "query-history");
    assert!(checked > 5, "history: {checked} rows checked");

    app.press(cx, "secondary-shift-o");
    let checked = rows_clear(cx, "saved-queries");
    assert!(checked > 5, "saved queries: {checked} rows checked");
}
