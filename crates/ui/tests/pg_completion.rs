//! Autocompletion in the SQL editor against a real PostgreSQL server: the editor suggests
//! tables and columns loaded on the metadata session, keeps suggesting them once the
//! connection closes, and a refresh, or DDL run in an editor, brings in what changed. The
//! schema browser and completion share one model of the database, loaded once. The UI runs
//! headless; the connection is real.

// The harness and fake keychain below are helpers shared by the tests, which clippy doesn't count
// as test code; a failed setup step should fail the test loudly.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, TestAppContext};
use sextant_core::connection::{ConnectionProfile, ProfileId, SslMode};
use sextant_core::schema::{
    Column, Constraint, DEFAULT_PAGE_SIZE, Index, Oid, Page, PageRequest, Schema, SchemaObject,
    SchemaObjectKind,
};
use sextant_core::secret::Secret;
use sextant_pg::Introspector;
use sextant_pg::ddl::{Ddl, DdlObject, Keywords};
use sextant_pg::test_support::TestDatabase;
use sextant_store::keychain::{Keychain, KeychainError};
use sextant_store::profiles::PROFILES_FILE;
use sextant_ui::connections::{self, Ending, SessionState};
use sextant_ui::schema_browser::{Container, Load, NodeId, RowKey, SchemaBrowser, SchemaSource};
use sextant_ui::schema_model::{self, SchemaModel};
use sextant_ui::sql_editor::SqlEditor;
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

/// Waits until the model has nothing left to load.
async fn wait_for_model(cx: &mut TestAppContext, model: &Entity<SchemaModel>) {
    wait_until(cx, model, |model, _| !model.is_loading()).await;
}

/// Runs the editor's text as one statement and waits until it ended.
async fn run(ws: &Harness, cx: &mut TestAppContext, editor: &Entity<SqlEditor>, sql: &str) {
    ws.retype(cx, editor, sql);
    ws.press(cx, "escape");
    ws.press(cx, "secondary-enter");
    wait_until(cx, editor, |editor, _| {
        !editor.is_running() && editor.last_run().is_some_and(|run| run.is_ended())
    })
    .await;
    ws.render(cx);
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
    let model = cx.update(|cx| schema_model::schema_model(&id, cx));
    wait_for_model(cx, &model).await;
    assert!(model.read_with(cx, |model, _| model.completes()));

    // Tables on the search path come first.
    ws.type_text(cx, "SELECT * FROM ord");
    assert_eq!(ws.suggestions(cx, &editor).unwrap()[0], "orders");

    // The columns of a table load the first time they are needed; the popup shows them then.
    ws.retype(cx, &editor, "SELECT * FROM orders o WHERE o.");
    wait_for_model(cx, &model).await;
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
    wait_for_model(cx, &model).await;
    ws.render(cx);
    assert_eq!(ws.suggestions(cx, &editor).unwrap(), ["invoices"]);

    // A new table shows up once the schema is refreshed, not before.
    db.execute("CREATE TABLE order_lines (order_id bigint, quantity int);");
    ws.retype(cx, &editor, "SELECT * FROM order_l");
    assert_eq!(ws.suggestions(cx, &editor), None);
    ws.press(cx, "escape");
    ws.press(cx, "f5");
    assert!(model.read_with(cx, |model, _| model.is_loading()));
    wait_for_model(cx, &model).await;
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
    assert!(!model.read_with(cx, |model, _| model.is_loading()));
    ws.retype(cx, &editor, "SELECT * FROM sales.inv");
    assert_eq!(ws.suggestions(cx, &editor).unwrap(), ["invoices"]);
}

#[gpui_kit::test]
async fn ddl_run_in_an_editor_is_suggested_without_a_refresh(cx: &mut TestAppContext) {
    let db = Database::create();
    db.execute("CREATE TABLE orders (id bigint PRIMARY KEY);");
    let ws = Harness::open(cx).await;
    let id = ws.connect(cx, &db).await;
    let editor = ws.new_editor(cx, &id);
    let model = cx.update(|cx| schema_model::schema_model(&id, cx));
    wait_for_model(cx, &model).await;

    // A table created in the editor is suggested, and so are its columns, at once.
    run(
        &ws,
        cx,
        &editor,
        "CREATE TABLE shipments (carrier text, \"Sent On\" date)",
    )
    .await;
    wait_for_model(cx, &model).await;
    ws.retype(cx, &editor, "SELECT * FROM ship");
    assert_eq!(ws.suggestions(cx, &editor).unwrap()[0], "shipments");
    ws.retype(cx, &editor, "SELECT * FROM shipments s WHERE s.");
    wait_for_model(cx, &model).await;
    ws.render(cx);
    assert_eq!(ws.suggestions(cx, &editor).unwrap(), ["carrier", "Sent On"]);

    // A column added later is suggested too: the table's loaded columns load again.
    run(
        &ws,
        cx,
        &editor,
        "ALTER TABLE shipments ADD COLUMN weight numeric",
    )
    .await;
    wait_for_model(cx, &model).await;
    ws.retype(cx, &editor, "SELECT * FROM shipments s WHERE s.wei");
    assert_eq!(ws.suggestions(cx, &editor).unwrap(), ["weight"]);

    // Without auto-commit, the change shows once it is committed: the metadata session
    // can't see it before.
    cx.update(|cx| {
        connections::manager(cx).update(cx, |manager, cx| manager.set_auto_commit(&id, false, cx));
    });
    run(&ws, cx, &editor, "CREATE TABLE returns (reason text)").await;
    wait_for_model(cx, &model).await;
    assert!(model.read_with(cx, |model, _| model.has_pending_changes()));
    ws.retype(cx, &editor, "SELECT * FROM retu");
    let before_commit = ws.suggestions(cx, &editor).unwrap_or_default();
    assert!(
        !before_commit.contains(&"returns".to_owned()),
        "{before_commit:?}"
    );
    ws.press(cx, "escape");
    let committing = cx.update(|cx| {
        connections::manager(cx).update(cx, |manager, cx| {
            manager.end_transaction(&id, Ending::Commit, cx)
        })
    });
    committing.await.unwrap();
    ws.render(cx);
    wait_for_model(cx, &model).await;
    assert!(!model.read_with(cx, |model, _| model.has_pending_changes()));
    ws.retype(cx, &editor, "SELECT * FROM retu");
    assert_eq!(ws.suggestions(cx, &editor).unwrap()[0], "returns");

    // A statement that fails changes nothing, and asks for no load.
    cx.update(|cx| {
        connections::manager(cx).update(cx, |manager, cx| manager.set_auto_commit(&id, true, cx));
    });
    run(&ws, cx, &editor, "CREATE TABLE orders (id int)").await;
    assert!(!model.read_with(cx, |model, _| model.is_loading()));
    assert!(!model.read_with(cx, |model, _| model.has_pending_changes()));
}

/// A schema source that counts the catalog loads it passes on to the real introspector.
struct Counting {
    inner: Introspector,
    calls: Arc<Mutex<Vec<String>>>,
}

impl Counting {
    fn count(&self, call: String) {
        self.calls.lock().unwrap().push(call);
    }
}

impl SchemaSource for Counting {
    fn keywords(&self) -> Load<Keywords> {
        self.count("keywords".into());
        SchemaSource::keywords(&self.inner)
    }

    fn search_path(&self) -> Load<Vec<String>> {
        self.count("search path".into());
        SchemaSource::search_path(&self.inner)
    }

    fn databases(&self) -> Load<Vec<sextant_core::schema::Database>> {
        self.count("databases".into());
        SchemaSource::databases(&self.inner)
    }

    fn schemas(&self, page: PageRequest) -> Load<Page<Schema>> {
        self.count(format!(
            "schemas after {:?}",
            page.after.as_ref().map(|a| &a.name)
        ));
        SchemaSource::schemas(&self.inner, page)
    }

    fn objects(
        &self,
        schema: Oid,
        kind: SchemaObjectKind,
        page: PageRequest,
    ) -> Load<Page<SchemaObject>> {
        let after = page.after.as_ref().map(|a| a.name.clone());
        self.count(format!("{kind:?} of {} after {after:?}", schema.0));
        SchemaSource::objects(&self.inner, schema, kind, page)
    }

    fn columns(&self, relation: Oid) -> Load<Vec<Column>> {
        self.count(format!("columns of {}", relation.0));
        SchemaSource::columns(&self.inner, relation)
    }

    fn constraints(&self, table: Oid) -> Load<Vec<Constraint>> {
        SchemaSource::constraints(&self.inner, table)
    }

    fn indexes(&self, table: Oid) -> Load<Vec<Index>> {
        SchemaSource::indexes(&self.inner, table)
    }

    fn ddl(&self, object: DdlObject) -> Load<Option<Ddl>> {
        SchemaSource::ddl(&self.inner, object)
    }
}

/// Expands the browser's row `key`, as Enter on it does.
fn expand(ws: &Harness, cx: &mut TestAppContext, browser: &Entity<SchemaBrowser>, key: RowKey) {
    browser.update(cx, |browser, cx| {
        let index = browser
            .tree()
            .rows()
            .iter()
            .position(|row| row.key == key)
            .unwrap();
        browser.select_row(index, cx);
        browser.activate(cx);
    });
    ws.render(cx);
}

#[gpui_kit::test]
async fn the_catalog_loads_once_for_the_browser_and_completion(cx: &mut TestAppContext) {
    let db = Database::create();
    db.execute(
        "CREATE TABLE orders (id bigint PRIMARY KEY, total numeric);
         CREATE SCHEMA sales;
         CREATE TABLE sales.invoices (number text);",
    );
    let ws = Harness::open(cx).await;
    let id = ws.connect(cx, &db).await;
    // The connection's model counts every load it asks the metadata session for.
    let calls: Arc<Mutex<Vec<String>>> = Arc::default();
    let counting = cx.update(|cx| Counting {
        inner: connections::manager(cx)
            .read(cx)
            .connection(&id)
            .unwrap()
            .introspector(),
        calls: calls.clone(),
    });
    let model =
        cx.new(|_| SchemaModel::with_source(id.clone(), Rc::new(counting), DEFAULT_PAGE_SIZE));
    cx.update(|cx| schema_model::set_schema_model(&id, model.clone(), cx));

    // The browser opens on the connection, and an editor completes on it.
    let workspace = ws.workspace.clone();
    cx.update_window(ws.window, |_, window, cx| {
        workspace.update(cx, |w, cx| w.open_connection_tab(id.clone(), window, cx));
    })
    .unwrap();
    ws.render(cx);
    let browser = cx.update(|cx| {
        let tab = ws.workspace.read(cx).connection_tab(&id).unwrap();
        tab.read(cx).browser().unwrap().clone()
    });
    let editor = ws.new_editor(cx, &id);
    wait_for_model(cx, &model).await;
    ws.type_text(cx, "SELECT * FROM sales.");
    wait_for_model(cx, &model).await;
    ws.render(cx);
    assert_eq!(ws.suggestions(cx, &editor).unwrap(), ["invoices"]);
    ws.retype(cx, &editor, "SELECT * FROM orders o WHERE o.");
    wait_for_model(cx, &model).await;
    ws.render(cx);
    assert_eq!(ws.suggestions(cx, &editor).unwrap(), ["id", "total"]);

    // The browser shows what completion loaded without loading it again.
    let catalog = model.read_with(cx, |model, _| model.catalog().clone());
    let oid = |name: &str| catalog.schema_named(name).unwrap().id.oid;
    let (public, sales) = (oid("public"), oid("sales"));
    let before = calls.lock().unwrap().len();
    for schema in [public, sales] {
        expand(&ws, cx, &browser, RowKey::Node(NodeId::Schema(schema)));
        expand(
            &ws,
            cx,
            &browser,
            RowKey::Node(NodeId::Folder(schema, SchemaObjectKind::Table)),
        );
    }
    wait_for_model(cx, &model).await;
    assert_eq!(calls.lock().unwrap()[before..], [] as [String; 0]);
    let names = |cx: &mut TestAppContext, schema| {
        browser.read_with(cx, |b, cx| {
            b.catalog(cx)
                .objects(schema, SchemaObjectKind::Table)
                .iter()
                .map(|t| t.id().name.clone())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(names(cx, public), ["orders"]);
    assert_eq!(names(cx, sales), ["invoices"]);
    // A folder only the browser wants loads a page.
    expand(
        &ws,
        cx,
        &browser,
        RowKey::Node(NodeId::Folder(public, SchemaObjectKind::Sequence)),
    );
    wait_for_model(cx, &model).await;

    // Every load ran once: the search path, the schemas, the lists completion needs of
    // pg_catalog, public and sales, the columns of orders, and public's sequences.
    let calls = calls.lock().unwrap().clone();
    let mut counted: HashMap<&str, usize> = HashMap::new();
    for call in &calls {
        *counted.entry(call.as_str()).or_default() += 1;
    }
    assert!(counted.values().all(|&n| n == 1), "{calls:#?}");
    assert_eq!(calls.len(), 1 + 1 + 3 * 4 + 1 + 1, "{calls:#?}");
    assert!(
        model.read_with(cx, |model, _| model
            .catalog()
            .state(Container::Root)
            .clone())
            == sextant_ui::schema_browser::LoadState::Loaded
    );
}
