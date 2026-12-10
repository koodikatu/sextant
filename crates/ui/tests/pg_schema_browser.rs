//! The schema browser against a real PostgreSQL server with a large catalog: 10,000 tables in
//! one schema, browsed a page at a time, found with "go to object", and shown with their
//! details and DDL. The UI runs headless; the connection is real.

// The harness below is shared by the tests, which clippy doesn't count as test code; a failed
// setup step should fail the test loudly.
#![allow(clippy::unwrap_used)]

use gpui_kit::component::WindowExt as _;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, ElementId, Entity, Focusable as _, Role, TestAppContext,
    Window,
};
use sextant_core::connection::{ConnectionProfile, ProfileId, SslMode};
use sextant_core::schema::{DEFAULT_PAGE_SIZE, Oid, SchemaObjectKind};
use sextant_core::value::Value;
use sextant_pg::Outcome;
use sextant_pg::test_support::TestDatabase;
use sextant_store::keychain::{Keychain, KeychainError};
use sextant_store::profiles::PROFILES_FILE;
use sextant_ui::connections::{self, SessionState};
use sextant_ui::results::{Cell, ResultsPanel};
use sextant_ui::schema_browser::{
    Container, DETAILS_DELAY, DetailsState, LoadState, RowKey, SchemaBrowser,
};
use sextant_ui::workspace::{Area, Workspace};
use tempfile::TempDir;

use sextant_core::secret::Secret;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// How many tables the large schema holds.
const TABLES: usize = 10_000;

/// A schema with a few related tables, and one with [`TABLES`] tables.
fn fixture() -> Vec<String> {
    let mut statements = vec![
        "CREATE SCHEMA shop;
         CREATE TABLE shop.customers (id integer PRIMARY KEY, name text NOT NULL);
         CREATE TABLE shop.orders (
             id serial PRIMARY KEY,
             customer_id integer REFERENCES shop.customers (id),
             placed_at timestamptz NOT NULL DEFAULT now()
         );
         CREATE INDEX orders_placed_at_idx ON shop.orders (placed_at);
         CREATE TABLE shop.\"order\" (id integer);
         INSERT INTO shop.customers VALUES (1, 'Ada'), (2, 'Grace');
         INSERT INTO shop.orders (customer_id) VALUES (1), (2), (1);
         INSERT INTO shop.\"order\" VALUES (7);
         CREATE SCHEMA big;"
            .to_owned(),
    ];
    // One transaction can only lock so many tables: create them in batches.
    for batch in 0..TABLES / 1000 {
        statements.push(format!(
            "DO $$ BEGIN
                 FOR i IN {start}..{end} LOOP
                     EXECUTE format('CREATE TABLE big.t_%s (id integer)', lpad(i::text, 5, '0'));
                 END LOOP;
             END $$;",
            start = batch * 1000,
            end = batch * 1000 + 999,
        ));
    }
    statements
}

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

/// A test database with [`fixture`], and the Tokio runtime its container needs while it lives.
struct Database {
    runtime: tokio::runtime::Runtime,
    db: Option<TestDatabase>,
}

impl Database {
    fn create() -> Self {
        Self::create_with(fixture())
    }

    /// A test database set up with `statements`.
    fn create_with(statements: Vec<String>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let db = runtime.block_on(async {
            let db = TestDatabase::create().await.unwrap();
            let client = db.connect().await.unwrap();
            for statement in statements {
                client.batch_execute(&statement).await.unwrap();
            }
            db
        });
        Self {
            runtime,
            db: Some(db),
        }
    }

    fn name(&self) -> &str {
        self.db.as_ref().unwrap().name()
    }

    /// Another database on the same server, set up with `statements`, and its name.
    fn create_another(&self, statements: &[&str]) -> String {
        let db = self.db.as_ref().unwrap();
        self.runtime.block_on(async {
            let other = db.create_another().await.unwrap();
            let client = other.connect().await.unwrap();
            for statement in statements {
                client.batch_execute(statement).await.unwrap();
            }
            other.name().to_owned()
        })
    }

    fn profile(&self, name: &str) -> (ConnectionProfile, Secret) {
        let params = self.db.as_ref().unwrap().connect_params();
        let mut profile = ConnectionProfile::new(name, params.host.clone());
        profile.port = params.port;
        profile.database = params.database.clone();
        profile.user = params.user.clone();
        profile.tls.mode = SslMode::Disable;
        (profile, params.password.unwrap())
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

    fn window<R>(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        cx.update_window(self.window, |_, window, cx| f(window, cx))
            .unwrap()
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        cx.simulate_keystrokes(self.window, keys);
        self.render(cx);
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        self.window(cx, |window, cx| window.input(text, cx));
        self.render(cx);
    }

    /// Saves `profile` and opens it from the sidebar with Enter, as a user does.
    async fn connect(
        &self,
        cx: &mut TestAppContext,
        (profile, password): (ConnectionProfile, Secret),
    ) -> ProfileId {
        let creating = cx.update(|cx| {
            connections::manager(cx).update(cx, |m, cx| m.create(profile, Some(password), cx))
        });
        let id = creating.await.unwrap();
        self.render(cx);
        let workspace = self.workspace.clone();
        self.window(cx, |window, cx| {
            workspace.update(cx, |w, cx| w.focus_area(Area::Sidebar, window, cx))
        });
        self.press(cx, "enter");
        let manager = cx.update(|cx| connections::manager(cx));
        wait_until(cx, &manager, |m, _| {
            !matches!(m.state(&id), Some(SessionState::Connecting))
        })
        .await;
        self.render(cx);
        assert!(
            cx.update(|cx| matches!(manager.read(cx).state(&id), Some(SessionState::Open(_)))),
            "the connection opened"
        );
        id
    }

    fn browser(&self, cx: &mut TestAppContext, id: &ProfileId) -> Entity<SchemaBrowser> {
        cx.update(|cx| {
            let tab = self.workspace.read(cx).connection_tab(id).unwrap();
            tab.read(cx).browser().unwrap().clone()
        })
    }

    /// The selected row's accessible text.
    fn selected(&self, cx: &mut TestAppContext, browser: &Entity<SchemaBrowser>) -> Option<String> {
        let index = browser.read_with(cx, |b, _| b.tree().selected_index())?;
        self.window(cx, |window, _| {
            window
                .elements()
                .into_iter()
                .find_map(|element| match element.path().last()? {
                    ElementId::NamedInteger(name, i)
                        if name == "schema-row" && *i as usize == index =>
                    {
                        element.label().map(str::to_owned)
                    }
                    _ => None,
                })
        })
    }

    fn tree_rows_built(&self, cx: &mut TestAppContext) -> usize {
        self.window(cx, |window, _| {
            window.find_all_by_role(Role::TreeItem).len()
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

/// Waits until nothing loads in `browser`.
async fn wait_for_loads(cx: &mut TestAppContext, browser: &Entity<SchemaBrowser>) {
    wait_until(cx, browser, |b, cx| b.loading(cx).is_empty()).await;
}

fn schema_oid(cx: &mut TestAppContext, browser: &Entity<SchemaBrowser>, name: &str) -> Oid {
    browser.read_with(cx, |b, cx| {
        b.catalog(cx)
            .schemas()
            .iter()
            .find(|s| s.id.name == name)
            .map(|s| s.id.oid)
            .unwrap()
    })
}

#[gpui_kit::test]
async fn browsing_ten_thousand_tables_from_the_keyboard(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let id = app.connect(cx, db.profile("Shop")).await;
    let browser = app.browser(cx, &id);
    wait_for_loads(cx, &browser).await;
    app.render(cx);

    // The tab's focus is the tree. The schemas are listed, system schemas included.
    let names: Vec<String> = browser.read_with(cx, |b, cx| {
        b.catalog(cx)
            .schemas()
            .iter()
            .map(|s| s.id.name.clone())
            .collect()
    });
    for name in ["big", "information_schema", "pg_catalog", "public", "shop"] {
        assert!(names.contains(&name.to_owned()), "{name} in {names:?}");
    }
    let focused = app.window(cx, |window, cx| {
        browser
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
    });
    assert!(focused, "the open connection's tree has the focus");

    // Typing a schema's name finds it; Escape clears the filter and keeps it selected.
    app.type_text(cx, "big");
    assert_eq!(app.selected(cx, &browser).as_deref(), Some("big"));
    app.press(cx, "escape");
    assert_eq!(app.selected(cx, &browser).as_deref(), Some("big"));

    // Right expands it, moves into the tables folder and expands that: the first page loads.
    app.press(cx, "right right right");
    wait_for_loads(cx, &browser).await;
    app.render(cx);
    let big = schema_oid(cx, &browser, "big");
    let folder = Container::Folder(big, SchemaObjectKind::Table);
    let loaded = browser.read_with(cx, |b, cx| {
        b.catalog(cx).objects(big, SchemaObjectKind::Table).len()
    });
    assert_eq!(loaded, DEFAULT_PAGE_SIZE as usize);
    assert!(browser.read_with(cx, |b, cx| b.catalog(cx).has_more(folder)));
    assert_eq!(app.selected(cx, &browser).as_deref(), Some("Tables, 1000+"));

    // Each Enter on "Load more" loads the next page.
    while browser.read_with(cx, |b, cx| b.catalog(cx).has_more(folder)) {
        browser.update(cx, |b, cx| {
            let index = b
                .tree()
                .rows()
                .iter()
                .position(|row| row.key == RowKey::LoadMore(folder))
                .unwrap();
            b.select_row(index, cx);
        });
        app.render(cx);
        app.press(cx, "enter");
        wait_for_loads(cx, &browser).await;
    }
    app.render(cx);
    let names: Vec<String> = browser.read_with(cx, |b, cx| {
        b.catalog(cx)
            .objects(big, SchemaObjectKind::Table)
            .iter()
            .map(|t| t.id().name.clone())
            .collect()
    });
    assert_eq!(names.len(), TABLES);
    assert_eq!(names.first().map(String::as_str), Some("t_00000"));
    assert_eq!(names.last().map(String::as_str), Some("t_09999"));
    assert!(
        names.windows(2).all(|pair| pair[0] < pair[1]),
        "in name order"
    );
    assert_eq!(
        browser.read_with(cx, |b, cx| b.catalog(cx).state(folder).clone()),
        LoadState::Loaded
    );

    // The tree stays virtualized: only the rows in view are built.
    let built = app.tree_rows_built(cx);
    assert!(built < 100, "{built} rows built for {TABLES} tables");

    // Filtering 10,000 tables narrows them as each key is typed.
    app.type_text(cx, "t_0999");
    let rows = browser.read_with(cx, |b, _| b.tree().rows().len());
    assert_eq!(
        rows,
        2 + 10,
        "the schema, the folder and t_09990 to t_09999"
    );
    assert_eq!(app.selected(cx, &browser).as_deref(), Some("t_09990"));
    app.press(cx, "escape");
    assert_eq!(app.selected(cx, &browser).as_deref(), Some("t_09990"));
}

#[gpui_kit::test]
async fn go_to_finds_an_object_and_shows_its_details_and_data(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let id = app.connect(cx, db.profile("Shop")).await;
    let browser = app.browser(cx, &id);
    wait_for_loads(cx, &browser).await;

    // Go to object loads every user schema in the background, and finds what was typed.
    app.press(cx, "secondary-p");
    let dialog = app
        .window(cx, |_, cx| app.workspace.read(cx).go_to_dialog())
        .unwrap();
    wait_for_loads(cx, &browser).await;
    app.render(cx);
    let count = dialog.read_with(cx, |d, _| d.target_count());
    assert!(
        count > TABLES,
        "{count} objects, the 10,000 tables of big among them"
    );
    let shop = schema_oid(cx, &browser, "shop");
    let catalog_loaded = browser.read_with(cx, |b, cx| {
        let catalog = schema_oid_in(b, cx, "pg_catalog");
        b.catalog(cx)
            .objects(catalog, SchemaObjectKind::Table)
            .len()
    });
    assert_eq!(catalog_loaded, 0, "system schemas aren't searched");

    app.type_text(cx, "shop.orders");
    let labels = dialog.read_with(cx, |d, _| d.labels());
    assert_eq!(labels.first().map(String::as_str), Some("shop.orders"));
    app.press(cx, "enter");
    app.render(cx);
    drop(dialog);
    assert!(!app.window(cx, |window, cx| window.has_active_dialog(cx)));
    assert!(browser.read_with(cx, |b, cx| b.loading(cx).is_empty()));

    // The object is selected in its tab, with the focus on the tree.
    assert_eq!(app.selected(cx, &browser).as_deref(), Some("orders"));
    let focused = app.window(cx, |window, cx| {
        browser.read(cx).focus_handle(cx).is_focused(window)
    });
    assert!(focused);
    assert!(browser.read_with(cx, |b, _| b.tree().is_expanded(
        sextant_ui::schema_browser::NodeId::Folder(shop, SchemaObjectKind::Table)
    )));

    // Its details load once the selection rests.
    cx.executor().advance_clock(DETAILS_DELAY);
    wait_until(cx, &browser, |b, _| {
        matches!(
            b.details(),
            Some(DetailsState::Loaded(_) | DetailsState::Failed(..))
        )
    })
    .await;
    app.render(cx);
    let Some(DetailsState::Loaded(details)) = browser.read_with(cx, |b, _| b.details().cloned())
    else {
        panic!("the details loaded");
    };
    let columns: Vec<_> = details.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(columns, ["id", "customer_id", "placed_at"]);
    assert_eq!(
        details.primary_key().map(|pk| pk.columns.clone()),
        Some(vec!["id".to_owned()])
    );
    assert_eq!(details.foreign_keys().count(), 1);
    let indexes: Vec<_> = details.indexes.iter().map(|i| i.id.name.as_str()).collect();
    assert_eq!(indexes, ["orders_pkey", "orders_placed_at_idx"]);
    let ddl = details.ddl_text().unwrap();
    assert!(ddl.starts_with("CREATE TABLE shop.orders (\n"), "{ddl}");
    assert!(
        ddl.contains("ADD CONSTRAINT orders_customer_id_fkey FOREIGN KEY (customer_id)"),
        "{ddl}"
    );

    // Copying the qualified name and the DDL, and opening the data, all from the keyboard.
    app.press(cx, "secondary-shift-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("shop.orders")
    );
    app.press(cx, "secondary-alt-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some(ddl)
    );
    // Opening the data runs the query on the SQL session and shows the rows in the results
    // panel, with the focus there.
    app.press(cx, "secondary-enter");
    let results = app.window(cx, |_, cx| app.workspace.read(cx).results().clone());
    wait_until(cx, &results, |panel, _| panel.outcome().is_some()).await;
    assert_eq!(
        results.read_with(cx, |panel, _| panel.outcome().cloned()),
        Some(Outcome::Completed)
    );
    assert_eq!(rows_and_columns(cx, &results), Some((3, 3)));
    assert_eq!(value(cx, &results, Cell::new(1, 1)), Some(Value::Int4(2)));
    let focused = app.window(cx, |window, cx| {
        app.workspace.read(cx).focused_area(window, cx)
    });
    assert_eq!(focused, Some(Area::Results));

    // A table named with a keyword is quoted.
    app.press(cx, "secondary-p");
    app.type_text(cx, "shop.order");
    let labels = app
        .window(cx, |_, cx| app.workspace.read(cx).go_to_dialog())
        .unwrap()
        .read_with(cx, |d, _| d.labels());
    assert_eq!(labels.first().map(String::as_str), Some("shop.order"));
    app.press(cx, "enter");
    app.press(cx, "secondary-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("\"order\"")
    );
    // Its data opens too: the query quotes its name.
    app.press(cx, "secondary-enter");
    wait_until(cx, &results, |panel, _| panel.outcome().is_some()).await;
    assert_eq!(
        results.read_with(cx, |panel, _| panel.outcome().cloned()),
        Some(Outcome::Completed)
    );
    assert_eq!(rows_and_columns(cx, &results), Some((1, 1)));
    assert_eq!(value(cx, &results, Cell::new(0, 0)), Some(Value::Int4(7)));
}

#[gpui_kit::test]
async fn functions_and_types_show_the_ddl_pg_dump_writes(cx: &mut TestAppContext) {
    let db = Database::create_with(vec![
        "CREATE SCHEMA shop;
         CREATE FUNCTION shop.add_one(a integer) RETURNS integer
             LANGUAGE sql IMMUTABLE AS $$SELECT a + 1$$;
         COMMENT ON FUNCTION shop.add_one(integer) IS 'Adds one';
         CREATE TYPE shop.mood AS ENUM ('sad', 'ok');"
            .to_owned(),
    ]);
    let app = Harness::open(cx).await;
    let id = app.connect(cx, db.profile("Shop")).await;
    let browser = app.browser(cx, &id);
    wait_for_loads(cx, &browser).await;

    for (target, expected) in [
        (
            "shop.add_one",
            "CREATE FUNCTION shop.add_one(a integer) RETURNS integer\n    \
             LANGUAGE sql IMMUTABLE\n    AS $$SELECT a + 1$$;\n\n\
             COMMENT ON FUNCTION shop.add_one(a integer) IS 'Adds one';\n",
        ),
        (
            "shop.mood",
            "CREATE TYPE shop.mood AS ENUM (\n    'sad',\n    'ok'\n);\n",
        ),
    ] {
        app.press(cx, "secondary-p");
        wait_for_loads(cx, &browser).await;
        app.type_text(cx, target);
        app.press(cx, "enter");
        app.render(cx);
        cx.executor().advance_clock(DETAILS_DELAY);
        wait_until(cx, &browser, |b, _| {
            matches!(
                b.details(),
                Some(DetailsState::Loaded(_) | DetailsState::Failed(..))
            )
        })
        .await;
        app.render(cx);
        let Some(DetailsState::Loaded(details)) =
            browser.read_with(cx, |b, _| b.details().cloned())
        else {
            panic!("the details of {target} loaded");
        };
        assert_eq!(details.ddl_text(), Some(expected), "{target}");
        app.press(cx, "secondary-alt-c");
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some(expected)
        );
    }
}

/// How many rows the results panel's active result has fetched, and how many columns it has.
fn rows_and_columns(
    cx: &mut TestAppContext,
    results: &Entity<ResultsPanel>,
) -> Option<(usize, usize)> {
    results.read_with(cx, |panel, cx| {
        panel.read_active(cx, |grid| {
            (grid.set().fetched(), grid.set().columns().len())
        })
    })
}

/// The value in `cell` of the results panel's active result.
fn value(cx: &mut TestAppContext, results: &Entity<ResultsPanel>, cell: Cell) -> Option<Value> {
    results.read_with(cx, |panel, cx| {
        panel
            .read_active(cx, |grid| grid.set().value(cell).cloned())
            .flatten()
    })
}

fn schema_oid_in(browser: &SchemaBrowser, cx: &App, name: &str) -> Oid {
    browser
        .catalog(cx)
        .schemas()
        .iter()
        .find(|s| s.id.name == name)
        .map(|s| s.id.oid)
        .unwrap()
}

/// The schemas loaded in `browser`, by name.
fn schema_names(cx: &mut TestAppContext, browser: &Entity<SchemaBrowser>) -> Vec<String> {
    browser.read_with(cx, |b, cx| {
        b.catalog(cx)
            .schemas()
            .iter()
            .map(|s| s.id.name.clone())
            .collect()
    })
}

#[gpui_kit::test]
async fn another_database_of_the_server_opens_in_its_own_tab(cx: &mut TestAppContext) {
    let first = Database::create_with(vec!["CREATE SCHEMA first_only".to_owned()]);
    let second = first.create_another(&["CREATE SCHEMA second_only"]);
    let app = Harness::open(cx).await;
    let id = app.connect(cx, first.profile("Local")).await;
    let browser = app.browser(cx, &id);
    wait_for_loads(cx, &browser).await;
    assert!(schema_names(cx, &browser).contains(&"first_only".to_owned()));

    // "Show databases" opens the folder above the schemas, loading it on the metadata session.
    app.press(cx, "secondary-shift-d");
    wait_for_loads(cx, &browser).await;
    app.render(cx);
    let (names, current) = browser.read_with(cx, |b, cx| {
        let databases = b.catalog(cx).databases();
        (
            databases
                .iter()
                .map(|d| d.id.name.clone())
                .collect::<Vec<_>>(),
            databases
                .iter()
                .filter(|d| d.is_current)
                .map(|d| d.id.name.clone())
                .collect::<Vec<_>>(),
        )
    });
    assert!(names.contains(&second.as_str().to_owned()), "{names:?}");
    assert!(!names.iter().any(|name| name.starts_with("template")));
    assert_eq!(current, [first.name()]);
    let connected = format!("{}, connected", first.name());
    app.type_text(cx, first.name());
    assert_eq!(
        app.selected(cx, &browser).as_deref(),
        Some(connected.as_str())
    );

    // Typing the other database's name selects it; Enter opens it in a tab of its own.
    app.press(cx, "escape");
    app.type_text(cx, second.as_str());
    assert_eq!(app.selected(cx, &browser).as_deref(), Some(second.as_str()));
    app.press(cx, "enter");
    let manager = cx.update(|cx| connections::manager(cx));
    wait_until(cx, &manager, |m, _| {
        m.on_databases()
            .any(|saved| matches!(m.state(&saved.id), Some(SessionState::Open(_))))
    })
    .await;
    app.render(cx);
    let other = cx.update(|cx| manager.read(cx).on_databases().next().unwrap().id.clone());
    let titles = app.window(cx, |_, cx| app.workspace.read(cx).tab_titles(cx));
    assert_eq!(
        titles.iter().map(|t| t.to_string()).collect::<Vec<_>>(),
        ["Local".to_owned(), format!("Local · {}", second.as_str())]
    );
    let other_browser = app.browser(cx, &other);
    wait_for_loads(cx, &other_browser).await;
    let other_schemas = schema_names(cx, &other_browser);
    assert!(
        other_schemas.contains(&"second_only".to_owned()),
        "{other_schemas:?}"
    );
    assert!(!other_schemas.contains(&"first_only".to_owned()));
    let focused = app.window(cx, |window, cx| {
        other_browser
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
    });
    assert!(focused, "the new tab's tree has the focus");

    // The original tab and the saved connection are unchanged.
    assert!(schema_names(cx, &browser).contains(&"first_only".to_owned()));
    let saved = cx.update(|cx| {
        let manager = manager.read(cx);
        (
            manager.profiles().len(),
            manager.profile(&id).unwrap().database.clone(),
        )
    });
    assert_eq!(saved, (1, first.name().to_owned()));
    let opened_on = cx.update(|cx| manager.read(cx).profile(&other).unwrap().database.clone());
    assert_eq!(opened_on, second.as_str());

    // From the new tab, the first database is the saved connection: its tab comes back.
    app.press(cx, "secondary-shift-d");
    wait_for_loads(cx, &other_browser).await;
    app.type_text(cx, first.name());
    app.press(cx, "enter");
    app.render(cx);
    let active = app.window(cx, |_, cx| {
        let workspace = app.workspace.read(cx);
        workspace
            .active_tab_index()
            .map(|i| workspace.tab_titles(cx)[i].to_string())
    });
    assert_eq!(active.as_deref(), Some("Local"));
    assert_eq!(
        app.window(cx, |_, cx| app.workspace.read(cx).tab_count()),
        2
    );

    // From an editor whose connection's tab was closed, "Show databases" opens the tab again.
    app.press(cx, "secondary-n");
    let workspace = app.workspace.clone();
    app.window(cx, |window, cx| {
        workspace.update(cx, |workspace, cx| {
            let index = workspace
                .tab_titles(cx)
                .iter()
                .position(|title| title == "Local")
                .unwrap();
            workspace.close_tab(index, window, cx);
            let editor = workspace
                .tab_titles(cx)
                .iter()
                .position(|title| title == "Untitled-1")
                .unwrap();
            workspace.activate_tab(editor, window, cx);
        })
    });
    app.render(cx);
    let tab_closed = app.window(cx, |_, cx| {
        app.workspace.read(cx).connection_tab(&id).is_none()
    });
    assert!(tab_closed);
    let editor_on = app.window(cx, |_, cx| app.workspace.read(cx).active_connection(cx));
    assert_eq!(
        editor_on.as_ref(),
        Some(&id),
        "the editor runs on the saved connection"
    );
    app.press(cx, "secondary-shift-d");
    let reopened = app.browser(cx, &id);
    wait_for_loads(cx, &reopened).await;
    app.render(cx);
    let names: Vec<String> = reopened.read_with(cx, |b, cx| {
        b.catalog(cx)
            .databases()
            .iter()
            .map(|d| d.id.name.clone())
            .collect()
    });
    assert!(names.contains(&second), "{names:?}");
    let selected = app.selected(cx, &reopened).unwrap_or_default();
    assert!(selected.starts_with("Databases, "), "{selected}");
}
