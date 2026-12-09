//! Running statements from the SQL editor against a real PostgreSQL server: the statement at
//! the cursor, errors in the middle of a script, cancel, manual commit, and the confirmation of
//! destructive statements on a protected connection. The UI runs
//! headless; the connection, the query engine and the server are real.

// The harness below is shared by the tests, which clippy doesn't count as test code; a failed
// setup step should fail the test loudly.
#![allow(clippy::unwrap_used)]

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, ElementId, Entity, Focusable as _, TestAppContext,
};
use sextant_core::connection::{ConnectionProfile, Environment, ProfileId, SslMode};
use sextant_core::secret::Secret;
use sextant_core::transaction::TransactionState;
use sextant_pg::test_support::TestDatabase;
use sextant_pg::{ConnectParams, Outcome};
use sextant_store::keychain::{Keychain, KeychainError};
use sextant_store::profiles::PROFILES_FILE;
use sextant_ui::connections::{self, SessionState};
use sextant_ui::sql_editor::SqlEditor;
use sextant_ui::sql_editor::run::Phase;
use sextant_ui::workspace::Workspace;
use tempfile::TempDir;

/// A keychain with the test database's password for every connection.
struct Passwords(Secret);

impl Keychain for Passwords {
    fn get(&self, _: &str) -> Result<Option<Secret>, KeychainError> {
        Ok(Some(self.0.clone()))
    }

    fn set(&self, _: &str, _: &Secret) -> Result<(), KeychainError> {
        Ok(())
    }

    fn delete(&self, _: &str) -> Result<(), KeychainError> {
        Ok(())
    }
}

/// A test database, with the Tokio runtime its container needs while it lives.
struct Database {
    runtime: tokio::runtime::Runtime,
    db: Option<TestDatabase>,
}

impl Database {
    fn create() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let db = runtime.block_on(TestDatabase::create()).unwrap();
        Self {
            runtime,
            db: Some(db),
        }
    }

    fn params(&self) -> ConnectParams {
        self.db.as_ref().unwrap().connect_params()
    }

    fn profile(&self) -> ConnectionProfile {
        let params = self.params();
        let mut profile = ConnectionProfile::new("Test database", params.host.clone());
        profile.port = params.port;
        profile.database = params.database.clone();
        profile.user = params.user.clone();
        profile.tls.mode = SslMode::Disable;
        profile.save_password = true;
        profile
    }
}

impl Database {
    /// Whether another session sees the table `name`: only once it is committed.
    fn table_exists(&self, name: &str) -> bool {
        let db = self.db.as_ref().unwrap();
        self.runtime.block_on(async {
            let client = db.connect().await.unwrap();
            client
                .query_one("SELECT to_regclass($1) IS NOT NULL", &[&name])
                .await
                .unwrap()
                .get(0)
        })
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        let db = self.db.take();
        self.runtime.block_on(async move { drop(db) });
    }
}

struct Harness {
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
    connection: ProfileId,
    _dir: TempDir,
}

impl Harness {
    async fn open(cx: &mut TestAppContext, db: &Database) -> Self {
        Self::open_with(cx, db, db.profile()).await
    }

    /// Opens the main window with `profile`, a connection to the test database, saved.
    async fn open_with(cx: &mut TestAppContext, db: &Database, profile: ConnectionProfile) -> Self {
        // Connections run on the pg crate's own threads; the test waits for them.
        cx.executor().allow_parking();
        cx.update(sextant_ui::init);
        let dir = tempfile::tempdir().unwrap();
        let password = db.params().password.unwrap_or_else(|| Secret::new(""));
        let path = dir.path().join(PROFILES_FILE);
        cx.update(|cx| connections::load(path, move || Passwords(password), cx))
            .await;
        let connection = cx
            .update(|cx| {
                connections::manager(cx).update(cx, |manager, cx| manager.create(profile, None, cx))
            })
            .await
            .unwrap();
        let (window, workspace) = cx.update(sextant_ui::open_main_window).await.unwrap();
        let harness = Self {
            window,
            workspace,
            connection,
            _dir: dir,
        };
        harness.render(cx);
        harness
    }

    fn render(&self, cx: &mut TestAppContext) {
        cx.run_until_parked();
        cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        cx.simulate_keystrokes(self.window, keys);
        self.render(cx);
    }

    /// Opens an editor on the test database, with `text` and the caret at the `|` in it.
    fn editor(&self, cx: &mut TestAppContext, marked: &str) -> Entity<SqlEditor> {
        self.press(cx, "secondary-n");
        let editor = self
            .workspace
            .read_with(cx, |workspace, _| workspace.tabs_of::<SqlEditor>().last())
            .unwrap();
        let connection = self.connection.clone();
        editor.update(cx, |editor, cx| editor.set_connection(Some(connection), cx));
        self.set_text(cx, &editor, marked);
        editor
    }

    fn set_text(&self, cx: &mut TestAppContext, editor: &Entity<SqlEditor>, marked: &str) {
        let caret = marked.find('|').unwrap_or(marked.len());
        let text = marked.replacen('|', "", 1);
        let state = editor.read_with(cx, |editor, _| editor.editor().clone());
        cx.update_window(self.window, |_, window, cx| {
            state.update(cx, |state, cx| {
                state.set_value(text, window, cx);
                state.set_selected_range(caret..caret, cx);
            });
        })
        .unwrap();
        self.render(cx);
    }

    /// Whether the element `id` is shown.
    fn shows(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let id = ElementId::Name(id.to_owned().into());
        cx.update_window(self.window, |_, window, _| window.try_find(id).is_some())
            .unwrap()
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

    fn caret(&self, cx: &mut TestAppContext, editor: &Entity<SqlEditor>) -> usize {
        editor.read_with(cx, |editor, cx| editor.editor().read(cx).cursor())
    }

    fn status(&self, cx: &mut TestAppContext, editor: &Entity<SqlEditor>) -> String {
        editor.read_with(cx, |editor, cx| editor.run_status(cx).to_string())
    }
}

/// Waits until `done` holds for `entity`, re-checking each time the entity changes.
async fn wait_until<T: 'static>(
    cx: &mut TestAppContext,
    entity: &Entity<T>,
    mut done: impl FnMut(&T, &App) -> bool,
) {
    let (changed, mut changes) = tokio::sync::mpsc::unbounded_channel();
    let _observing = cx.update(|cx| {
        cx.observe(entity, move |_, _| {
            changed.send(()).ok();
        })
    });
    loop {
        cx.run_until_parked();
        if cx.update(|cx| done(entity.read(cx), cx)) {
            return;
        }
        changes.recv().await;
    }
}

/// Waits until the editor's run has ended, and returns how it ended.
async fn ended(cx: &mut TestAppContext, editor: &Entity<SqlEditor>) -> Phase {
    wait_until(cx, editor, |editor, _| {
        !editor.is_running() && editor.last_run().is_some_and(|run| run.is_ended())
    })
    .await;
    editor.read_with(cx, |editor, _| editor.last_run().unwrap().phase().clone())
}

#[gpui_kit::test]
async fn the_statement_at_the_cursor_runs_after_its_connection_opens(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx, &db).await;
    let editor = app.editor(
        cx,
        "SELECT 1;\nSELECT g FROM generate_series(1, 3) AS g|;\n",
    );

    // The connection isn't open: running opens it, and focus stays in the editor.
    app.press(cx, "secondary-enter");
    assert_eq!(ended(cx, &editor).await, Phase::Ended(Outcome::Completed));
    app.render(cx);
    let status = app.status(cx, &editor);
    assert!(status.starts_with("3 rows in "), "{status}");
    let panel = app
        .workspace
        .read_with(cx, |workspace, _| workspace.results().clone());
    let fetched = panel.read_with(cx, |panel, cx| {
        panel.read_active(cx, |grid| grid.set().fetched())
    });
    assert_eq!(fetched, Some(3), "the rows are in the results grid");
    let state = cx.update(|cx| {
        connections::manager(cx)
            .read(cx)
            .state(&app.connection)
            .cloned()
    });
    assert!(matches!(state, Some(SessionState::Open(_))));
    let focused = cx
        .update_window(app.window, |_, window, cx| {
            editor.read(cx).focus_handle(cx).is_focused(window)
        })
        .unwrap();
    assert!(focused, "the connection's tab didn't take focus");
    let connection = app.connection.clone();
    assert!(
        app.workspace
            .read_with(cx, |workspace, _| workspace.connection_tab(&connection))
            .is_none()
    );
}

#[gpui_kit::test]
async fn an_error_in_the_middle_of_a_script_moves_the_cursor_to_it(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx, &db).await;
    let script = "CREATE TEMP TABLE t (note text);\n\n-- the next one fails\nSELECT note,\n       nope\n  FROM t;\nSELECT 3;";
    let editor = app.editor(cx, script);

    app.press(cx, "secondary-shift-enter");
    assert_eq!(
        ended(cx, &editor).await,
        Phase::Ended(Outcome::Failed { statement: 1 })
    );
    app.render(cx);
    let nope = script.find("nope").unwrap();
    assert_eq!(app.caret(cx, &editor), nope, "the cursor is on the error");
    let marks = editor.read_with(cx, |editor, cx| editor.error_marks(cx));
    assert_eq!(marks.1, Some(nope..nope + 4));
    let (code, place) = editor.read_with(cx, |editor, cx| {
        let error = editor.run_error().unwrap();
        (
            error.error.server().unwrap().code.clone(),
            editor.error_place(cx).to_string(),
        )
    });
    assert_eq!(code, "42703", "undefined column");
    assert_eq!(place, "Statement 2 of 3, line 5, column 8");

    // The statement at the cursor alone maps to the whole text too.
    let caret = script.find("FROM t").unwrap();
    let state = editor.read_with(cx, |editor, _| editor.editor().clone());
    state.update(cx, |state, cx| state.set_selected_range(caret..caret, cx));
    app.press(cx, "secondary-enter");
    assert_eq!(
        ended(cx, &editor).await,
        Phase::Ended(Outcome::Failed { statement: 0 })
    );
    app.render(cx);
    assert_eq!(app.caret(cx, &editor), nope);
    let place = editor.read_with(cx, |editor, cx| editor.error_place(cx).to_string());
    assert_eq!(place, "Line 5, column 8");
}

#[gpui_kit::test]
async fn escape_cancels_a_running_query_and_the_session_stays_usable(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx, &db).await;
    let editor = app.editor(cx, "SELECT pg_sleep(600)|");

    app.press(cx, "secondary-enter");
    wait_until(cx, &editor, |editor, _| {
        editor
            .last_run()
            .is_some_and(|run| matches!(run.phase(), Phase::Running { .. }))
    })
    .await;
    app.press(cx, "escape");
    assert_eq!(ended(cx, &editor).await, Phase::Ended(Outcome::Canceled));
    app.render(cx);
    let status = app.status(cx, &editor);
    assert!(status.starts_with("Canceled after "), "{status}");
    assert!(editor.read_with(cx, |editor, _| editor.run_error().is_none()));

    // The same session runs the next statement.
    app.set_text(cx, &editor, "SELECT 42|");
    app.press(cx, "secondary-enter");
    assert_eq!(ended(cx, &editor).await, Phase::Ended(Outcome::Completed));
    app.render(cx);
    let status = app.status(cx, &editor);
    assert!(status.starts_with("1 row in "), "{status}");
}

#[gpui_kit::test]
async fn with_auto_commit_off_the_editors_changes_wait_for_commit(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx, &db).await;
    let editor = app.editor(cx, "SELECT 1|");
    app.press(cx, "secondary-enter");
    assert_eq!(ended(cx, &editor).await, Phase::Ended(Outcome::Completed));

    // The transaction commands act on the editor's connection.
    app.press(cx, "secondary-alt-x a");
    let manager = cx.update(|cx| connections::manager(cx));
    let connection = app.connection.clone();
    let options = manager.read_with(cx, |manager, _| manager.execute_options(&connection));
    assert!(!options.auto_commit);

    app.set_text(
        cx,
        &editor,
        "CREATE TABLE notes (id int); INSERT INTO notes VALUES (1)|",
    );
    app.press(cx, "secondary-shift-enter");
    assert_eq!(ended(cx, &editor).await, Phase::Ended(Outcome::Completed));
    let state = |cx: &mut TestAppContext| {
        manager.read_with(cx, |manager, _| {
            manager.transaction(&connection).map(|status| status.state)
        })
    };
    assert_eq!(state(cx), Some(TransactionState::InTransaction));
    assert!(!db.table_exists("notes"), "nothing is committed yet");
    // The status bar shows the open transaction and its changes.
    wait_until(cx, &manager, |manager, _| {
        manager
            .transaction(&connection)
            .is_some_and(|status| status.changes == Some(true))
    })
    .await;
    app.render(cx);
    let shown = app
        .label(cx, "workspace-status-transaction")
        .unwrap_or_default();
    assert!(
        shown.contains("Manual commit") && shown.contains("uncommitted changes"),
        "{shown}"
    );

    // Rolling back from the keyboard undoes both statements.
    app.press(cx, "secondary-alt-x r");
    wait_until(cx, &manager, |manager, _| {
        manager
            .transaction(&connection)
            .is_some_and(|status| status.state == TransactionState::Idle && status.ending.is_none())
    })
    .await;
    assert!(!db.table_exists("notes"));

    // Committing keeps them.
    app.press(cx, "secondary-shift-enter");
    assert_eq!(ended(cx, &editor).await, Phase::Ended(Outcome::Completed));
    app.press(cx, "secondary-alt-x c");
    wait_until(cx, &manager, |manager, _| {
        manager
            .transaction(&connection)
            .is_some_and(|status| status.state == TransactionState::Idle && status.ending.is_none())
    })
    .await;
    assert!(db.table_exists("notes"));
}

#[gpui_kit::test]
async fn a_declined_drop_on_production_leaves_the_table_in_place(cx: &mut TestAppContext) {
    let db = Database::create();
    let mut profile = db.profile();
    profile.environment = Some(Environment::Production);
    let app = Harness::open_with(cx, &db, profile).await;
    let editor = app.editor(cx, "CREATE TABLE keep_me (id int)|");
    app.press(cx, "secondary-enter");
    assert_eq!(ended(cx, &editor).await, Phase::Ended(Outcome::Completed));
    assert!(db.table_exists("keep_me"));

    // The editor asks first; declining runs nothing, and the status line says so.
    app.set_text(cx, &editor, "DROP TABLE keep_me|");
    app.press(cx, "secondary-enter");
    assert!(app.shows(cx, "ok"), "the confirmation is open");
    app.press(cx, "escape");
    assert!(!app.shows(cx, "ok"));
    assert!(!editor.read_with(cx, |editor, _| editor.is_running()));
    assert_eq!(
        app.status(cx, &editor),
        "Nothing ran: you chose not to run the destructive statements."
    );
    assert!(db.table_exists("keep_me"), "the table is still there");

    // Confirming drops it.
    app.press(cx, "secondary-enter");
    cx.update_window(app.window, |_, window, cx| {
        window.click(ElementId::Name("ok".into()), cx)
    })
    .unwrap();
    app.render(cx);
    assert_eq!(ended(cx, &editor).await, Phase::Ended(Outcome::Completed));
    assert!(!db.table_exists("keep_me"));
}
