//! Editing rows in the results grid against a real PostgreSQL server: the result of a query is
//! found to be editable through the connection's metadata session, the changes are made from
//! the keyboard, reviewed and applied in one transaction, and a failing change rolls back
//! without breaking the user's own transaction. A table's data opened from the schema browser
//! is edited the same way. The UI runs headless; the connections are real.

// The harness below is shared by the tests, which clippy doesn't count as test code; a failed
// setup step should fail the test loudly.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, Focusable as _, TestAppContext};
use sextant_core::connection::{ConnectionProfile, ProfileId, SslMode};
use sextant_core::secret::Secret;
use sextant_core::transaction::TransactionState;
use sextant_core::value::Value;
use sextant_pg::sql::Script;
use sextant_pg::test_support::TestDatabase;
use sextant_pg::{Connection, Execution};
use sextant_store::keychain::{Keychain, KeychainError};
use sextant_store::profiles::PROFILES_FILE;
use sextant_ui::connections::{self, ConnectionManager, SessionState};
use sextant_ui::results::editing::{Editability, ManagerBackend};
use sextant_ui::results::{Cell, ResultsPanel};
use sextant_ui::sql_editor::SqlEditor;
use sextant_ui::workspace::Workspace;
use tempfile::TempDir;

#[derive(Clone, Default)]
struct FakeKeychain(Arc<Mutex<HashMap<String, Secret>>>);

impl Keychain for FakeKeychain {
    fn get(&self, account: &str) -> Result<Option<Secret>, KeychainError> {
        Ok(self.0.lock().unwrap().get(account).cloned())
    }

    fn set(&self, account: &str, secret: &Secret) -> Result<(), KeychainError> {
        self.0
            .lock()
            .unwrap()
            .insert(account.into(), secret.clone());
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<(), KeychainError> {
        self.0.lock().unwrap().remove(account);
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

    /// The database as a saved profile, without a password.
    fn profile(&self, name: &str) -> ConnectionProfile {
        let params = self.db.as_ref().unwrap().connect_params();
        let mut profile = ConnectionProfile::new(name, params.host.clone());
        profile.port = params.port;
        profile.database = params.database.clone();
        profile.user = params.user.clone();
        profile.tls.mode = SslMode::Disable;
        profile
    }

    fn password(&self) -> Secret {
        let params = self.db.as_ref().unwrap().connect_params();
        params.password.unwrap()
    }

    /// The committed rows of `query`, which returns text, as another session sees them.
    fn rows(&self, query: &str) -> Vec<Vec<Option<String>>> {
        let db = self.db.as_ref().unwrap();
        self.runtime.block_on(async {
            let client = db.connect().await.unwrap();
            client
                .query(query, &[])
                .await
                .unwrap()
                .iter()
                .map(|row| (0..row.len()).map(|i| row.get(i)).collect())
                .collect()
        })
    }

    /// Runs `sql` on another session, before the app connects.
    fn execute(&self, sql: &str) {
        let db = self.db.as_ref().unwrap();
        self.runtime.block_on(async {
            let client = db.connect().await.unwrap();
            client.batch_execute(sql).await.unwrap();
        });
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
    panel: Entity<ResultsPanel>,
    _dir: TempDir,
}

impl Harness {
    async fn open(cx: &mut TestAppContext) -> Self {
        // Connections run on the pg crate's own threads; the test waits for them.
        cx.executor().allow_parking();
        cx.update(sextant_ui::init);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PROFILES_FILE);
        cx.update(|cx| connections::load(path, FakeKeychain::default, cx))
            .await;
        let (window, workspace) = cx.update(sextant_ui::open_main_window).await.unwrap();
        let panel = workspace.read_with(cx, |workspace, _| workspace.results().clone());
        let harness = Self {
            window,
            workspace,
            panel,
            _dir: dir,
        };
        harness.render(cx);
        harness
    }

    /// Saves `profile`, opens its connection and waits until it is open.
    async fn connect(
        &self,
        cx: &mut TestAppContext,
        db: &Database,
        profile: ConnectionProfile,
    ) -> (ProfileId, Arc<Connection>) {
        let password = Some(db.password());
        let creating = cx.update(|cx| {
            manager(cx).update(cx, |manager, cx| manager.create(profile, password, cx))
        });
        let id = creating.await.unwrap();
        let origin = Some(self.window);
        let opening = cx.update(|cx| {
            manager(cx).update(cx, |manager, cx| manager.open(id.clone(), None, origin, cx))
        });
        opening.await;
        self.render(cx);
        let connection = match cx.update(|cx| manager(cx).read(cx).state(&id).cloned()) {
            Some(SessionState::Open(connection)) => Some(connection),
            _ => None,
        };
        // The connection opened.
        let connection = connection.unwrap();
        (id, connection)
    }

    fn render(&self, cx: &mut TestAppContext) {
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
                .unwrap();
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

    /// Edits the cell under the cursor in place to `text`.
    fn edit(&self, cx: &mut TestAppContext, text: &str) {
        self.press(cx, "f2");
        self.type_text(cx, text);
        self.press(cx, "enter");
    }

    /// Runs `sql` on the user session, as the editor does, to the end.
    async fn run(
        &self,
        cx: &mut TestAppContext,
        id: &ProfileId,
        connection: &Connection,
        sql: &str,
    ) {
        let options = cx.update(|cx| manager(cx).read(cx).execute_options(id));
        let mut execution = connection.user().execute_with(Script::new(sql), options);
        while execution.next().await.is_some() {}
        self.render(cx);
    }

    /// Shows the result of `sql`, editable through the connection `id`, and waits until it is
    /// complete and known to be editable or not.
    async fn show(
        &self,
        cx: &mut TestAppContext,
        id: &ProfileId,
        connection: &Connection,
        sql: &str,
    ) {
        let options = cx.update(|cx| manager(cx).read(cx).execute_options(id));
        let execution: Execution = connection.user().execute_with(Script::new(sql), options);
        let time_zone = connection.user().time_zone();
        let edits = Some(ManagerBackend::shared(id.clone()));
        let workspace = self.workspace.clone();
        cx.update_window(self.window, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.show_results(execution, time_zone, edits, window, cx)
            });
        })
        .unwrap();
        self.press(cx, "secondary-3");
        self.wait_until_shown(cx).await;
    }

    /// Waits until the result shown is complete and known to be editable or not.
    async fn wait_until_shown(&self, cx: &mut TestAppContext) {
        self.wait_for(cx, |panel, cx| {
            !panel.is_running()
                && panel
                    .read_active(cx, |grid| {
                        !matches!(grid.set().editability(), Editability::Checking)
                    })
                    .unwrap_or(false)
        })
        .await;
    }

    /// Opens the data of the table or view `name` (qualified) from the schema browser of the
    /// connection `id`, as a user does: finds it with "go to object", then opens its data.
    /// Waits until its rows are shown and known to be editable or not.
    async fn open_data(&self, cx: &mut TestAppContext, id: &ProfileId, name: &str) {
        let browser = cx.update(|cx| {
            let tab = self.workspace.read(cx).connection_tab(id).unwrap();
            tab.read(cx).browser().unwrap().clone()
        });
        // The schemas are listed before "go to object" searches them.
        wait_until(cx, &browser, |browser, cx| {
            !browser.catalog(cx).schemas().is_empty() && browser.loading(cx).is_empty()
        })
        .await;
        self.press(cx, "secondary-p");
        let dialog = cx
            .update(|cx| self.workspace.read(cx).go_to_dialog())
            .unwrap();
        self.type_text(cx, name);
        // It searches the objects as they load in the background.
        wait_until(cx, &dialog, |dialog, _| {
            dialog.labels().first().map(String::as_str) == Some(name)
        })
        .await;
        self.press(cx, "enter");
        assert_eq!(
            browser.read_with(cx, |browser, cx| browser.selected_name(true, cx)),
            Some(name.to_owned()),
            "go to object selected it"
        );
        self.press(cx, "secondary-enter");
        self.wait_until_shown(cx).await;
    }

    /// Waits until `done` holds for the panel, re-checking each time it changes.
    async fn wait_for(
        &self,
        cx: &mut TestAppContext,
        mut done: impl FnMut(&ResultsPanel, &App) -> bool,
    ) {
        let (changed, mut changes) = tokio::sync::mpsc::unbounded_channel();
        let _observing = cx.update(|cx| {
            cx.observe(&self.panel, move |_, _| {
                changed.send(()).ok();
            })
        });
        loop {
            self.render(cx);
            if self.panel.read_with(cx, |panel, cx| done(panel, cx)) {
                return;
            }
            changes.recv().await;
        }
    }

    /// Reviews the staged changes and applies them, and waits until that is done.
    async fn apply(&self, cx: &mut TestAppContext) {
        self.press(cx, "secondary-s");
        assert!(self.has_dialog(cx), "the review is open");
        self.press(cx, "enter");
        self.wait_for(cx, |panel, _| !panel.is_applying()).await;
        assert!(!self.has_dialog(cx));
    }

    fn has_dialog(&self, cx: &mut TestAppContext) -> bool {
        // Let a closing dialog finish its exit transition.
        cx.executor().advance_clock(Duration::from_secs(1));
        self.render(cx);
        cx.update_window(self.window, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    }

    fn label(&self, cx: &mut TestAppContext, id: &str) -> Option<String> {
        cx.update_window(self.window, |_, window, _| {
            window
                .try_find(id.to_owned())
                .and_then(|found| found.label().map(String::from))
        })
        .unwrap()
    }

    fn pending(&self, cx: &mut TestAppContext) -> usize {
        self.panel
            .read_with(cx, |panel, cx| {
                panel.read_active(cx, |grid| grid.set().edits().counts().total())
            })
            .unwrap()
    }

    /// The labels the shown result's column `column` carries, which its enum picker offers.
    fn enum_labels(&self, cx: &mut TestAppContext, column: usize) -> Option<Vec<String>> {
        self.panel
            .read_with(cx, |panel, cx| {
                panel.read_active(cx, |grid| grid.set().columns()[column].enum_labels.clone())
            })
            .unwrap()
    }

    /// Moves the focus to the tree of the schema browser of the connection `id`.
    fn focus_browser(&self, cx: &mut TestAppContext, id: &ProfileId) {
        let browser = cx.update(|cx| {
            let tab = self.workspace.read(cx).connection_tab(id).unwrap();
            tab.read(cx).browser().unwrap().clone()
        });
        let focused = cx
            .update_window(self.window, |_, window, cx| {
                let focus = browser.read(cx).focus_handle(cx);
                focus.focus(window, cx);
                focus.is_focused(window)
            })
            .unwrap();
        assert!(focused);
        self.render(cx);
    }

    /// Opens a new SQL editor on the connection `id`, with the focus in it.
    fn new_editor(&self, cx: &mut TestAppContext, id: &ProfileId) -> Entity<SqlEditor> {
        self.press(cx, "secondary-n");
        let editor = self.workspace.read_with(cx, |workspace, _| {
            workspace.tabs_of::<SqlEditor>().last().unwrap()
        });
        editor.update(cx, |editor, cx| editor.set_connection(Some(id.clone()), cx));
        self.render(cx);
        editor
    }

    fn transaction(&self, cx: &mut TestAppContext, id: &ProfileId) -> Option<TransactionState> {
        cx.update(|cx| {
            manager(cx)
                .read(cx)
                .transaction(id)
                .map(|status| status.state)
        })
    }
}

/// Waits until `done` holds for `entity`, re-checking each time it changes.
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

fn manager(cx: &App) -> Entity<ConnectionManager> {
    connections::manager(cx)
}

fn text(values: &[&str]) -> Vec<Option<String>> {
    values
        .iter()
        .map(|value| (*value != "NULL").then(|| (*value).to_owned()))
        .collect()
}

const SETUP: &str = "CREATE TABLE items (id int PRIMARY KEY, name text, tags text[], doc jsonb);
    INSERT INTO items VALUES
        (1, 'one', '{a}', '{\"n\": 1}'),
        (2, 'two', NULL, NULL),
        (3, 'three', '{c}', '[]')";

const ITEMS: &str = "SELECT id::text, name, tags::text, doc::text FROM items ORDER BY id";

#[gpui_kit::test]
async fn rows_edited_from_the_keyboard_are_saved_in_one_transaction(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let (id, connection) = app.connect(cx, &db, db.profile("Shop")).await;
    app.run(cx, &id, &connection, SETUP).await;
    app.show(cx, &id, &connection, "SELECT * FROM items ORDER BY id")
        .await;
    assert_eq!(app.label(cx, "results-read-only"), None, "it can be edited");

    // Row 1: a new name, NULL tags, and JSON typed as text.
    app.press(cx, "right");
    app.edit(cx, "uno");
    app.press(cx, "right shift-delete right");
    app.edit(cx, r#"{"n": [1, 2], "q": "it's"}"#);
    // Row 2 goes.
    app.press(cx, "down delete");
    // A new row, with an array; its doc keeps the column's default (NULL).
    app.press(cx, "alt-n");
    app.edit(cx, "4");
    app.press(cx, "right");
    app.edit(cx, "four");
    app.press(cx, "right");
    app.edit(cx, r#"{x,"y z",NULL}"#);
    assert_eq!(app.pending(cx), 3);

    app.apply(cx).await;
    assert_eq!(app.pending(cx), 0);
    assert_eq!(app.label(cx, "results-error"), None);
    assert_eq!(
        db.rows(ITEMS),
        [
            text(&["1", "uno", "NULL", r#"{"n": [1, 2], "q": "it's"}"#]),
            text(&["3", "three", "{c}", "[]"]),
            text(&["4", "four", r#"{x,"y z",NULL}"#, "NULL"]),
        ],
        "another session sees the changes: they were committed"
    );
    assert_eq!(app.transaction(cx, &id), Some(TransactionState::Idle));
    // The grid shows the rows as they now are.
    let shown = app.panel.read_with(cx, |panel, cx| {
        panel.read_active(cx, |grid| grid.set().fetched()).unwrap()
    });
    assert_eq!(shown, 3);
}

#[gpui_kit::test]
async fn enum_values_are_picked_from_their_labels_and_saved(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let (id, connection) = app.connect(cx, &db, db.profile("Shop")).await;
    app.run(
        cx,
        &id,
        &connection,
        "CREATE TYPE mood AS ENUM ('sad', 'ok', 'happy');
        ALTER TYPE mood ADD VALUE 'meh' BEFORE 'ok';
        CREATE DOMAIN cheerful AS mood CHECK (VALUE <> 'sad');
        CREATE TABLE days (id int PRIMARY KEY, feeling mood, cheer cheerful DEFAULT 'happy');
        INSERT INTO days VALUES (1, 'ok', 'ok'), (2, NULL, NULL)",
    )
    .await;
    app.show(cx, &id, &connection, "SELECT * FROM days ORDER BY id")
        .await;
    assert_eq!(app.label(cx, "results-read-only"), None, "it can be edited");

    // Row 1: the enum by filtering, the domain over it with the arrow keys, from `ok`, which
    // the labels in their sort order (sad, meh, ok, happy) follow with `happy`.
    app.press(cx, "right f2");
    assert!(app.has_dialog(cx), "the picker is open");
    app.type_text(cx, "hap");
    app.press(cx, "enter right f2");
    app.press(cx, "down enter");
    // Row 2: from NULL, the first label is highlighted; `meh` follows it.
    app.press(cx, "down f2");
    app.press(cx, "down enter");
    // A new row picks its feeling and keeps the default of its cheer.
    app.press(cx, "alt-n");
    app.edit(cx, "3");
    app.press(cx, "right f2");
    app.type_text(cx, "meh");
    app.press(cx, "enter");
    assert!(!app.has_dialog(cx));
    assert_eq!(app.pending(cx), 3);

    app.apply(cx).await;
    assert_eq!(app.label(cx, "results-error"), None);
    assert_eq!(
        db.rows("SELECT id::text, feeling::text, cheer::text FROM days ORDER BY id"),
        [
            text(&["1", "happy", "happy"]),
            text(&["2", "NULL", "meh"]),
            text(&["3", "meh", "happy"]),
        ]
    );
}

/// `labels` as the list an enum column carries.
fn labels(labels: &[&str]) -> Option<Vec<String>> {
    Some(labels.iter().map(|label| (*label).to_owned()).collect())
}

#[gpui_kit::test]
async fn enum_labels_another_session_changed_are_offered_after_a_schema_refresh(
    cx: &mut TestAppContext,
) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let (id, connection) = app.connect(cx, &db, db.profile("Shop")).await;
    app.run(
        cx,
        &id,
        &connection,
        "CREATE TYPE mood AS ENUM ('sad', 'ok', 'happy');
        CREATE TABLE days (id int PRIMARY KEY, feeling mood);
        INSERT INTO days VALUES (1, 'ok')",
    )
    .await;
    let query = "SELECT * FROM days ORDER BY id";
    app.show(cx, &id, &connection, query).await;
    assert_eq!(app.enum_labels(cx, 1), labels(&["sad", "ok", "happy"]));

    db.execute("ALTER TYPE mood RENAME VALUE 'ok' TO 'fine'");
    app.show(cx, &id, &connection, query).await;
    assert_eq!(
        app.enum_labels(cx, 1),
        labels(&["sad", "ok", "happy"]),
        "the session remembers the type it looked up (ADR 0021)"
    );

    // Refreshing in the schema browser makes the session look the type up again.
    app.focus_browser(cx, &id);
    app.press(cx, "f5");
    app.show(cx, &id, &connection, query).await;
    assert_eq!(app.enum_labels(cx, 1), labels(&["sad", "fine", "happy"]));

    // So does the editor's "Refresh schema".
    db.execute("ALTER TYPE mood ADD VALUE 'meh' BEFORE 'fine'");
    app.new_editor(cx, &id);
    app.press(cx, "f5");
    app.show(cx, &id, &connection, query).await;
    assert_eq!(
        app.enum_labels(cx, 1),
        labels(&["sad", "meh", "fine", "happy"])
    );

    // The value reads as the label it now is, and refreshing ran nothing on the user's
    // session: no transaction was opened there.
    let value = app.panel.read_with(cx, |panel, cx| {
        panel
            .read_active(cx, |grid| grid.set().value(Cell::new(0, 1)).cloned())
            .flatten()
    });
    assert_eq!(value, Some(Value::Enum("fine".into())));
    assert_eq!(app.transaction(cx, &id), Some(TransactionState::Idle));
}

#[gpui_kit::test]
async fn a_failing_change_rolls_back_to_the_savepoint_in_an_open_transaction(
    cx: &mut TestAppContext,
) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let (id, connection) = app.connect(cx, &db, db.profile("Shop")).await;
    app.run(cx, &id, &connection, SETUP).await;
    app.run(cx, &id, &connection, "BEGIN").await;
    app.show(
        cx,
        &id,
        &connection,
        "SELECT id, name FROM items ORDER BY id",
    )
    .await;
    assert_eq!(
        app.transaction(cx, &id),
        Some(TransactionState::InTransaction)
    );

    // The new name of row 1 is fine; the new id of row 3 collides with row 2.
    app.press(cx, "right");
    app.edit(cx, "uno");
    app.press(cx, "down down left");
    app.edit(cx, "2");
    app.apply(cx).await;
    let error = app.label(cx, "results-error").unwrap();
    assert!(
        error.starts_with("Row 3 failed, nothing was saved: duplicate key value"),
        "{error}"
    );
    assert_eq!(app.pending(cx), 2, "the changes stay, to be fixed");
    // The user's transaction is still usable: only the changes were rolled back.
    assert_eq!(
        app.transaction(cx, &id),
        Some(TransactionState::InTransaction)
    );

    // Fixed, they apply inside the open transaction, which no one else sees yet.
    app.edit(cx, "30");
    app.apply(cx).await;
    assert_eq!(app.label(cx, "results-error"), None);
    assert_eq!(
        db.rows("SELECT id::text, name FROM items ORDER BY id"),
        [
            text(&["1", "one"]),
            text(&["2", "two"]),
            text(&["3", "three"])
        ]
    );
    app.run(cx, &id, &connection, "COMMIT").await;
    assert_eq!(
        db.rows("SELECT id::text, name FROM items ORDER BY id"),
        [
            text(&["1", "uno"]),
            text(&["2", "two"]),
            text(&["30", "three"])
        ]
    );
}

#[gpui_kit::test]
async fn results_of_a_view_say_why_they_cant_be_edited(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let (id, connection) = app.connect(cx, &db, db.profile("Shop")).await;
    app.run(
        cx,
        &id,
        &connection,
        &format!("{SETUP}; CREATE VIEW item_names AS SELECT id, name FROM items"),
    )
    .await;
    app.show(cx, &id, &connection, "SELECT name FROM items")
        .await;
    assert_eq!(
        app.label(cx, "results-read-only").as_deref(),
        Some("To edit public.items, select its key columns too: id.")
    );
    app.show(cx, &id, &connection, "SELECT * FROM item_names")
        .await;
    assert_eq!(
        app.label(cx, "results-read-only").as_deref(),
        Some("public.item_names is a view; only tables can be edited.")
    );
    app.press(cx, "delete");
    assert_eq!(app.pending(cx), 0);
}

#[gpui_kit::test]
async fn opening_a_tables_data_asks_before_discarding_changes_not_applied(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let (id, connection) = app.connect(cx, &db, db.profile("Shop")).await;
    app.run(cx, &id, &connection, SETUP).await;
    app.show(cx, &id, &connection, "SELECT * FROM items ORDER BY id")
        .await;
    app.press(cx, "right");
    app.edit(cx, "uno");
    assert_eq!(app.pending(cx), 1);

    let open_data = |cx: &mut TestAppContext| {
        let workspace = app.workspace.clone();
        let id = id.clone();
        cx.update_window(app.window, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.open_data(&id, "SELECT id, name FROM public.items", window, cx)
            })
        })
        .unwrap();
        app.render(cx);
    };
    let columns = |cx: &mut TestAppContext| {
        app.panel.read_with(cx, |panel, cx| {
            panel.read_active(cx, |grid| grid.set().columns().len())
        })
    };

    // Canceling keeps the results and their change, and runs nothing.
    open_data(cx);
    assert_eq!(
        cx.pending_prompt().map(|(message, _)| message).as_deref(),
        Some("A row in the results has a change that was not applied.")
    );
    cx.simulate_prompt_answer("Cancel");
    app.render(cx);
    assert!(!app.panel.read_with(cx, |panel, _| panel.is_running()));
    assert_eq!(app.pending(cx), 1);
    assert_eq!(columns(cx), Some(4));

    // Discarding the change shows the table's data in place of the results.
    open_data(cx);
    cx.simulate_prompt_answer("Discard changes");
    app.wait_for(cx, |panel, cx| {
        !panel.is_running() && panel.read_active(cx, |grid| grid.set().fetched()) == Some(3)
    })
    .await;
    assert_eq!(columns(cx), Some(2));
    assert_eq!(
        app.panel
            .read_with(cx, |panel, cx| panel.staged_changes(cx)),
        0
    );
    assert_eq!(
        db.rows(ITEMS)[0],
        text(&["1", "one", "{a}", r#"{"n": 1}"#]),
        "the change was never applied"
    );

    // With nothing to lose, the data opens again without a question.
    open_data(cx);
    assert!(!cx.has_pending_prompt());
    app.wait_for(cx, |panel, _| !panel.is_running()).await;
    assert_eq!(columns(cx), Some(2));
}

#[gpui_kit::test]
async fn closing_the_window_asks_about_changes_not_applied_then_the_open_transaction(
    cx: &mut TestAppContext,
) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let (id, connection) = app.connect(cx, &db, db.profile("Shop")).await;
    app.run(cx, &id, &connection, SETUP).await;
    app.run(cx, &id, &connection, "BEGIN").await;
    app.show(
        cx,
        &id,
        &connection,
        "SELECT id, name FROM items ORDER BY id",
    )
    .await;
    app.press(cx, "right");
    app.edit(cx, "uno");
    assert_eq!(app.pending(cx), 1);
    let is_open = |cx: &mut TestAppContext| cx.update(|cx| cx.windows().contains(&app.window));
    // The harness leaves questions to the platform's own dialog, as on macOS.
    let warning = |cx: &mut TestAppContext| cx.pending_prompt().map(|(message, _)| message);

    // The change is asked about first, then the transaction. Canceling the second keeps the
    // window, the change and the transaction.
    app.press(cx, "secondary-shift-w");
    assert_eq!(
        cx.pending_prompt().map(|(message, _)| message).as_deref(),
        Some("A row in the results has a change that was not applied.")
    );
    cx.simulate_prompt_answer("Close without applying");
    app.render(cx);
    assert_eq!(
        warning(cx).as_deref(),
        Some("\"Shop\" has an open transaction")
    );
    cx.simulate_prompt_answer("Cancel");
    app.render(cx);
    assert!(!cx.has_pending_prompt(), "nothing else is asked");
    assert!(is_open(cx));
    assert_eq!(app.pending(cx), 1);
    assert_eq!(
        app.transaction(cx, &id),
        Some(TransactionState::InTransaction)
    );

    // Agreeing to both rolls the transaction back and closes the window.
    app.press(cx, "secondary-shift-w");
    cx.simulate_prompt_answer("Close without applying");
    app.render(cx);
    cx.simulate_prompt_answer("Roll back and close");
    let manager = cx.update(|cx| manager(cx));
    let (changed, mut changes) = tokio::sync::mpsc::unbounded_channel();
    let _observing = cx.update(|cx| {
        cx.observe(&manager, move |_, _| {
            changed.send(()).ok();
        })
    });
    while is_open(cx) {
        cx.run_until_parked();
        if is_open(cx) {
            changes.recv().await;
        }
    }
    assert_eq!(app.transaction(cx, &id), Some(TransactionState::Idle));
    assert_eq!(
        db.rows(ITEMS)[0],
        text(&["1", "one", "{a}", r#"{"n": 1}"#]),
        "the change was never applied"
    );
}

#[gpui_kit::test]
async fn data_opened_from_the_schema_browser_can_be_edited(cx: &mut TestAppContext) {
    let db = Database::create();
    db.execute(&format!(
        "{SETUP}; CREATE VIEW item_names AS SELECT id, name FROM items"
    ));
    let app = Harness::open(cx).await;
    let (id, _) = app.connect(cx, &db, db.profile("Shop")).await;

    // A table with a primary key: its data is edited, reviewed and applied like an editor's
    // results.
    app.open_data(cx, &id, "public.items").await;
    assert_eq!(app.label(cx, "results-read-only"), None, "it can be edited");
    app.press(cx, "right");
    app.edit(cx, "uno");
    app.press(cx, "down down delete");
    assert_eq!(app.pending(cx), 2);
    app.apply(cx).await;
    assert_eq!(app.pending(cx), 0);
    assert_eq!(app.label(cx, "results-error"), None);
    assert_eq!(
        db.rows("SELECT id::text, name FROM items ORDER BY id"),
        [text(&["1", "uno"]), text(&["2", "two"])],
        "another session sees the changes: they were committed"
    );
    assert_eq!(app.transaction(cx, &id), Some(TransactionState::Idle));

    // A view: its data says why it can't be edited, and changes nothing.
    app.open_data(cx, &id, "public.item_names").await;
    assert_eq!(
        app.label(cx, "results-read-only").as_deref(),
        Some("public.item_names is a view; only tables can be edited.")
    );
    app.press(cx, "right");
    app.edit(cx, "eins");
    app.press(cx, "delete");
    assert_eq!(app.pending(cx), 0);
    assert_eq!(
        db.rows("SELECT id::text, name FROM item_names ORDER BY id"),
        [text(&["1", "uno"]), text(&["2", "two"])]
    );
}

#[gpui_kit::test]
async fn quitting_asks_about_changes_not_applied_then_the_open_transaction(
    cx: &mut TestAppContext,
) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let (id, connection) = app.connect(cx, &db, db.profile("Shop")).await;
    app.run(cx, &id, &connection, SETUP).await;
    app.run(cx, &id, &connection, "BEGIN").await;
    app.show(
        cx,
        &id,
        &connection,
        "SELECT id, name FROM items ORDER BY id",
    )
    .await;
    app.press(cx, "right");
    app.edit(cx, "uno");
    assert_eq!(app.pending(cx), 1);
    let quit = std::rc::Rc::new(std::cell::Cell::new(false));
    let ask = |cx: &mut TestAppContext| {
        let quitting = quit.clone();
        cx.update(|cx| sextant_ui::confirm_quit(cx, move |_| quitting.set(true)));
        app.render(cx);
    };
    // The harness leaves questions to the platform's own dialog, as on macOS.
    let warning = |cx: &mut TestAppContext| cx.pending_prompt().map(|(message, _)| message);

    // The change is asked about first, then the transaction. Canceling the second keeps the
    // app, the change and the transaction.
    ask(cx);
    assert_eq!(
        cx.pending_prompt(),
        Some((
            "A row in the results has a change that was not applied.".to_owned(),
            "Quitting discards these changes. To keep them, review and apply them first."
                .to_owned()
        ))
    );
    cx.simulate_prompt_answer("Quit without applying");
    app.render(cx);
    assert_eq!(
        warning(cx).as_deref(),
        Some("\"Shop\" has an open transaction")
    );
    cx.simulate_prompt_answer("Cancel");
    app.render(cx);
    assert!(!cx.has_pending_prompt(), "nothing else is asked");
    assert!(!quit.get());
    assert_eq!(app.pending(cx), 1);
    assert_eq!(
        app.transaction(cx, &id),
        Some(TransactionState::InTransaction)
    );

    // Agreeing to both rolls the transaction back, then quits.
    ask(cx);
    cx.simulate_prompt_answer("Quit without applying");
    app.render(cx);
    cx.simulate_prompt_answer("Roll back and quit");
    let manager = cx.update(|cx| manager(cx));
    let (changed, mut changes) = tokio::sync::mpsc::unbounded_channel();
    let _observing = cx.update(|cx| {
        cx.observe(&manager, move |_, _| {
            changed.send(()).ok();
        })
    });
    while !quit.get() {
        cx.run_until_parked();
        if !quit.get() {
            changes.recv().await;
        }
    }
    assert_eq!(app.transaction(cx, &id), Some(TransactionState::Idle));
    assert_eq!(
        db.rows(ITEMS)[0],
        text(&["1", "one", "{a}", r#"{"n": 1}"#]),
        "the change was never applied"
    );
}
