//! The query history of statements run against a real PostgreSQL server: what each statement
//! recorded, how it ended, and that a connection that keeps no history records nothing. The UI
//! runs headless and the history database is in memory; the connection, the query engine and
//! the server are real.

// The harness below is shared by the tests, which clippy doesn't count as test code; a failed
// setup step should fail the test loudly.
#![allow(clippy::unwrap_used)]

use std::time::SystemTime;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, TestAppContext};
use sextant_core::connection::{ConnectionProfile, ProfileId, SslMode};
use sextant_core::secret::Secret;
use sextant_pg::test_support::TestDatabase;
use sextant_pg::{ConnectParams, Outcome};
use sextant_store::keychain::{Keychain, KeychainError};
use sextant_store::profiles::PROFILES_FILE;
use sextant_store::queries::{HistoryEntry, HistoryFilter, Status};
use sextant_ui::connections;
use sextant_ui::queries;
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

    fn profile(&self, name: &str, keep_history: bool) -> ConnectionProfile {
        let params = self.params();
        let mut profile = ConnectionProfile::new(name, params.host.clone());
        profile.port = params.port;
        profile.database = params.database.clone();
        profile.user = params.user.clone();
        profile.tls.mode = SslMode::Disable;
        profile.save_password = true;
        profile.keep_history = keep_history;
        profile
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
    _dir: TempDir,
}

impl Harness {
    async fn open(cx: &mut TestAppContext, db: &Database) -> Self {
        // Connections run on the pg crate's own threads; the test waits for them.
        cx.executor().allow_parking();
        cx.update(sextant_ui::init);
        cx.update(queries::open_in_memory).await;
        let dir = tempfile::tempdir().unwrap();
        let password = db.params().password.unwrap_or_else(|| Secret::new(""));
        let path = dir.path().join(PROFILES_FILE);
        cx.update(|cx| connections::load(path, move || Passwords(password), cx))
            .await;
        let (window, workspace) = cx.update(sextant_ui::open_main_window).await.unwrap();
        let harness = Self {
            window,
            workspace,
            _dir: dir,
        };
        harness.render(cx);
        harness
    }

    async fn connection(&self, cx: &mut TestAppContext, profile: ConnectionProfile) -> ProfileId {
        cx.update(|cx| {
            connections::manager(cx).update(cx, |manager, cx| manager.create(profile, None, cx))
        })
        .await
        .unwrap()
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

    /// Opens an editor on `connection`, with `text` and the caret at its end.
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
            .unwrap();
        let connection = connection.clone();
        editor.update(cx, |editor, cx| editor.set_connection(Some(connection), cx));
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

/// The whole history, oldest first.
async fn history(cx: &mut TestAppContext) -> Vec<HistoryEntry> {
    let search = cx.update(|cx| {
        queries::library(cx)
            .read(cx)
            .search_history(HistoryFilter::default(), 100, cx)
    });
    let mut entries = search.await.unwrap().entries;
    entries.reverse();
    entries
}

#[gpui_kit::test]
async fn every_statement_run_is_recorded_with_how_it_ended(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx, &db).await;
    let connection = app.connection(cx, db.profile("Test database", true)).await;
    let started = SystemTime::now();
    let script = "CREATE TEMP TABLE item (n int);\n\
                  INSERT INTO item SELECT generate_series(1, 5);\n\
                  SELECT n FROM item WHERE n > 2;\n\
                  SELECT nope FROM item;\n\
                  SELECT 1;";
    let editor = app.editor(cx, &connection, script);

    app.press(cx, "secondary-shift-enter");
    assert_eq!(
        ended(cx, &editor).await,
        Phase::Ended(Outcome::Failed { statement: 3 })
    );
    app.render(cx);

    let entries = history(cx).await;
    let found: Vec<(&str, Status, Option<u64>)> = entries
        .iter()
        .map(|entry| (entry.sql.as_str(), entry.status, entry.rows))
        .collect();
    // The statement after the error never ran, so it isn't in the history.
    assert_eq!(
        found,
        [
            ("CREATE TEMP TABLE item (n int)", Status::Succeeded, Some(0)),
            (
                "INSERT INTO item SELECT generate_series(1, 5)",
                Status::Succeeded,
                Some(5)
            ),
            ("SELECT n FROM item WHERE n > 2", Status::Succeeded, Some(3)),
            ("SELECT nope FROM item", Status::Failed, None),
        ]
    );
    for entry in &entries {
        assert_eq!(entry.connection, connection);
        assert!(entry.executed_at >= started);
    }
    let error = entries[3].error.as_deref().unwrap();
    assert!(error.contains("nope"), "{error}");
}

#[gpui_kit::test]
async fn a_canceled_statement_is_recorded_as_canceled(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx, &db).await;
    let connection = app.connection(cx, db.profile("Test database", true)).await;
    let editor = app.editor(cx, &connection, "SELECT pg_sleep(600)");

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

    let entries = history(cx).await;
    let [entry] = entries.as_slice() else {
        panic!("one entry: {entries:?}");
    };
    assert_eq!(entry.sql, "SELECT pg_sleep(600)");
    assert_eq!(entry.status, Status::Canceled);
}

#[gpui_kit::test]
async fn a_connection_that_keeps_no_history_records_nothing(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx, &db).await;
    let private = app.connection(cx, db.profile("Private", false)).await;
    let kept = app.connection(cx, db.profile("Kept", true)).await;

    let editor = app.editor(cx, &private, "SELECT 'private'");
    app.press(cx, "secondary-enter");
    assert_eq!(ended(cx, &editor).await, Phase::Ended(Outcome::Completed));
    let editor = app.editor(cx, &kept, "SELECT 'kept'");
    app.press(cx, "secondary-enter");
    assert_eq!(ended(cx, &editor).await, Phase::Ended(Outcome::Completed));
    app.render(cx);

    let texts: Vec<String> = history(cx)
        .await
        .into_iter()
        .map(|entry| entry.sql)
        .collect();
    assert_eq!(texts, ["SELECT 'kept'"]);
}
