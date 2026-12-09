//! Autocompletion in the SQL editor against a real PostgreSQL server: the editor suggests
//! tables and columns loaded on the metadata session, keeps suggesting them once the
//! connection closes, and a refresh brings in what changed. The UI runs headless; the
//! connection is real.

// The harness and fake keychain below are helpers shared by the tests, which clippy doesn't count
// as test code; a failed setup step should fail the test loudly.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, TestAppContext};
use sextant_core::connection::{ConnectionProfile, ProfileId, SslMode};
use sextant_core::secret::Secret;
use sextant_pg::test_support::TestDatabase;
use sextant_store::keychain::{Keychain, KeychainError};
use sextant_store::profiles::PROFILES_FILE;
use sextant_ui::connections::{self, SessionState};
use sextant_ui::sql_editor::SqlEditor;
use sextant_ui::sql_editor::completion::{self, CacheStatus, SchemaCache};
use sextant_ui::workspace::Workspace;
use tempfile::TempDir;

/// An in-memory keychain.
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

    /// Runs `sql` on a connection of its own.
    fn execute(&self, sql: &str) {
        let db = self.db.as_ref().unwrap();
        self.runtime.block_on(async {
            let client = db.connect().await.unwrap();
            client.batch_execute(sql).await.unwrap();
        });
    }

    /// The database as a saved profile, and its password.
    fn profile(&self) -> (ConnectionProfile, Option<Secret>) {
        let params = self.db.as_ref().unwrap().connect_params();
        let mut profile = ConnectionProfile::new("shop", params.host.clone());
        profile.port = params.port;
        profile.database = params.database.clone();
        profile.user = params.user.clone();
        profile.tls.mode = SslMode::Disable;
        (profile, params.password)
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        // The container, when the test started one, is removed inside its runtime.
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
    async fn open(cx: &mut TestAppContext) -> Self {
        // Connections run on the pg crate's own threads; the test waits for them.
        cx.executor().allow_parking();
        cx.update(sextant_ui::init);
        let dir = tempfile::tempdir().unwrap();
        let keychain = FakeKeychain::default();
        let path = dir.path().join(PROFILES_FILE);
        cx.update(|cx| connections::load(path, move || keychain, cx))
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

    /// Saves `db` as a connection and opens it.
    async fn connect(&self, cx: &mut TestAppContext, db: &Database) -> ProfileId {
        let (profile, password) = db.profile();
        let creating = cx.update(|cx| {
            connections::manager(cx).update(cx, |manager, cx| manager.create(profile, password, cx))
        });
        let id = creating.await.unwrap();
        let opening = cx.update(|cx| {
            connections::manager(cx)
                .update(cx, |manager, cx| manager.open(id.clone(), None, None, cx))
        });
        opening.await;
        let state = cx.update(|cx| connections::manager(cx).read(cx).state(&id).cloned());
        assert!(matches!(state, Some(SessionState::Open(_))), "{state:?}");
        id
    }

    /// Opens a new editor on the connection `id`.
    fn new_editor(&self, cx: &mut TestAppContext, id: &ProfileId) -> Entity<SqlEditor> {
        self.press(cx, "secondary-n");
        let editor = self.workspace.read_with(cx, |workspace, _| {
            workspace.tabs_of::<SqlEditor>().last().unwrap()
        });
        editor.update(cx, |editor, cx| editor.set_connection(Some(id.clone()), cx));
        self.render(cx);
        editor
    }

    /// Replaces the editor's text with nothing, then types `text`.
    fn retype(&self, cx: &mut TestAppContext, editor: &Entity<SqlEditor>, text: &str) {
        self.press(cx, "escape");
        let state = editor.read_with(cx, |editor, _| editor.editor().clone());
        cx.update_window(self.window, |_, window, cx| {
            state.update(cx, |state, cx| state.set_value(String::new(), window, cx));
        })
        .unwrap();
        self.type_text(cx, text);
    }

    /// The labels the popup lists, or `None` while it is closed.
    fn suggestions(
        &self,
        cx: &mut TestAppContext,
        editor: &Entity<SqlEditor>,
    ) -> Option<Vec<String>> {
        editor.read_with(cx, |editor, cx| {
            let menu = editor.editor().read(cx).completion_menu_state();
            menu.open
                .then(|| menu.items.iter().map(|item| item.label.clone()).collect())
        })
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

/// Waits until the cache has nothing left to load.
async fn wait_for_cache(cx: &mut TestAppContext, cache: &Entity<SchemaCache>) {
    wait_until(cx, cache, |cache, _| !cache.is_loading()).await;
}

#[gpui_kit::test]
async fn suggestions_come_from_the_database_and_follow_its_changes(cx: &mut TestAppContext) {
    let db = Database::create();
    db.execute(
        "CREATE TABLE orders (id bigint PRIMARY KEY, \"Placed At\" timestamptz, total numeric);
         CREATE SCHEMA sales;
         CREATE TABLE sales.invoices (number text, amount numeric);",
    );
    let ws = Harness::open(cx).await;
    let id = ws.connect(cx, &db).await;
    let editor = ws.new_editor(cx, &id);
    let cache = cx.update(|cx| completion::schema_cache(&id, cx));
    wait_for_cache(cx, &cache).await;
    assert_eq!(
        cache.read_with(cx, |cache, _| cache.status().clone()),
        CacheStatus::Ready
    );

    // Tables on the search path come first.
    ws.type_text(cx, "SELECT * FROM ord");
    assert_eq!(ws.suggestions(cx, &editor).unwrap()[0], "orders");

    // The columns of a table load the first time they are needed; the popup shows them then.
    ws.retype(cx, &editor, "SELECT * FROM orders o WHERE o.");
    wait_for_cache(cx, &cache).await;
    ws.render(cx);
    assert_eq!(
        ws.suggestions(cx, &editor).unwrap(),
        ["id", "Placed At", "total"]
    );
    ws.type_text(cx, "pla");
    ws.press(cx, "tab");
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.text(cx)),
        "SELECT * FROM orders o WHERE o.\"Placed At\""
    );

    // So do the tables of a schema that isn't on the search path.
    ws.retype(cx, &editor, "SELECT * FROM sales.");
    wait_for_cache(cx, &cache).await;
    ws.render(cx);
    assert_eq!(ws.suggestions(cx, &editor).unwrap(), ["invoices"]);

    // A new table shows up once the schema is refreshed, not before.
    db.execute("CREATE TABLE order_lines (order_id bigint, quantity int);");
    ws.retype(cx, &editor, "SELECT * FROM order_l");
    assert_eq!(ws.suggestions(cx, &editor), None);
    ws.press(cx, "escape");
    ws.press(cx, "f5");
    assert!(cache.read_with(cx, |cache, _| cache.is_loading()));
    wait_for_cache(cx, &cache).await;
    ws.retype(cx, &editor, "SELECT * FROM order_l");
    assert_eq!(ws.suggestions(cx, &editor).unwrap(), ["order_lines"]);

    // Once the connection closes, what was loaded is still suggested.
    cx.update(|cx| {
        connections::manager(cx).update(cx, |manager, cx| manager.disconnect(&id, cx));
    });
    ws.render(cx);
    ws.retype(cx, &editor, "SELECT * FROM orders o WHERE o.to");
    assert_eq!(ws.suggestions(cx, &editor).unwrap(), ["total"]);
    // A refresh while offline keeps it.
    ws.press(cx, "escape");
    ws.press(cx, "f5");
    assert_eq!(
        cache.read_with(cx, |cache, _| cache.status().clone()),
        CacheStatus::Ready
    );
    ws.retype(cx, &editor, "SELECT * FROM sales.inv");
    assert_eq!(ws.suggestions(cx, &editor).unwrap(), ["invoices"]);
}
