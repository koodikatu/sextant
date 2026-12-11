//! UI tests for running statements from the editor: a real main window, driven headlessly by
//! the keyboard, with a scripted executor in place of a server. The full path against a real
//! server is in `tests/pg_run.rs`.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, ElementId, Entity, TestAppContext};
use sextant_core::connection::{ConnectionProfile, Environment};
use sextant_core::query::{Column, TextPosition};
use sextant_core::secret::Secret;
use sextant_core::value::Value;
use sextant_pg::{Completion, Failure, Outcome, QueryError, ServerError};
use sextant_store::keychain::{Keychain, KeychainError};
use sextant_store::profiles::PROFILES_FILE;
use tokio::sync::mpsc;

use super::*;
use crate::results::tests::editing::{FakeEdits, table_columns, table_people};
use crate::sql_editor::SqlEditor;
use crate::workspace::Workspace;

mod closing;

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

/// The events of one scripted run: the test sends them, the editor reads them.
struct ScriptedEvents {
    receiver: mpsc::UnboundedReceiver<Event>,
    canceled: Rc<Cell<bool>>,
}

impl ScriptEvents for ScriptedEvents {
    fn next(&mut self) -> Pin<Box<dyn Future<Output = Option<Event>> + '_>> {
        Box::pin(self.receiver.recv())
    }

    fn canceler(&self) -> Box<dyn Fn()> {
        let canceled = self.canceled.clone();
        Box::new(move || canceled.set(true))
    }
}

/// One script the editor started.
struct ScriptedRun {
    sql: Vec<String>,
    events: mpsc::UnboundedSender<Event>,
    canceled: Rc<Cell<bool>>,
}

/// An executor whose connection state the test sets, and whose scripts' events the test sends.
struct Scripted {
    readiness: RefCell<Readiness>,
    connects: Cell<usize>,
    runs: RefCell<Vec<ScriptedRun>>,
    /// Where changes to the results go; `None` keeps them read-only.
    edits: RefCell<Option<Rc<dyn EditBackend>>>,
}

impl Scripted {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            readiness: RefCell::new(Readiness::Open),
            connects: Cell::new(0),
            runs: RefCell::default(),
            edits: RefCell::default(),
        })
    }

    /// The SQL of each statement of each script started so far.
    fn scripts(&self) -> Vec<Vec<String>> {
        self.runs
            .borrow()
            .iter()
            .map(|run| run.sql.clone())
            .collect()
    }

    fn send(&self, events: impl IntoIterator<Item = Event>) {
        let runs = self.runs.borrow();
        let run = runs.last().expect("a script started");
        for event in events {
            run.events.send(event).ok();
        }
    }

    fn canceled(&self) -> bool {
        self.runs
            .borrow()
            .last()
            .is_some_and(|run| run.canceled.get())
    }
}

impl ScriptExecutor for Scripted {
    fn readiness(&self, _: &ProfileId, _: &App) -> Readiness {
        self.readiness.borrow().clone()
    }

    fn connect(&self, _: &ProfileId, _: &mut Window, _: &mut App) {
        self.connects.set(self.connects.get() + 1);
        *self.readiness.borrow_mut() = Readiness::Connecting;
    }

    fn execute(&self, _: &ProfileId, script: Script, _: &mut App) -> Option<Started> {
        let (sender, receiver) = mpsc::unbounded_channel();
        let canceled = Rc::new(Cell::new(false));
        self.runs.borrow_mut().push(ScriptedRun {
            sql: script
                .statements()
                .iter()
                .map(|statement| script.sql(statement).to_owned())
                .collect(),
            events: sender,
            canceled: canceled.clone(),
        });
        Some(Started {
            events: Box::new(ScriptedEvents { receiver, canceled }),
            time_zone: TimeZone::UTC,
            edits: self.edits.borrow().clone(),
        })
    }
}

struct Harness {
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
    executor: Rc<Scripted>,
    dev: ProfileId,
    prod: ProfileId,
    _dir: Rc<tempfile::TempDir>,
}

impl Harness {
    async fn open(cx: &mut TestAppContext) -> Self {
        cx.update(crate::init);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PROFILES_FILE);
        cx.update(|cx| crate::connections::load(path, || NoKeychain, cx))
            .await;
        let create = |cx: &mut TestAppContext, name: &str, environment| {
            let mut profile = ConnectionProfile::new(name, "db.example.test");
            profile.environment = Some(environment);
            cx.update(|cx| manager(cx).update(cx, |m, cx| m.create(profile, None, cx)))
        };
        let dev = create(cx, "Local dev", Environment::Development)
            .await
            .unwrap();
        let prod = create(cx, "Shop prod", Environment::Production)
            .await
            .unwrap();
        let (window, workspace) = cx.update(crate::open_main_window).await.unwrap();
        let harness = Self {
            window,
            workspace,
            executor: Scripted::new(),
            dev,
            prod,
            _dir: Rc::new(dir),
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

    /// Opens a new editor on the development connection, with `text` and the caret at the
    /// `|` in it.
    fn editor(&self, cx: &mut TestAppContext, marked: &str) -> Entity<SqlEditor> {
        self.press(cx, "secondary-n");
        let editor = self
            .workspace
            .read_with(cx, |workspace, _| workspace.tabs_of::<SqlEditor>().last())
            .expect("an editor opened");
        let executor: Rc<dyn ScriptExecutor> = self.executor.clone();
        let dev = self.dev.clone();
        editor.update(cx, |editor, cx| {
            editor.set_executor(executor);
            editor.set_connection(Some(dev), cx);
        });
        let caret = marked.find('|').unwrap_or(marked.len());
        self.set_text(cx, &editor, &marked.replacen('|', "", 1), caret..caret);
        editor
    }

    fn set_text(
        &self,
        cx: &mut TestAppContext,
        editor: &Entity<SqlEditor>,
        text: &str,
        selection: Range<usize>,
    ) {
        let state = editor.read_with(cx, |editor, _| editor.editor().clone());
        cx.update_window(self.window, |_, window, cx| {
            state.update(cx, |state, cx| {
                state.set_value(text.to_owned(), window, cx);
                state.set_selected_range(selection, cx);
            });
        })
        .unwrap();
        self.render(cx);
    }

    fn select(&self, cx: &mut TestAppContext, editor: &Entity<SqlEditor>, range: Range<usize>) {
        let state = editor.read_with(cx, |editor, _| editor.editor().clone());
        state.update(cx, |state, cx| state.set_selected_range(range, cx));
        self.render(cx);
    }

    /// Inserts `text` at `offset`, as if typed there, and puts the caret back where it was.
    fn insert(
        &self,
        cx: &mut TestAppContext,
        editor: &Entity<SqlEditor>,
        offset: usize,
        text: &str,
    ) {
        let state = editor.read_with(cx, |editor, _| editor.editor().clone());
        cx.update_window(self.window, |_, window, cx| {
            state.update(cx, |state, cx| {
                let caret = state.cursor();
                state.set_selected_range(offset..offset, cx);
                state.insert(text, window, cx);
                let caret = if caret >= offset {
                    caret + text.len()
                } else {
                    caret
                };
                state.set_selected_range(caret..caret, cx);
            });
        })
        .unwrap();
        self.render(cx);
    }

    fn caret(&self, cx: &mut TestAppContext, editor: &Entity<SqlEditor>) -> usize {
        editor.read_with(cx, |editor, cx| editor.editor().read(cx).cursor())
    }

    fn status(&self, cx: &mut TestAppContext, editor: &Entity<SqlEditor>) -> String {
        editor.read_with(cx, |editor, cx| editor.run_status(cx).to_string())
    }

    /// The accessible name of the element `id`, if it is shown.
    fn label(&self, cx: &mut TestAppContext, id: &str) -> Option<String> {
        let id = ElementId::Name(id.to_owned().into());
        cx.update_window(self.window, |_, window, _| {
            window
                .try_find(id)
                .and_then(|found| found.label().map(str::to_owned))
        })
        .unwrap()
    }

    fn shows(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let id = ElementId::Name(id.to_owned().into());
        cx.update_window(self.window, |_, window, _| window.try_find(id).is_some())
            .unwrap()
    }

    fn send(&self, cx: &mut TestAppContext, events: impl IntoIterator<Item = Event>) {
        self.executor.send(events);
        self.render(cx);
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

fn completed(statement: usize, rows: u64) -> [Event; 2] {
    [
        Event::Columns {
            statement,
            columns: int_column(),
        },
        Event::Finished {
            statement,
            result: Ok(Completion {
                rows,
                rows_affected: rows,
                duration: Duration::from_millis(5),
            }),
        },
    ]
}

fn server_error(position: Option<TextPosition>) -> Failure {
    Failure {
        error: QueryError::Server(Box::new(ServerError {
            code: "42703".into(),
            severity: "ERROR".into(),
            message: "column \"nope\" does not exist".into(),
            detail: Some("There is a column named \"note\".".into()),
            hint: Some("Perhaps you meant \"note\".".into()),
            position: Some(8),
            context: None,
        })),
        position,
    }
}

#[gpui_kit::test]
async fn the_shortcut_runs_the_statement_at_the_cursor_and_highlights_it(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let text = "SELECT 1;\nSELECT |2;\nSELECT 3;";
    let editor = app.editor(cx, text);
    app.press(cx, "secondary-enter");

    assert_eq!(app.executor.scripts(), [["SELECT 2"]]);
    let plain = text.replacen('|', "", 1);
    let second = plain.find("SELECT 2").unwrap();
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.flashed_ranges(cx)),
        vec![second..second + "SELECT 2".len()],
        "the statement that runs is highlighted"
    );
    assert!(editor.read_with(cx, |editor, _| editor.is_running()));
    assert_eq!(app.status(cx, &editor), "Waiting for the session… 0 ms");
    assert_eq!(
        app.label(cx, "sql-editor-run-status").as_deref(),
        Some("Waiting for the session… 0 ms")
    );
    assert!(
        app.shows(cx, "sql-editor-cancel-run"),
        "a cancel button shows"
    );

    app.send(cx, [Event::Started { statement: 0 }]);
    cx.executor().advance_clock(Duration::from_millis(1500));
    app.render(cx);
    assert_eq!(app.status(cx, &editor), "Running · 1.5 s");
    assert!(
        editor
            .read_with(cx, |editor, cx| editor.flashed_ranges(cx))
            .is_empty(),
        "the highlight is brief"
    );

    app.send(
        cx,
        [
            Event::Columns {
                statement: 0,
                columns: int_column(),
            },
            Event::Rows {
                statement: 0,
                rows: vec![vec![Value::Int4(2)]; 3],
            },
        ],
    );
    assert_eq!(app.status(cx, &editor), "Running · 3 rows so far · 1.5 s");
    app.send(
        cx,
        [
            Event::Finished {
                statement: 0,
                result: Ok(Completion {
                    rows: 3,
                    rows_affected: 3,
                    duration: Duration::from_millis(1500),
                }),
            },
            Event::Ended(Outcome::Completed),
        ],
    );
    let status = app.status(cx, &editor);
    assert!(status.starts_with("3 rows in 1.5 s · at "), "{status}");
    assert!(!editor.read_with(cx, |editor, _| editor.is_running()));
    assert!(app.label(cx, "sql-editor-cancel-run").is_none());
}

#[gpui_kit::test]
async fn a_selection_or_the_whole_script_runs_as_asked(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let text = "SELECT 1;\nSELECT 2;\nSELECT 3;";
    let editor = app.editor(cx, text);
    let from = text.find("SELECT 2").unwrap();
    app.select(cx, &editor, from..text.len());
    app.press(cx, "secondary-enter");
    assert_eq!(app.executor.scripts(), [vec!["SELECT 2", "SELECT 3"]]);
    app.send(cx, [Event::Ended(Outcome::Completed)]);

    app.press(cx, "secondary-shift-enter");
    assert_eq!(
        app.executor.scripts()[1],
        ["SELECT 1", "SELECT 2", "SELECT 3"]
    );
    app.send(
        cx,
        [Event::Started { statement: 0 }]
            .into_iter()
            .chain(completed(0, 1))
            .chain([Event::Started { statement: 1 }]),
    );
    assert_eq!(app.status(cx, &editor), "Running statement 2 of 3 · 0 ms");
}

#[gpui_kit::test]
async fn what_cannot_run_is_explained_in_the_status_line(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let editor = app.editor(cx, "SELECT 1;\n\n|\n\nSELECT 2;");
    app.press(cx, "secondary-enter");
    assert!(app.executor.scripts().is_empty());
    assert_eq!(
        app.status(cx, &editor),
        "The cursor isn't on a statement. Put it on one, or select what to run."
    );

    app.set_text(cx, &editor, "-- only a comment\n", 0..0);
    app.press(cx, "secondary-shift-enter");
    assert_eq!(
        app.status(cx, &editor),
        "There is no statement to run, only comments or blank lines."
    );

    editor.update(cx, |editor, cx| editor.set_connection(None, cx));
    app.set_text(cx, &editor, "SELECT 1", 0..0);
    assert_eq!(
        app.status(cx, &editor),
        "",
        "choosing a connection clears the notice"
    );
    app.press(cx, "secondary-enter");
    assert_eq!(
        app.status(cx, &editor),
        "Choose a connection for this editor first."
    );
    assert_eq!(
        app.label(cx, "sql-editor-connection-name").as_deref(),
        Some("No connection")
    );

    let dev = app.dev.clone();
    editor.update(cx, |editor, cx| editor.set_connection(Some(dev), cx));
    app.press(cx, "secondary-enter");
    app.press(cx, "secondary-enter");
    assert_eq!(app.executor.scripts().len(), 1, "one run at a time");
    assert_eq!(
        app.status(cx, &editor),
        "A query is still running. Cancel it first with Escape."
    );
}

#[gpui_kit::test]
async fn escape_cancels_the_running_query(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let editor = app.editor(cx, "SELECT pg_sleep(60)|");
    app.press(cx, "secondary-enter");
    app.send(cx, [Event::Started { statement: 0 }]);

    app.press(cx, "escape");
    assert!(app.executor.canceled(), "the cancel reached the script");
    assert_eq!(app.status(cx, &editor), "Canceling… 0 ms");
    app.send(
        cx,
        [
            Event::Finished {
                statement: 0,
                result: Err(Failure {
                    error: QueryError::Canceled,
                    position: None,
                }),
            },
            Event::Ended(Outcome::Canceled),
        ],
    );
    let status = app.status(cx, &editor);
    assert!(status.starts_with("Canceled after 0 ms · at "), "{status}");
    assert!(editor.read_with(cx, |editor, _| editor.run_error().is_none()));

    // With nothing running, escape does what it does in any text field, and the next run
    // starts as usual.
    app.press(cx, "escape");
    app.press(cx, "secondary-enter");
    assert_eq!(app.executor.scripts().len(), 2);
    assert!(!app.executor.canceled());
}

#[gpui_kit::test]
async fn results_show_in_the_results_panel_while_typing_goes_on(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let workspace = app.workspace.clone();
    cx.update_window(app.window, |_, window, cx| {
        workspace.update(cx, |workspace, cx| workspace.toggle_results(window, cx));
    })
    .unwrap();
    assert!(!workspace.read_with(cx, |workspace, _| workspace.results_visible()));
    let editor = app.editor(cx, "SELECT n FROM t|");

    app.press(cx, "secondary-enter");
    app.send(
        cx,
        [
            Event::Started { statement: 0 },
            Event::Columns {
                statement: 0,
                columns: int_column(),
            },
            Event::Rows {
                statement: 0,
                rows: vec![vec![Value::Int4(7)]; 2],
            },
        ],
    );
    let panel = workspace.read_with(cx, |workspace, _| workspace.results().clone());
    assert!(
        workspace.read_with(cx, |workspace, _| workspace.results_visible()),
        "the hidden panel shows"
    );
    let fetched = panel.read_with(cx, |panel, cx| {
        panel.read_active(cx, |grid| grid.set().fetched())
    });
    assert_eq!(fetched, Some(2), "the rows reached the grid");
    assert!(panel.read_with(cx, |panel, _| panel.is_running()));
    let focused = cx
        .update_window(app.window, |_, window, cx| {
            editor.read(cx).focus_handle(cx).is_focused(window)
        })
        .unwrap();
    assert!(focused, "focus stays in the editor");

    app.send(cx, completed(0, 2).into_iter().skip(1));
    app.send(cx, [Event::Ended(Outcome::Completed)]);
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.outcome().cloned()),
        Some(Outcome::Completed)
    );
    let status = app.status(cx, &editor);
    assert!(status.starts_with("2 rows in "), "{status}");
}

#[gpui_kit::test]
async fn escape_in_the_editor_cancels_a_script_paused_at_the_fetch_limit(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let panel = app
        .workspace
        .read_with(cx, |workspace, _| workspace.results().clone());
    panel.update(cx, |panel, _| panel.set_fetch_limit(2));
    let editor = app.editor(cx, "SELECT n FROM t|");
    app.press(cx, "secondary-enter");
    app.send(
        cx,
        [
            Event::Started { statement: 0 },
            Event::Columns {
                statement: 0,
                columns: int_column(),
            },
            Event::Rows {
                statement: 0,
                rows: vec![vec![Value::Int4(7)]; 3],
            },
            Event::Finished {
                statement: 0,
                result: Err(Failure {
                    error: QueryError::Canceled,
                    position: None,
                }),
            },
            Event::Ended(Outcome::Canceled),
        ],
    );
    assert!(
        panel.read_with(cx, |panel, _| panel.is_paused()),
        "the panel stopped reading"
    );
    assert!(!editor.read_with(cx, |editor, _| editor.last_run().unwrap().is_ended()));

    app.press(cx, "escape");
    assert!(app.executor.canceled(), "the cancel reached the script");
    let status = app.status(cx, &editor);
    assert!(
        status.starts_with("Canceled after "),
        "the panel read on to the end: {status}"
    );
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.outcome().cloned()),
        Some(Outcome::Canceled)
    );
}

#[gpui_kit::test]
async fn exporting_all_rows_runs_the_editors_statement_again_on_its_connection(
    cx: &mut TestAppContext,
) {
    let app = Harness::open(cx).await;
    let panel = app
        .workspace
        .read_with(cx, |workspace, _| workspace.results().clone());
    panel.update(cx, |panel, _| panel.set_fetch_limit(2));
    let editor = app.editor(cx, "SELECT 0;\nSELECT n FROM t|");
    app.press(cx, "secondary-enter");
    app.send(
        cx,
        [
            Event::Started { statement: 0 },
            Event::Columns {
                statement: 0,
                columns: int_column(),
            },
            Event::Rows {
                statement: 0,
                rows: vec![vec![Value::Int4(7)]; 3],
            },
        ],
    );
    assert!(panel.read_with(cx, |panel, _| panel.is_paused()));

    // The shortcut works in the editor, and shows the hidden results with the dialog.
    app.press(cx, "secondary-j");
    assert!(
        !app.workspace
            .read_with(cx, |workspace, _| workspace.results_visible())
    );
    app.press(cx, "secondary-shift-e");
    assert!(
        app.workspace
            .read_with(cx, |workspace, _| workspace.results_visible())
    );
    let open = cx
        .update_window(app.window, |_, window, cx| window.has_active_dialog(cx))
        .unwrap();
    assert!(open);

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("t.csv");
    app.press(cx, "secondary-a");
    cx.simulate_input(app.window, path.to_str().unwrap());
    app.press(cx, "enter");
    assert!(
        app.executor.runs.borrow()[0].canceled.get(),
        "the paused script stops first"
    );
    assert_eq!(
        app.executor.scripts()[1],
        ["SELECT n FROM t"],
        "only the statement shown runs again, through the editor's executor"
    );
    app.send(
        cx,
        [
            Event::Started { statement: 0 },
            Event::Columns {
                statement: 0,
                columns: int_column(),
            },
            Event::Rows {
                statement: 0,
                rows: vec![vec![Value::Int4(7)]; 5],
            },
        ],
    );
    assert!(panel.read_with(cx, |panel, _| panel.is_exporting()));
    assert!(path.exists());

    // The command cancels the export from anywhere, also from the editor, which has the
    // focus back after the dialog.
    let in_editor = cx
        .update_window(app.window, |_, window, cx| {
            editor.read(cx).focus_handle(cx).is_focused(window)
        })
        .unwrap();
    assert!(in_editor);
    cx.update_window(app.window, |_, window, cx| {
        window.dispatch_action(Box::new(crate::results::CancelExport), cx)
    })
    .unwrap();
    app.render(cx);
    assert!(
        app.executor.canceled(),
        "the export's query gets the cancel request"
    );
    app.send(cx, [Event::Ended(Outcome::Canceled)]);
    assert!(!panel.read_with(cx, |panel, _| panel.is_exporting()));
    assert!(!path.exists());
}

#[gpui_kit::test]
async fn closing_the_editor_cancels_its_running_query(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    app.editor(cx, "SELECT pg_sleep(60)|");
    app.press(cx, "secondary-enter");
    app.send(cx, [Event::Started { statement: 0 }]);
    assert!(!app.executor.canceled());
    let workspace = app.workspace.clone();
    cx.update_window(app.window, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            let last = workspace.tab_count() - 1;
            workspace.discard_tab(last, window, cx);
        });
    })
    .unwrap();
    app.render(cx);
    assert!(
        app.executor.canceled(),
        "the query was canceled with its editor"
    );
}

#[gpui_kit::test]
async fn an_error_in_the_middle_of_a_script_points_at_its_place(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let text = "SELECT 1;\n\nSELECT note,\n       nope\n  FROM t;\nSELECT 3;";
    let editor = app.editor(cx, text);
    app.press(cx, "secondary-shift-enter");
    let nope = text.find("nope").unwrap();
    let failing = text.find("SELECT note").unwrap()..text.find(";\nSELECT 3").unwrap();
    app.send(
        cx,
        [Event::Started { statement: 0 }]
            .into_iter()
            .chain(completed(0, 1))
            .chain([
                Event::Started { statement: 1 },
                Event::Finished {
                    statement: 1,
                    result: Err(server_error(Some(TextPosition {
                        offset: nope,
                        line: 3,
                        column: 7,
                    }))),
                },
                Event::Ended(Outcome::Failed { statement: 1 }),
            ]),
    );

    assert_eq!(
        app.caret(cx, &editor),
        nope,
        "the cursor moved to the error"
    );
    let marks = editor.read_with(cx, |editor, cx| editor.error_marks(cx));
    assert_eq!(marks, (Some(failing.clone()), Some(nope..nope + 4)));
    assert_eq!(
        app.label(cx, "sql-editor-run-error").as_deref(),
        Some("ERROR 42703: column \"nope\" does not exist")
    );
    assert_eq!(
        app.label(cx, "sql-editor-run-error-detail").as_deref(),
        Some("There is a column named \"note\".")
    );
    assert_eq!(
        app.label(cx, "sql-editor-run-error-hint").as_deref(),
        Some("Perhaps you meant \"note\".")
    );
    assert!(
        !app.shows(cx, "sql-editor-run-error-context"),
        "the server gave none"
    );
    assert_eq!(
        app.label(cx, "sql-editor-run-error-place").as_deref(),
        Some("Statement 2 of 3, line 4, column 8")
    );
    let status = app.status(cx, &editor);
    assert!(
        status.starts_with("Statement 2 of 3 failed after"),
        "{status}"
    );

    // F8 goes back to the error from anywhere in the text.
    app.select(cx, &editor, 0..0);
    app.press(cx, "f8");
    assert_eq!(app.caret(cx, &editor), nope);

    // shift-escape hides the error and its marks.
    app.press(cx, "shift-escape");
    assert!(app.label(cx, "sql-editor-run-error").is_none());
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.error_marks(cx)),
        (None, None)
    );
    // A new run clears an error too.
    app.press(cx, "secondary-shift-enter");
    app.send(
        cx,
        [
            Event::Started { statement: 0 },
            Event::Finished {
                statement: 0,
                result: Err(server_error(None)),
            },
            Event::Ended(Outcome::Failed { statement: 0 }),
        ],
    );
    assert_eq!(
        app.label(cx, "sql-editor-run-error-place").as_deref(),
        Some("In statement 1 of 3"),
        "an error without a position names its statement"
    );
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.error_marks(cx)),
        (Some(0..8), None)
    );
    app.press(cx, "secondary-shift-enter");
    assert!(app.label(cx, "sql-editor-run-error").is_none());
}

#[gpui_kit::test]
async fn errors_follow_edits_made_while_the_script_ran(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let text = "SELECT 1;\nSELECT nope;";
    let editor = app.editor(cx, text);
    app.press(cx, "secondary-shift-enter");
    // The user goes on typing above the script while it runs.
    app.insert(cx, &editor, 0, "-- notes\n");
    let caret = app.caret(cx, &editor);
    let nope = text.find("nope").unwrap();
    app.send(
        cx,
        [
            Event::Started { statement: 1 },
            Event::Finished {
                statement: 1,
                result: Err(server_error(Some(TextPosition {
                    offset: nope,
                    line: 1,
                    column: 7,
                }))),
            },
            Event::Ended(Outcome::Failed { statement: 1 }),
        ],
    );
    let shifted = nope + "-- notes\n".len();
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.error_marks(cx)).1,
        Some(shifted..shifted + 4),
        "the mark is where the error is now"
    );
    assert_eq!(
        app.caret(cx, &editor),
        caret,
        "the cursor isn't moved under the user"
    );
    assert_eq!(
        app.label(cx, "sql-editor-run-error-place").as_deref(),
        Some("Statement 2 of 2, line 3, column 8")
    );
    app.press(cx, "f8");
    assert_eq!(app.caret(cx, &editor), shifted);

    // An edit inside the failed statement leaves its error unmarked: its place is no longer
    // known for sure.
    app.press(cx, "secondary-shift-enter");
    let statement = text.find("SELECT nope").unwrap() + "-- notes\n".len();
    app.insert(cx, &editor, statement + "SELECT ".len(), "x, ");
    app.send(
        cx,
        [
            Event::Started { statement: 1 },
            Event::Finished {
                statement: 1,
                result: Err(server_error(Some(TextPosition {
                    offset: statement + 7,
                    line: 2,
                    column: 7,
                }))),
            },
            Event::Ended(Outcome::Failed { statement: 1 }),
        ],
    );
    let shown = editor
        .read_with(cx, |editor, _| editor.run_error().cloned())
        .unwrap();
    assert!(!shown.marked);
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.error_marks(cx)),
        (None, None)
    );
    assert_eq!(
        app.label(cx, "sql-editor-run-error-place").as_deref(),
        Some("Statement 2 of 2, line 3, column 8, before the script was edited")
    );
    let went = cx
        .update_window(app.window, |_, window, cx| {
            editor.update(cx, |editor, cx| editor.go_to_error(window, cx))
        })
        .unwrap();
    assert!(!went, "there is no marked place to go to");
}

#[gpui_kit::test]
async fn a_closed_connection_is_opened_before_the_statement_runs(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let editor = app.editor(cx, "SELECT 1|");
    *app.executor.readiness.borrow_mut() = Readiness::Closed;
    app.press(cx, "secondary-enter");
    assert_eq!(app.executor.connects.get(), 1);
    assert!(app.executor.scripts().is_empty());
    assert_eq!(app.status(cx, &editor), "Connecting to Local dev…");
    let dev = app.dev.clone();
    assert!(editor.read_with(cx, |editor, _| editor.is_waiting_for(&dev)));

    // The connection opens: the statement runs.
    *app.executor.readiness.borrow_mut() = Readiness::Open;
    cx.update(|cx| manager(cx).update(cx, |_, cx| cx.notify()));
    app.render(cx);
    assert_eq!(app.executor.scripts(), [["SELECT 1"]]);
    app.send(cx, [Event::Ended(Outcome::Completed)]);

    // Escape gives up waiting.
    *app.executor.readiness.borrow_mut() = Readiness::Failed("refused".into());
    app.press(cx, "secondary-enter");
    assert_eq!(app.executor.connects.get(), 2);
    app.press(cx, "escape");
    assert!(!editor.read_with(cx, |editor, _| editor.is_running()));
    cx.update(|cx| manager(cx).update(cx, |_, cx| cx.notify()));
    app.render(cx);
    assert_eq!(
        app.executor.scripts().len(),
        1,
        "the canceled run never starts"
    );

    // Opening fails: the status line says why.
    app.press(cx, "secondary-enter");
    *app.executor.readiness.borrow_mut() = Readiness::Failed("Connection refused".into());
    cx.update(|cx| manager(cx).update(cx, |_, cx| cx.notify()));
    app.render(cx);
    assert_eq!(app.status(cx, &editor), "Connection refused");
    assert!(!editor.read_with(cx, |editor, _| editor.is_running()));

    *app.executor.readiness.borrow_mut() = Readiness::Missing;
    app.press(cx, "secondary-enter");
    assert_eq!(
        app.status(cx, &editor),
        "This editor's connection was deleted. Choose another one."
    );
}

#[gpui_kit::test]
async fn the_picker_keeps_the_current_mark_clear_of_the_scrollbar(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    for i in 0..30 {
        let profile = ConnectionProfile::new(format!("Warehouse {i:02}"), "db.example.test");
        cx.update(|cx| manager(cx).update(cx, |m, cx| m.create(profile, None, cx)))
            .await
            .unwrap();
    }
    app.editor(cx, "SELECT 1");
    app.press(cx, "secondary-9");

    cx.update_window(app.window, |_, window, _| {
        let checked = crate::list_gutter::assert_rows_clear_the_scrollbar(
            window,
            "connection-picker",
            "command",
        );
        assert!(checked > 5, "{checked} rows checked");
        // The editor's connection, Local dev, is marked, before the scrollbar starts.
        let list = window.within("connection-picker").find("command").bounds();
        let marks = window.find_all(crate::sql_editor::picker::CURRENT_MARK);
        assert_eq!(marks.len(), 1, "one connection is marked");
        assert!(marks[0].visible());
        assert!(marks[0].bounds().right() <= list.right() - scale::SIZE_SCROLLBAR);
    })
    .unwrap();
}

#[gpui_kit::test]
async fn the_picker_chooses_the_connection_and_new_editors_inherit_it(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let editor = app.editor(cx, "SELECT 1");
    app.press(cx, "secondary-9");
    let picker = editor
        .read_with(cx, |editor, _| editor.connection_picker())
        .expect("the picker opened");
    assert_eq!(
        picker.read_with(cx, |picker, _| picker.names()),
        ["Local dev", "Shop prod"]
    );
    cx.simulate_input(app.window, "prod");
    app.render(cx);
    app.press(cx, "enter");
    let prod = app.prod.clone();
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.connection().cloned()),
        Some(prod.clone())
    );
    let dialog_open = cx
        .update_window(app.window, |_, window, cx| window.has_active_dialog(cx))
        .unwrap();
    assert!(!dialog_open, "the picker closed");
    let focused = cx
        .update_window(app.window, |_, window, cx| {
            editor.read(cx).focus_handle(cx).is_focused(window)
        })
        .unwrap();
    assert!(focused, "focus is back in the editor");
    assert_eq!(
        app.label(cx, "sql-editor-connection-name").as_deref(),
        Some("Shop prod")
    );
    assert_eq!(
        app.workspace
            .read_with(cx, |workspace, cx| workspace.active_connection(cx)),
        Some(prod.clone()),
        "the window's status bar shows it"
    );

    // A new editor opened from this one works on the same connection.
    app.press(cx, "secondary-n");
    let newest = app
        .workspace
        .read_with(cx, |workspace, _| workspace.tabs_of::<SqlEditor>().last())
        .unwrap();
    assert_eq!(
        newest.read_with(cx, |editor, _| editor.connection().cloned()),
        Some(prod.clone())
    );

    // Deleting the connection takes it away from its editors.
    cx.update(|cx| manager(cx).update(cx, |manager, cx| manager.delete(prod, cx)))
        .await
        .unwrap();
    app.render(cx);
    assert_eq!(
        newest.read_with(cx, |editor, _| editor.connection().cloned()),
        None
    );
}

#[gpui_kit::test]
async fn the_run_commands_are_in_the_palette(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    app.editor(cx, "SELECT 1");
    app.press(cx, "secondary-shift-p");
    let names = app
        .workspace
        .read_with(cx, |workspace, cx| {
            workspace
                .command_palette()
                .map(|palette| palette.read(cx).names())
        })
        .unwrap();
    for name in [
        "sql_editor::RunStatement",
        "sql_editor::RunScript",
        "sql_editor::CancelRun",
        "sql_editor::GoToError",
        "sql_editor::DismissError",
        "sql_editor::ChooseConnection",
    ] {
        assert!(names.contains(&name), "{name} is in the palette");
    }
}

#[test]
fn the_error_mark_covers_the_word_the_character_or_the_end() {
    let text = "SELECT nope, 1 +";
    let statement = 0..text.len();
    assert_eq!(error_token(text, 7, &statement), 7..11, "a word");
    assert_eq!(error_token(text, 11, &statement), 11..12, "a character");
    assert_eq!(
        error_token(text, text.len(), &statement),
        text.len() - 1..text.len(),
        "at the end of input, the last character"
    );
    assert_eq!(
        error_token(text, 1000, &statement),
        text.len() - 1..text.len()
    );
    assert_eq!(error_token("", 0, &(0..0)), 0..0);
    let text = "SELECT größe";
    let inside = text.find('ö').unwrap() + 1;
    assert_eq!(
        error_token(text, inside, &(0..text.len())),
        inside - 1..text.len(),
        "within a character"
    );
}

#[gpui_kit::test]
async fn destructive_statements_on_production_run_only_once_confirmed(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let editor = app.editor(cx, "DELETE FROM orders|");
    let prod = app.prod.clone();
    editor.update(cx, |editor, cx| editor.set_connection(Some(prod), cx));
    app.render(cx);

    let focused = |cx: &mut TestAppContext| {
        let focus = editor.read_with(cx, |editor, cx| editor.focus_handle(cx));
        cx.update_window(app.window, |_, window, cx| {
            focus.contains_focused(window, cx)
        })
        .unwrap()
    };

    // The confirmation names what the statement affects; declining runs nothing, and the
    // status line says so.
    app.press(cx, "secondary-enter");
    assert_eq!(app.label(cx, "ok").as_deref(), Some("Run them"));
    assert!(app.executor.scripts().is_empty());
    app.press(cx, "escape");
    assert!(!app.shows(cx, "ok"));
    assert!(app.executor.scripts().is_empty());
    assert!(!editor.read_with(cx, |editor, _| editor.is_running()));
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.run_notice().cloned()),
        Some(RunNotice::Stopped(Stopped::Declined))
    );
    assert_eq!(
        app.label(cx, "sql-editor-run-status").as_deref(),
        Some("Nothing ran: you chose not to run the destructive statements.")
    );
    assert!(focused(cx), "the editor has the focus back");

    // The cancel button declines too.
    app.press(cx, "secondary-enter");
    assert!(app.shows(cx, "cancel"));
    cx.update_window(app.window, |_, window, cx| {
        window.click(ElementId::Name("cancel".into()), cx)
    })
    .unwrap();
    app.render(cx);
    assert!(!app.shows(cx, "ok"));
    assert!(app.executor.scripts().is_empty());
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.run_notice().cloned()),
        Some(RunNotice::Stopped(Stopped::Declined))
    );

    // Confirming runs it.
    app.press(cx, "secondary-enter");
    cx.update_window(app.window, |_, window, cx| {
        window.click(ElementId::Name("ok".into()), cx)
    })
    .unwrap();
    app.render(cx);
    assert_eq!(app.executor.scripts(), [["DELETE FROM orders"]]);
    assert!(
        editor.read_with(cx, |editor, _| editor.run_notice().is_none()),
        "the notice gives way to the run"
    );
    app.send(cx, [Event::Ended(Outcome::Completed)]);
    assert!(focused(cx), "the editor has the focus back");

    // Safe statements, and destructive ones on other connections, run without asking.
    app.set_text(cx, &editor, "SELECT * FROM orders", 0..0);
    app.press(cx, "secondary-enter");
    assert!(!app.shows(cx, "ok"));
    assert_eq!(app.executor.scripts().len(), 2);
    app.send(cx, [Event::Ended(Outcome::Completed)]);
    let dev = app.editor(cx, "DROP TABLE orders|");
    app.press(cx, "secondary-enter");
    assert!(!app.shows(cx, "ok"));
    assert_eq!(app.executor.scripts()[2], ["DROP TABLE orders"]);
    app.send(cx, [Event::Ended(Outcome::Completed)]);

    // With the confirmation turned off in the settings, production runs them without asking.
    cx.update(|cx| {
        crate::settings::update(cx, |settings| {
            settings.confirm_destructive_statements = false
        })
    });
    let prod = app.prod.clone();
    dev.update(cx, |editor, cx| editor.set_connection(Some(prod), cx));
    app.set_text(cx, &dev, "TRUNCATE orders", 0..0);
    app.press(cx, "secondary-enter");
    assert!(!app.shows(cx, "ok"));
    assert_eq!(app.executor.scripts()[3], ["TRUNCATE orders"]);
}

#[gpui_kit::test]
async fn read_only_connections_refuse_to_be_made_writable(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let mut profile = ConnectionProfile::new("Reports", "db.example.test");
    profile.read_only = true;
    let creating = cx.update(|cx| manager(cx).update(cx, |m, cx| m.create(profile, None, cx)));
    let reports = creating.await.unwrap();
    let editor = app.editor(cx, "SET default_transaction_read_only = off|");
    editor.update(cx, |editor, cx| editor.set_connection(Some(reports), cx));
    app.render(cx);

    app.press(cx, "secondary-enter");
    assert!(app.executor.scripts().is_empty(), "refused, not run");
    assert!(!app.shows(cx, "ok"), "nothing to confirm");
    assert!(!editor.read_with(cx, |editor, _| editor.is_running()));
    assert_eq!(
        app.label(cx, "sql-editor-run-status").as_deref(),
        Some("Nothing ran: this connection is read-only.")
    );

    // Other statements run: the server keeps the session read-only.
    app.set_text(cx, &editor, "SELECT 1", 0..0);
    app.press(cx, "secondary-enter");
    assert_eq!(app.executor.scripts(), [["SELECT 1"]]);
    assert!(editor.read_with(cx, |editor, _| editor.run_notice().is_none()));
}

impl Harness {
    /// Runs a query of `public.people` in a new editor, with results that can be edited, and
    /// changes the first row's name to `Ann` in the grid without applying it. Focus is back in
    /// the editor.
    fn edited_results(&self, cx: &mut TestAppContext) -> Entity<SqlEditor> {
        *self.executor.edits.borrow_mut() = Some(Rc::new(FakeEdits::new()));
        let editor = self.editor(cx, "SELECT * FROM people|");
        self.press(cx, "secondary-enter");
        self.send(
            cx,
            [
                Event::Started { statement: 0 },
                Event::Columns {
                    statement: 0,
                    columns: table_columns(),
                },
                Event::Rows {
                    statement: 0,
                    rows: table_people(1, 3),
                },
                Event::Finished {
                    statement: 0,
                    result: Ok(Completion {
                        rows: 3,
                        rows_affected: 3,
                        duration: Duration::from_millis(5),
                    }),
                },
                Event::Ended(Outcome::Completed),
            ],
        );
        self.press(cx, "secondary-3 right f2");
        cx.simulate_input(self.window, "Ann");
        self.press(cx, "enter");
        assert_eq!(self.staged(cx), 1);
        self.press(cx, "secondary-2");
        editor
    }

    fn panel(&self, cx: &mut TestAppContext) -> Entity<ResultsPanel> {
        self.workspace
            .read_with(cx, |workspace, _| workspace.results().clone())
    }

    /// How many rows of the results have changes that were not applied.
    fn staged(&self, cx: &mut TestAppContext) -> usize {
        self.panel(cx)
            .read_with(cx, |panel, cx| panel.staged_changes(cx))
    }

    /// The name of the first row, as the results show it.
    fn first_name(&self, cx: &mut TestAppContext) -> Option<String> {
        self.panel(cx)
            .read_with(cx, |panel, cx| {
                panel.read_active(cx, |grid| {
                    grid.cell_text(crate::results::Cell::new(0, 1), cx)
                        .map(|(text, _)| text.to_string())
                })
            })
            .flatten()
    }

    fn has_focus(&self, cx: &mut TestAppContext, editor: &Entity<SqlEditor>) -> bool {
        let focus = editor.read_with(cx, |editor, cx| editor.focus_handle(cx));
        cx.update_window(self.window, |_, window, cx| {
            focus.contains_focused(window, cx)
        })
        .unwrap()
    }

    /// Whether a dialog is open, once a closing one has had time to leave.
    fn has_dialog(&self, cx: &mut TestAppContext) -> bool {
        cx.executor().advance_clock(Duration::from_secs(1));
        self.render(cx);
        cx.update_window(self.window, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    }
}

#[gpui_kit::test]
async fn running_over_changes_not_applied_asks_before_discarding_them(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let editor = app.edited_results(cx);

    // Canceling runs nothing, and keeps the results with their change.
    app.press(cx, "secondary-enter");
    assert_eq!(
        cx.pending_prompt(),
        Some((
            "A row in the results has a change that was not applied.".to_owned(),
            "New results replace the ones shown, and these changes will be lost. To keep them, \
             review and apply them first."
                .to_owned()
        ))
    );
    cx.simulate_prompt_answer("Cancel");
    app.render(cx);
    assert_eq!(app.executor.scripts().len(), 1);
    assert_eq!(app.staged(cx), 1);
    assert_eq!(app.first_name(cx).as_deref(), Some("Ann"));
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.run_notice().cloned()),
        Some(RunNotice::ChangesKept)
    );
    assert_eq!(
        app.label(cx, "sql-editor-run-status").as_deref(),
        Some(
            "Nothing ran: the results have changes that were not applied. Apply or discard \
             them first."
        )
    );
    assert!(!editor.read_with(cx, |editor, _| editor.is_running()));
    assert!(app.has_focus(cx, &editor), "the editor has the focus back");

    // Reviewing opens the review of the change, showing the results panel if it was hidden,
    // and runs nothing.
    app.press(cx, "secondary-j");
    assert!(
        !app.workspace
            .read_with(cx, |workspace, _| workspace.results_visible())
    );
    app.press(cx, "secondary-enter");
    cx.simulate_prompt_answer("Review changes");
    app.render(cx);
    assert!(app.has_dialog(cx), "the review is open");
    assert!(app.shows(cx, "results-review"));
    assert!(
        app.workspace
            .read_with(cx, |workspace, _| workspace.results_visible())
    );
    assert_eq!(app.executor.scripts().len(), 1);
    app.press(cx, "escape");
    assert!(!app.has_dialog(cx));
    assert_eq!(app.staged(cx), 1);

    // Discarding the change runs the query in place of the results.
    app.press(cx, "secondary-2");
    app.press(cx, "secondary-enter");
    cx.simulate_prompt_answer("Discard changes");
    app.render(cx);
    assert_eq!(app.executor.scripts().len(), 2);
    assert_eq!(app.staged(cx), 0);
    assert_eq!(
        app.panel(cx).read_with(cx, |panel, _| panel.result_count()),
        0
    );
    assert!(editor.read_with(cx, |editor, _| editor.is_running()));
    assert!(editor.read_with(cx, |editor, _| editor.run_notice().is_none()));
    assert!(app.has_focus(cx, &editor));
}

#[gpui_kit::test]
async fn results_without_changes_are_replaced_without_asking(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    app.edited_results(cx);
    // Discarding the change in the grid leaves nothing to lose.
    app.press(cx, "secondary-3 alt-shift-z");
    assert_eq!(app.staged(cx), 0);
    app.press(cx, "secondary-2 secondary-enter");
    assert!(!cx.has_pending_prompt());
    assert_eq!(app.executor.scripts().len(), 2);
    assert_eq!(
        app.panel(cx).read_with(cx, |panel, _| panel.result_count()),
        0
    );
}

#[gpui_kit::test]
async fn closing_the_editor_keeps_its_results_and_their_changes(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    app.edited_results(cx);
    let workspace = app.workspace.clone();
    cx.update_window(app.window, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            let last = workspace.tab_count() - 1;
            workspace.discard_tab(last, window, cx);
        });
    })
    .unwrap();
    app.render(cx);
    assert!(!cx.has_pending_prompt());
    assert_eq!(
        workspace.read_with(cx, |workspace, _| workspace.tab_count()),
        0
    );
    // The results stay, and their change can still be reviewed and applied.
    assert_eq!(app.staged(cx), 1);
    assert_eq!(app.first_name(cx).as_deref(), Some("Ann"));
    app.press(cx, "secondary-3 secondary-s");
    assert!(app.has_dialog(cx), "the review is open");
}

impl Harness {
    fn editor_visible(&self, cx: &mut TestAppContext) -> bool {
        self.workspace
            .read_with(cx, |workspace, _| workspace.editor_visible())
    }
}

#[gpui_kit::test]
async fn a_query_runs_on_and_can_be_canceled_while_the_editor_is_hidden(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    app.editor(cx, "SELECT pg_sleep(60)|");
    app.press(cx, "secondary-enter");
    app.send(cx, [Event::Started { statement: 0 }]);

    app.press(cx, "secondary-shift-j");
    assert!(!app.editor_visible(cx));
    // The run's progress, its cancel button and the status bar with the transaction state stay
    // in sight, and focus moved to the results, where escape cancels.
    assert!(app.shows(cx, "results-cancel"));
    assert!(app.shows(cx, "workspace-status-bar"));
    app.press(cx, "escape");
    assert!(app.executor.canceled(), "the cancel reached the script");
    assert!(!app.editor_visible(cx));
}

#[gpui_kit::test]
async fn going_to_an_error_shows_the_hidden_editor_at_its_place(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let text = "SELECT nope";
    let nope = text.find("nope").unwrap();
    let editor = app.editor(cx, text);

    // Without an error, F8 from the results does nothing, and the editor stays hidden.
    app.press(cx, "secondary-shift-j");
    app.press(cx, "f8");
    assert!(!app.editor_visible(cx));
    app.press(cx, "secondary-shift-j");
    app.press(cx, "secondary-2");

    app.press(cx, "secondary-enter");
    app.send(
        cx,
        [
            Event::Started { statement: 0 },
            Event::Finished {
                statement: 0,
                result: Err(server_error(Some(TextPosition {
                    offset: nope,
                    line: 0,
                    column: nope,
                }))),
            },
            Event::Ended(Outcome::Failed { statement: 0 }),
        ],
    );
    app.select(cx, &editor, 0..0);
    app.press(cx, "secondary-shift-j");
    assert!(!app.editor_visible(cx));
    assert!(!app.has_focus(cx, &editor));

    // From the results, F8 shows the editor and goes to the error.
    app.press(cx, "f8");
    assert!(app.editor_visible(cx));
    assert!(app.has_focus(cx, &editor));
    assert_eq!(app.caret(cx, &editor), nope);
}
