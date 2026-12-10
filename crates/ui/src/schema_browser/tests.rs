//! The schema browser in a window, driven from the keyboard, loading from a stand-in source
//! whose loads the tests hold, release, fail and watch being cancelled.

use std::sync::{Arc, Mutex};

use gpui_kit::test::TestQueryExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, ElementId, Entity, Focusable as _, Keystroke, Role,
    TestAppContext, WindowOptions,
};
use sextant_core::connection::ProfileId;
use sextant_core::schema::{
    Column, Constraint, ConstraintKind, DataType, Database, Function, FunctionKind, Index,
    MaterializedView, ObjectId, Oid, PageCursor, PageRequest, Persistence, Schema, SchemaObject,
    SchemaObjectKind, Sequence, Table, TableKind, TypeKind, View, Volatility,
};
use sextant_pg::ddl::{Ddl, DdlObject, Unsupported};
use std::rc::Rc;

use super::go_to::{self, GoToObject as GoToDialog, Target};
use super::*;
use crate::schema_model::SchemaModel;
use crate::schema_model::fake::{Call, Fake, Served};

const POSTGRES_DB: Oid = Oid(5);
const TEMPLATE1: Oid = Oid(1);
const LOCAL_DB: Oid = Oid(16_384);
const ARCHIVE_DB: Oid = Oid(16_390);
const CATALOG: Oid = Oid(11);
const PUBLIC: Oid = Oid(2200);
const SHOP: Oid = Oid(16_400);
const ORDERS: Oid = Oid(16_500);
const CUSTOMERS: Oid = Oid(16_501);
const ORDER: Oid = Oid(16_502);
const ITEMS: Oid = Oid(16_503);
const SEQUENCE: Oid = Oid(16_510);
const VIEW: Oid = Oid(16_520);
const MATVIEW: Oid = Oid(16_530);
const PARTITIONED: Oid = Oid(16_540);
const PG_CLASS: Oid = Oid(1259);
const NOTES: Oid = Oid(16_600);
const ADD_ONE: Oid = Oid(16_700);
const MOOD: Oid = Oid(16_710);
const ADDRESS: Oid = Oid(16_720);
const ADDRESS_RELATION: Oid = Oid(16_721);
const ANYTHING: Oid = Oid(16_730);

const ORDERS_DDL: &str = "CREATE TABLE shop.orders (\n    id integer NOT NULL\n);\n";
const EVENTS_DDL: &str =
    "CREATE TABLE shop.events (\n    at date NOT NULL\n)\nPARTITION BY RANGE (at);\n";
const ADD_ONE_DDL: &str = "CREATE FUNCTION shop.add_one(a integer) RETURNS integer\n    \
                           LANGUAGE sql IMMUTABLE\n    AS $$SELECT a + 1$$;\n";
const MOOD_DDL: &str = "CREATE TYPE shop.mood AS ENUM (\n    'sad',\n    'ok'\n);\n";
const ADDRESS_DDL: &str = "CREATE TYPE shop.address AS (\n\tstreet text\n);\n";

fn database(oid: Oid, name: &str) -> Database {
    Database {
        id: ObjectId::new(oid.0, name),
        owner: "app".into(),
        encoding: "UTF8".into(),
        is_template: false,
        allows_connections: true,
        can_connect: true,
        is_current: false,
        comment: None,
    }
}

fn schema(oid: Oid, name: &str) -> Schema {
    Schema {
        id: ObjectId::new(oid.0, name),
        owner: "app".into(),
        is_system: name.starts_with("pg_"),
        comment: None,
    }
}

fn table(schema: Oid, oid: Oid, name: &str) -> SchemaObject {
    SchemaObject::Table(Table {
        id: ObjectId::new(oid.0, name),
        schema,
        kind: TableKind::Ordinary,
        persistence: Persistence::Permanent,
        is_partition: false,
        estimated_rows: Some(1234.0),
        owner: "app".into(),
        comment: None,
    })
}

fn column(position: i16, name: &str, data_type: &str, nullable: bool) -> Column {
    Column {
        position,
        name: name.into(),
        data_type: data_type.into(),
        type_oid: Oid(23),
        nullable,
        default: None,
        identity: None,
        generated: None,
        collation: None,
        comment: None,
    }
}

fn constraint(
    oid: u32,
    name: &str,
    kind: ConstraintKind,
    columns: &[&str],
    definition: &str,
) -> Constraint {
    Constraint {
        id: ObjectId::new(oid, name),
        table: ORDERS,
        kind,
        columns: columns.iter().map(|c| (*c).into()).collect(),
        definition: definition.into(),
        deferrable: false,
        initially_deferred: false,
        validated: true,
        enforced: true,
        foreign_key: None,
        comment: None,
    }
}

/// `pg_catalog` with one table; `public` with a table; `shop` with tables (one named with a
/// keyword, one partitioned), a view, a materialized view and a sequence.
fn served() -> Served {
    let template = Database {
        is_template: true,
        ..database(TEMPLATE1, "template1")
    };
    let current = Database {
        is_current: true,
        ..database(LOCAL_DB, "local")
    };
    let mut catalog = Served {
        databases: vec![
            database(ARCHIVE_DB, "archive"),
            current,
            database(POSTGRES_DB, "postgres"),
            template,
        ],
        schemas: vec![
            schema(CATALOG, "pg_catalog"),
            schema(PUBLIC, "public"),
            schema(SHOP, "shop"),
        ],
        ..Served::default()
    };
    let mut partitioned = table(SHOP, PARTITIONED, "events");
    if let SchemaObject::Table(table) = &mut partitioned {
        table.kind = TableKind::Partitioned;
    }
    catalog.objects.insert(
        (SHOP, SchemaObjectKind::Table),
        vec![
            table(SHOP, ORDERS, "orders"),
            table(SHOP, CUSTOMERS, "customers"),
            table(SHOP, ORDER, "order"),
            table(SHOP, ITEMS, "order_items"),
            partitioned,
        ],
    );
    catalog.objects.insert(
        (SHOP, SchemaObjectKind::View),
        vec![SchemaObject::View(View {
            id: ObjectId::new(VIEW.0, "big_orders"),
            schema: SHOP,
            owner: "app".into(),
            comment: Some("Orders over 100".into()),
        })],
    );
    catalog.objects.insert(
        (SHOP, SchemaObjectKind::MaterializedView),
        vec![SchemaObject::MaterializedView(MaterializedView {
            id: ObjectId::new(MATVIEW.0, "daily_totals"),
            schema: SHOP,
            is_populated: false,
            owner: "app".into(),
            comment: None,
        })],
    );
    catalog.objects.insert(
        (SHOP, SchemaObjectKind::Sequence),
        vec![SchemaObject::Sequence(Sequence {
            id: ObjectId::new(SEQUENCE.0, "invoice_no"),
            schema: SHOP,
            data_type: "bigint".into(),
            start: 1,
            increment: 1,
            min: 1,
            max: i64::MAX,
            cache: 1,
            cycles: false,
            owned_by: None,
            owner: "app".into(),
            comment: None,
        })],
    );
    catalog.objects.insert(
        (PUBLIC, SchemaObjectKind::Table),
        vec![table(PUBLIC, NOTES, "notes")],
    );
    catalog.objects.insert(
        (CATALOG, SchemaObjectKind::Table),
        vec![table(CATALOG, PG_CLASS, "pg_class")],
    );
    catalog.columns.insert(
        ORDERS,
        vec![
            column(1, "id", "integer", false),
            column(2, "customer_id", "integer", true),
            Column {
                default: Some("now()".into()),
                ..column(3, "placed_at", "timestamp with time zone", false)
            },
        ],
    );
    catalog.constraints.insert(
        ORDERS,
        vec![
            constraint(
                1,
                "orders_pkey",
                ConstraintKind::PrimaryKey,
                &["id"],
                "PRIMARY KEY (id)",
            ),
            constraint(
                2,
                "orders_customer_id_fkey",
                ConstraintKind::ForeignKey,
                &["customer_id"],
                "FOREIGN KEY (customer_id) REFERENCES shop.customers(id)",
            ),
        ],
    );
    catalog.indexes.insert(
        ORDERS,
        vec![Index {
            id: ObjectId::new(3, "orders_placed_at_idx"),
            table: ORDERS,
            method: "btree".into(),
            is_unique: false,
            is_primary: false,
            is_valid: true,
            nulls_not_distinct: false,
            key_columns: vec!["placed_at".into()],
            included_columns: vec![],
            predicate: None,
            definition: "CREATE INDEX orders_placed_at_idx ON shop.orders USING btree (placed_at)"
                .into(),
            comment: None,
        }],
    );
    catalog
        .ddl
        .insert(DdlObject::Relation(ORDERS), Ddl::Sql(ORDERS_DDL.into()));
    catalog.ddl.insert(
        DdlObject::Relation(PARTITIONED),
        Ddl::Sql(EVENTS_DDL.into()),
    );
    // As if the table had been replaced by another kind of relation since the list loaded.
    catalog.ddl.insert(
        DdlObject::Relation(ITEMS),
        Ddl::Unsupported(Unsupported::OtherRelation),
    );
    catalog
}

/// [`served`], with a function and types in `shop`.
fn served_with_functions_and_types() -> Served {
    let mut catalog = served();
    catalog.objects.insert(
        (SHOP, SchemaObjectKind::Function),
        vec![SchemaObject::Function(Function {
            id: ObjectId::new(ADD_ONE.0, "add_one"),
            schema: SHOP,
            kind: FunctionKind::Function,
            arguments: "a integer".into(),
            result: Some("integer".into()),
            language: "sql".into(),
            volatility: Volatility::Immutable,
            security_definer: false,
            owner: "app".into(),
            comment: None,
        })],
    );
    let data_type = |oid: Oid, name: &str, kind: TypeKind| {
        SchemaObject::Type(DataType {
            id: ObjectId::new(oid.0, name),
            schema: SHOP,
            kind,
            owner: "app".into(),
            comment: None,
        })
    };
    catalog.objects.insert(
        (SHOP, SchemaObjectKind::Type),
        vec![
            data_type(
                ADDRESS,
                "address",
                TypeKind::Composite {
                    relation: ADDRESS_RELATION,
                },
            ),
            data_type(ANYTHING, "anything", TypeKind::Pseudo),
            data_type(
                MOOD,
                "mood",
                TypeKind::Enum {
                    labels: vec!["sad".into(), "ok".into()],
                },
            ),
        ],
    );
    catalog
        .columns
        .insert(ADDRESS_RELATION, vec![column(1, "street", "text", true)]);
    for (object, ddl) in [
        (DdlObject::Function(ADD_ONE), ADD_ONE_DDL),
        (DdlObject::Type(MOOD), MOOD_DDL),
        (DdlObject::Type(ADDRESS), ADDRESS_DDL),
    ] {
        catalog.ddl.insert(object, Ddl::Sql(ddl.into()));
    }
    catalog.ddl.insert(
        DdlObject::Type(ANYTHING),
        Ddl::Unsupported(Unsupported::DependentType),
    );
    catalog
}

struct Harness {
    window: AnyWindowHandle,
    browser: Entity<SchemaBrowser>,
    model: Entity<SchemaModel>,
    fake: Fake,
    events: Arc<Mutex<Vec<BrowserEvent>>>,
}

impl Harness {
    /// A browser of [`catalog`] with pages of `page_size`, focused, with its schemas loaded
    /// unless `hold`.
    async fn open(cx: &mut TestAppContext, page_size: u32, hold: bool) -> Self {
        Self::open_with(cx, Fake::new(served()), page_size, hold).await
    }

    async fn open_with(cx: &mut TestAppContext, fake: Fake, page_size: u32, hold: bool) -> Self {
        cx.update(crate::init);
        fake.hold(hold);
        let source = fake.clone();
        let events: Arc<Mutex<Vec<BrowserEvent>>> = Arc::default();
        let seen = events.clone();
        let model = cx.new(|_| {
            SchemaModel::with_source(ProfileId::new("local"), Rc::new(fake.clone()), page_size)
        });
        let shared = model.clone();
        let (window, browser) = cx
            .update(|cx| {
                gpui_kit::open_window(WindowOptions::default(), cx, move |_, cx| {
                    let browser = cx.new(|cx| SchemaBrowser::new(shared, Rc::new(source), cx));
                    cx.subscribe(&browser, move |_, event: &BrowserEvent, _| {
                        seen.lock().unwrap().push(event.clone());
                    })
                    .detach();
                    browser
                })
            })
            .await
            .unwrap();
        let harness = Self {
            window,
            browser,
            model,
            fake,
            events,
        };
        let browser = harness.browser.clone();
        cx.update_window(window, |_, window, cx| {
            browser.read(cx).focus_handle(cx).focus(window, cx);
        })
        .unwrap();
        harness.render(cx);
        harness
    }

    fn render(&self, cx: &mut TestAppContext) {
        // Two frames: a scroll asked for in one is laid out in the next.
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

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        cx.simulate_input(self.window, text);
        self.render(cx);
    }

    fn release(&self, cx: &mut TestAppContext) {
        self.fake.release();
        self.render(cx);
    }

    /// Waits as long as the selection must rest before the details load.
    fn rest(&self, cx: &mut TestAppContext) {
        cx.executor().advance_clock(DETAILS_DELAY);
        self.render(cx);
    }

    /// The tree's rows built in the window, in order: each one's index and text.
    fn built_rows(&self, cx: &mut TestAppContext) -> Vec<(usize, String)> {
        let mut built: Vec<(usize, String)> = cx
            .update_window(self.window, |_, window, _| {
                window
                    .elements()
                    .into_iter()
                    .filter(|element| element.role() == Some(Role::TreeItem))
                    .filter_map(|element| {
                        let label = element.label()?.to_owned();
                        match element.path().last()? {
                            ElementId::NamedInteger(name, index) if name == "schema-row" => {
                                Some((*index as usize, label))
                            }
                            _ => None,
                        }
                    })
                    .collect()
            })
            .unwrap();
        built.sort();
        built.dedup();
        built
    }

    /// The tree's rows built in the window, in order, as text indented two spaces a level.
    fn rows(&self, cx: &mut TestAppContext) -> Vec<String> {
        let rows = self.browser.read_with(cx, |b, _| b.tree().rows().to_vec());
        self.built_rows(cx)
            .into_iter()
            .map(|(index, label)| format!("{}{label}", "  ".repeat(rows[index].depth)))
            .collect()
    }

    /// The selected row's text, if it is built.
    fn selected(&self, cx: &mut TestAppContext) -> Option<String> {
        let index = self
            .browser
            .read_with(cx, |b, _| b.tree().selected_index())?;
        self.built_rows(cx)
            .into_iter()
            .find(|(i, _)| *i == index)
            .map(|(_, label)| label)
    }

    /// The accessible labels in the window.
    fn labels(&self, cx: &mut TestAppContext) -> Vec<String> {
        cx.update_window(self.window, |_, window, _| {
            window
                .elements()
                .into_iter()
                .filter_map(|element| element.label().map(String::from))
                .collect()
        })
        .unwrap()
    }

    fn has_label(&self, cx: &mut TestAppContext, label: &str) -> bool {
        self.labels(cx).iter().any(|l| l == label)
    }

    fn details(&self, cx: &mut TestAppContext) -> Option<DetailsState> {
        self.browser.read_with(cx, |b, _| b.details().cloned())
    }

    fn details_focused(&self, cx: &mut TestAppContext) -> bool {
        let browser = self.browser.clone();
        cx.update_window(self.window, |_, window, cx| {
            browser.read(cx).details_focus_handle().is_focused(window)
        })
        .unwrap()
    }

    fn tree_focused(&self, cx: &mut TestAppContext) -> bool {
        let browser = self.browser.clone();
        cx.update_window(self.window, |_, window, cx| {
            browser.read(cx).focus_handle(cx).is_focused(window)
        })
        .unwrap()
    }

    /// Selects `shop`, expands it and its tables, and waits for them.
    fn open_shop_tables(&self, cx: &mut TestAppContext) {
        self.press(cx, "home down down down right right right");
        self.release(cx);
    }

    /// Selects the built row reading `label`.
    fn select(&self, cx: &mut TestAppContext, label: &str) {
        let index = self
            .built_rows(cx)
            .into_iter()
            .find(|(_, row)| row == label)
            .map(|(index, _)| index)
            .unwrap_or_else(|| panic!("no row {label:?} in {:?}", self.rows(cx)));
        self.browser
            .update(cx, |browser, cx| browser.select_row(index, cx));
        self.render(cx);
    }
}

#[gpui_kit::test]
async fn schemas_load_when_the_browser_opens_and_folders_load_on_expand(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, true).await;
    assert_eq!(
        h.rows(cx),
        ["Databases", "Loading…"],
        "the databases folder, and a spinner row while the schemas load"
    );
    assert!(
        h.fake
            .pending()
            .contains(&Call::Schemas(PageRequest::first(100)))
    );

    h.release(cx);
    assert_eq!(h.rows(cx), ["Databases", "pg_catalog", "public", "shop"]);
    assert_eq!(h.selected(cx), None);
    assert!(
        !h.fake.calls().contains(&Call::Databases),
        "the databases load only when their folder is opened"
    );

    // Down selects the first row; the arrows move through the schemas.
    h.press(cx, "down down down down");
    assert_eq!(h.selected(cx).as_deref(), Some("shop"));
    h.press(cx, "right");
    assert_eq!(
        h.rows(cx),
        [
            "Databases",
            "pg_catalog",
            "public",
            "shop",
            "  Tables",
            "  Views",
            "  Materialized views",
            "  Sequences",
            "  Functions",
            "  Types",
        ],
        "a schema opens to one folder per kind, without loading anything"
    );
    assert!(h.fake.pending().is_empty());

    // Right again moves into the first folder, and once more expands it, which loads it.
    h.press(cx, "right right");
    assert_eq!(h.selected(cx).as_deref(), Some("Tables"));
    assert_eq!(
        h.fake.pending(),
        [Call::Objects(
            SHOP,
            SchemaObjectKind::Table,
            PageRequest::first(100)
        )]
    );
    assert!(h.rows(cx).contains(&"    Loading…".to_owned()));

    h.release(cx);
    let rows = h.rows(cx);
    assert_eq!(
        rows[4..10],
        [
            "  Tables, 5",
            "    customers",
            "    events, partitioned table",
            "    order",
            "    order_items",
            "    orders",
        ],
        "objects in name order, with their count on the folder"
    );

    // Left collapses the folder, left again moves to the schema, and once more collapses it.
    h.press(cx, "left");
    assert_eq!(h.rows(cx).len(), 10);
    h.press(cx, "left left");
    assert_eq!(h.rows(cx), ["Databases", "pg_catalog", "public", "shop"]);
    assert_eq!(h.selected(cx).as_deref(), Some("shop"));

    // Opening it again shows what was loaded without loading it again.
    let calls = h.fake.calls().len();
    h.press(cx, "right right right");
    assert_eq!(h.rows(cx).len(), 15);
    assert_eq!(h.fake.calls().len(), calls);
}

#[gpui_kit::test]
async fn collapsing_a_folder_while_it_loads_cancels_the_load(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, true).await;
    h.release(cx);
    h.press(cx, "home down down down right right right");
    let tables = Call::Objects(SHOP, SchemaObjectKind::Table, PageRequest::first(100));
    assert_eq!(h.fake.pending(), std::slice::from_ref(&tables));
    assert_eq!(
        h.browser.read_with(cx, |b, cx| b.loading(cx)),
        [Container::Folder(SHOP, SchemaObjectKind::Table)]
    );

    h.press(cx, "left");
    assert_eq!(
        h.fake.cancelled(),
        [tables],
        "collapsing sends a cancel request"
    );
    assert!(h.fake.pending().is_empty());
    assert!(h.browser.read_with(cx, |b, cx| b.loading(cx).is_empty()));
    assert_eq!(
        h.browser.read_with(cx, |b, cx| b
            .catalog(cx)
            .state(Container::Folder(SHOP, SchemaObjectKind::Table))
            .clone()),
        LoadState::NotLoaded,
        "the folder loads again when it is expanded again"
    );

    h.press(cx, "right");
    assert_eq!(h.fake.pending().len(), 1);
    h.release(cx);
    assert!(h.rows(cx).contains(&"    orders".to_owned()));
}

#[gpui_kit::test]
async fn closing_the_browser_cancels_what_still_loads(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, true).await;
    h.release(cx);
    h.press(cx, "home down down down right right right");
    assert_eq!(h.fake.pending().len(), 1);

    let window = h.window;
    let Harness { browser, fake, .. } = h;
    drop(browser);
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        fake.cancelled(),
        [Call::Objects(
            SHOP,
            SchemaObjectKind::Table,
            PageRequest::first(100)
        )]
    );
}

#[gpui_kit::test]
async fn large_folders_load_a_page_at_a_time(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 2, false).await;
    assert_eq!(
        h.rows(cx),
        ["Databases", "pg_catalog", "public", "Load more"]
    );
    assert_eq!(
        h.fake
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Schemas(_)))
            .count(),
        1
    );

    h.press(cx, "end enter");
    assert_eq!(h.rows(cx), ["Databases", "pg_catalog", "public", "shop"]);

    h.open_shop_tables(cx);
    let rows = h.rows(cx);
    assert_eq!(rows[4], "  Tables, 2+", "the count says more remain");
    assert_eq!(
        rows[5..8],
        [
            "    customers",
            "    events, partitioned table",
            "    Load more"
        ]
    );

    // Enter on "Load more" loads the next page after the last name shown.
    h.select(cx, "Load more");
    h.press(cx, "enter");
    assert!(h.fake.calls().contains(&Call::Objects(
        SHOP,
        SchemaObjectKind::Table,
        PageRequest::after(
            PageCursor::after(&ObjectId::new(PARTITIONED.0, "events")),
            2
        )
    )));
    h.select(cx, "Load more");
    h.press(cx, "enter");
    assert_eq!(
        h.rows(cx)[4..10],
        [
            "  Tables, 5",
            "    customers",
            "    events, partitioned table",
            "    order",
            "    order_items",
            "    orders",
        ]
    );
}

#[gpui_kit::test]
async fn the_databases_open_from_the_keyboard(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, true).await;
    h.release(cx);

    // Home selects the databases folder; Right opens it, which loads the databases.
    h.press(cx, "home");
    assert_eq!(h.selected(cx).as_deref(), Some("Databases"));
    h.press(cx, "right");
    assert_eq!(h.fake.pending(), [Call::Databases]);
    assert_eq!(h.rows(cx)[..2], ["Databases", "  Loading…"]);
    h.release(cx);
    assert_eq!(
        h.rows(cx)[..5],
        [
            "Databases, 3",
            "  archive",
            "  local, connected",
            "  postgres",
            "pg_catalog",
        ],
        "the databases the user can open, the connected one marked, templates left out"
    );

    // Enter on another database asks to open it; on the connected one it does nothing.
    h.press(cx, "down");
    assert_eq!(h.selected(cx).as_deref(), Some("archive"));
    h.press(cx, "enter");
    h.press(cx, "down enter");
    assert_eq!(h.selected(cx).as_deref(), Some("local, connected"));
    h.press(cx, "down secondary-enter enter");
    let opened: Vec<_> = h
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            BrowserEvent::OpenDatabase { database } => Some(database.clone()),
            BrowserEvent::OpenData { .. } => None,
        })
        .collect();
    assert_eq!(opened, ["archive", "postgres"]);
    assert!(h.details(cx).is_none(), "a database has no object details");

    // Its name copies, and F5 loads the list again.
    h.press(cx, "secondary-c");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("postgres"));
    h.press(cx, "f5");
    assert_eq!(
        h.fake
            .calls()
            .iter()
            .filter(|c| **c == Call::Databases)
            .count(),
        2
    );

    // Typing finds a database by name.
    h.type_text(cx, "arch");
    assert_eq!(h.rows(cx), ["Databases", "  archive"]);
    assert_eq!(h.selected(cx).as_deref(), Some("archive"));
    h.press(cx, "escape");

    // Left goes up to the folder, and again closes it.
    h.press(cx, "left left");
    assert_eq!(h.rows(cx)[..2], ["Databases, 3", "pg_catalog"]);
    assert_eq!(h.selected(cx).as_deref(), Some("Databases, 3"));
}

#[gpui_kit::test]
async fn closing_the_databases_while_they_load_cancels_and_a_failure_says_why(
    cx: &mut TestAppContext,
) {
    let h = Harness::open(cx, 100, true).await;
    h.release(cx);
    h.press(cx, "home right");
    assert_eq!(h.fake.pending(), [Call::Databases]);
    h.press(cx, "left");
    assert_eq!(h.fake.cancelled(), [Call::Databases]);
    assert!(h.browser.read_with(cx, |b, cx| b.loading(cx).is_empty()));

    h.fake.hold(false);
    h.fake.fail(|call| *call == Call::Databases);
    h.press(cx, "right");
    let failed = h.rows(cx)[1].clone();
    assert!(
        failed.starts_with("  Couldn't load: ") && failed.contains("unavailable"),
        "{failed}"
    );
    h.fake.fail(|_| false);
    h.press(cx, "down enter");
    assert_eq!(h.rows(cx)[1], "  archive");
}

#[gpui_kit::test]
async fn show_databases_opens_the_folder_and_focuses_the_tree(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    h.type_text(cx, "shop");
    h.press(cx, "tab");
    assert!(h.details_focused(cx));

    let browser = h.browser.clone();
    cx.update_window(h.window, |_, window, cx| {
        browser.update(cx, |b, cx| b.show_databases(window, cx))
    })
    .unwrap();
    h.render(cx);
    assert!(h.tree_focused(cx));
    assert!(!h.browser.read_with(cx, |b, _| b.tree().filtering()));
    assert_eq!(h.selected(cx).as_deref(), Some("Databases, 3"));
    assert_eq!(h.rows(cx)[1], "  archive");
    h.press(cx, "down enter");
    assert!(matches!(
        h.events.lock().unwrap().last(),
        Some(BrowserEvent::OpenDatabase { database }) if database == "archive"
    ));
}

#[gpui_kit::test]
async fn a_failed_load_says_why_and_enter_tries_again(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    h.fake.fail(Call::folder(SHOP, SchemaObjectKind::Table));
    h.open_shop_tables(cx);
    let rows = h.rows(cx);
    assert!(
        rows.iter().any(|row| row.starts_with("    Couldn't load: ")
            && row.contains("the catalog is unavailable")
            && row.ends_with("Press Enter to try again.")),
        "{rows:?}"
    );

    h.fake.lock().failing = None;
    h.press(cx, "down enter");
    assert!(h.rows(cx).contains(&"    orders".to_owned()));
}

#[gpui_kit::test]
async fn typing_filters_the_loaded_objects_and_escape_clears(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    h.open_shop_tables(cx);
    h.select(cx, "orders");

    h.type_text(cx, "ORD");
    assert_eq!(
        h.rows(cx),
        [
            "shop",
            "  Tables, 5",
            "    order",
            "    order_items",
            "    orders",
        ],
        "only matching objects, under their schema and folder, ignoring case"
    );
    assert!(h.has_label(cx, "Filter: ORD (Esc clears)"));
    assert_eq!(
        h.selected(cx).as_deref(),
        Some("orders"),
        "the selection stays"
    );

    h.type_text(cx, "er_");
    assert_eq!(h.rows(cx), ["shop", "  Tables, 5", "    order_items"]);
    assert_eq!(h.selected(cx).as_deref(), Some("order_items"));

    h.type_text(cx, "x");
    assert!(h.rows(cx).is_empty());
    assert!(h.has_label(
        cx,
        "No loaded object contains \"ORDer_x\". Open its folder first, or use \"Go to object\"."
    ));

    h.press(cx, "backspace backspace backspace");
    assert_eq!(
        h.browser.read_with(cx, |b, _| b.tree().filter().to_owned()),
        "ORDe"
    );
    assert_eq!(h.rows(cx).len(), 5);

    h.press(cx, "escape");
    assert!(!h.browser.read_with(cx, |b, _| b.tree().filtering()));
    assert_eq!(h.rows(cx).len(), 15);
    assert_eq!(
        h.selected(cx).as_deref(),
        Some("order_items"),
        "clearing keeps the selected object, now shown in its place"
    );
}

#[gpui_kit::test]
async fn details_load_once_the_selection_rests(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    h.open_shop_tables(cx);
    let details_calls = |h: &Harness| {
        h.fake
            .calls()
            .into_iter()
            .filter(|c| {
                matches!(
                    c,
                    Call::Columns(_) | Call::Constraints(_) | Call::Indexes(_) | Call::Ddl(_)
                )
            })
            .collect::<Vec<_>>()
    };

    // Passing over objects with the arrows doesn't load them.
    h.select(cx, "customers");
    h.press(cx, "down down down down");
    assert_eq!(h.selected(cx).as_deref(), Some("orders"));
    assert!(details_calls(&h).is_empty());
    assert!(matches!(h.details(cx), Some(DetailsState::Loading(_))));
    assert!(h.has_label(cx, "Loading…"));

    h.rest(cx);
    assert_eq!(
        details_calls(&h),
        [
            Call::Columns(ORDERS),
            Call::Constraints(ORDERS),
            Call::Indexes(ORDERS),
            Call::Ddl(DdlObject::Relation(ORDERS))
        ],
        "a table's columns, keys, indexes and DDL load together"
    );
    let Some(DetailsState::Loaded(details)) = h.details(cx) else {
        panic!("details loaded");
    };
    assert_eq!(details.columns.len(), 3);
    let labels = h.labels(cx);
    for label in [
        "shop.orders",
        "Columns",
        "Keys and constraints",
        "Indexes",
        "DDL",
        ORDERS_DDL,
    ] {
        assert!(
            labels.contains(&label.to_owned()),
            "{label:?} in {labels:?}"
        );
    }

    // A partitioned table shows its DDL, line by line.
    h.press(cx, "up up up");
    h.rest(cx);
    assert_eq!(h.selected(cx).as_deref(), Some("events, partitioned table"));
    let Some(DetailsState::Loaded(details)) = h.details(cx) else {
        panic!("details loaded");
    };
    assert_eq!(details.ddl, Some(Ddl::Sql(EVENTS_DDL.into())));
    assert!(h.has_label(cx, EVENTS_DDL));

    // A relation whose DDL isn't generated says so.
    h.select(cx, "order_items");
    h.rest(cx);
    let Some(DetailsState::Loaded(details)) = h.details(cx) else {
        panic!("details loaded");
    };
    assert_eq!(
        details.ddl,
        Some(Ddl::Unsupported(Unsupported::OtherRelation))
    );
    assert!(h.has_label(cx, "DDL"));

    // Selecting a folder clears the details.
    h.select(cx, "Tables, 5");
    assert_eq!(h.details(cx), None);
    assert!(h.has_label(cx, "Details"));
}

#[gpui_kit::test]
async fn functions_and_types_show_their_ddl_and_copy_it(cx: &mut TestAppContext) {
    let fake = Fake::new(served_with_functions_and_types());
    let h = Harness::open_with(cx, fake, 100, false).await;
    let details_calls = |h: &Harness| {
        h.fake
            .calls()
            .into_iter()
            .filter(|c| matches!(c, Call::Columns(_) | Call::Ddl(_)))
            .collect::<Vec<_>>()
    };
    h.select(cx, "shop");
    h.press(cx, "right");
    h.select(cx, "Functions");
    h.press(cx, "right");
    h.release(cx);
    h.select(cx, "add_one(a integer)");
    h.rest(cx);
    assert_eq!(
        details_calls(&h),
        [Call::Ddl(DdlObject::Function(ADD_ONE))],
        "a function loads its DDL, by its OID among the functions"
    );
    assert!(h.has_label(cx, "DDL") && h.has_label(cx, ADD_ONE_DDL));
    h.press(cx, "secondary-alt-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some(ADD_ONE_DDL)
    );

    h.select(cx, "Types");
    h.press(cx, "right");
    h.release(cx);
    // A composite type loads its attributes too.
    h.select(cx, "address");
    h.rest(cx);
    assert_eq!(
        details_calls(&h)[1..],
        [
            Call::Columns(ADDRESS_RELATION),
            Call::Ddl(DdlObject::Type(ADDRESS))
        ]
    );
    assert!(h.has_label(cx, ADDRESS_DDL));
    h.select(cx, "mood");
    h.rest(cx);
    assert_eq!(
        details_calls(&h).last(),
        Some(&Call::Ddl(DdlObject::Type(MOOD)))
    );
    h.press(cx, "secondary-alt-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some(MOOD_DDL)
    );

    // A type without DDL of its own says so, and there is nothing to copy.
    h.select(cx, "anything");
    h.rest(cx);
    let Some(DetailsState::Loaded(details)) = h.details(cx) else {
        panic!("details loaded");
    };
    assert_eq!(
        details.ddl,
        Some(Ddl::Unsupported(Unsupported::DependentType))
    );
    assert!(h.has_label(cx, "DDL") && !h.has_label(cx, MOOD_DDL));
    h.press(cx, "secondary-alt-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some(MOOD_DDL)
    );
}

#[gpui_kit::test]
async fn a_new_selection_cancels_the_details_still_loading(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    h.open_shop_tables(cx);
    h.select(cx, "orders");
    h.fake.hold(true);
    h.rest(cx);
    assert_eq!(h.fake.pending().len(), 4);

    h.select(cx, "customers");
    let mut cancelled = h.fake.cancelled();
    cancelled.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(
        cancelled,
        [
            Call::Columns(ORDERS),
            Call::Constraints(ORDERS),
            Call::Ddl(DdlObject::Relation(ORDERS)),
            Call::Indexes(ORDERS)
        ]
    );
    h.fake.hold(false);
    h.rest(cx);
    let Some(DetailsState::Loaded(details)) = h.details(cx) else {
        panic!("details loaded");
    };
    assert_eq!(details.object.id().oid, CUSTOMERS);
}

#[gpui_kit::test]
async fn details_that_fail_say_why(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    h.open_shop_tables(cx);
    h.fake.fail(|call| matches!(call, Call::Indexes(_)));
    h.select(cx, "orders");
    h.rest(cx);
    assert!(matches!(h.details(cx), Some(DetailsState::Failed(..))));
    let labels = h.labels(cx);
    assert!(
        labels
            .iter()
            .any(|l| l.starts_with("Couldn't load: ") && l.contains("the catalog is unavailable")),
        "{labels:?}"
    );
}

#[gpui_kit::test]
async fn names_are_copied_quoted_as_sql_needs(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    h.open_shop_tables(cx);

    h.select(cx, "order");
    h.press(cx, "secondary-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("\"order\"")
    );
    h.press(cx, "secondary-shift-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("shop.\"order\"")
    );

    h.select(cx, "shop");
    h.press(cx, "secondary-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("shop")
    );

    h.select(cx, "orders");
    h.rest(cx);
    h.press(cx, "secondary-alt-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some(ORDERS_DDL)
    );
}

#[gpui_kit::test]
async fn open_data_reads_the_first_rows_of_a_table_or_view(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    h.open_shop_tables(cx);

    h.select(cx, "order");
    h.press(cx, "enter");
    h.select(cx, "orders");
    h.press(cx, "secondary-enter");
    let events = h.events.lock().unwrap().clone();
    let sql: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            BrowserEvent::OpenData { sql, .. } => Some(sql.as_str()),
            BrowserEvent::OpenDatabase { .. } => None,
        })
        .collect();
    assert_eq!(
        sql,
        [
            "SELECT * FROM shop.\"order\" LIMIT 1000",
            "SELECT * FROM shop.orders LIMIT 1000"
        ]
    );

    // A sequence has no rows to show, and nor has a materialized view that was never refreshed.
    h.select(cx, "Tables, 5");
    h.press(cx, "left down down");
    h.release(cx);
    h.press(cx, "right down");
    h.release(cx);
    assert_eq!(
        h.selected(cx).as_deref(),
        Some("daily_totals, not populated")
    );
    h.press(cx, "secondary-enter");
    assert_eq!(h.events.lock().unwrap().len(), 2);
}

#[gpui_kit::test]
async fn refresh_loads_the_selected_folder_and_details_again(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    h.open_shop_tables(cx);
    h.select(cx, "orders");
    h.rest(cx);

    h.fake
        .lock()
        .catalog
        .objects
        .get_mut(&(SHOP, SchemaObjectKind::Table))
        .unwrap()
        .push(table(SHOP, Oid(16_999), "refunds"));
    let before = h.fake.calls().len();
    h.press(cx, "f5");
    let calls = h.fake.calls()[before..].to_vec();
    assert!(calls.contains(&Call::Objects(
        SHOP,
        SchemaObjectKind::Table,
        PageRequest::first(100)
    )));
    assert!(
        calls.contains(&Call::Columns(ORDERS)),
        "details load at once: {calls:?}"
    );
    assert!(h.rows(cx).contains(&"    refunds".to_owned()));
    assert_eq!(
        h.selected(cx).as_deref(),
        Some("orders"),
        "the selection stays"
    );

    // On a schema, refresh loads the list of schemas and the schema's loaded folders.
    h.select(cx, "shop");
    let before = h.fake.calls().len();
    h.press(cx, "f5");
    let calls = h.fake.calls()[before..].to_vec();
    assert!(
        calls.contains(&Call::Schemas(PageRequest::first(100))),
        "{calls:?}"
    );
    assert!(calls.contains(&Call::Objects(
        SHOP,
        SchemaObjectKind::Table,
        PageRequest::first(100)
    )));
}

#[gpui_kit::test]
async fn the_browser_and_completion_share_what_they_load(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    h.fake.lock().catalog.search_path = vec!["shop".into()];
    // An editor completes on the connection: the model loads the searched schemas in full.
    h.model.update(cx, |model, cx| model.enable_completion(cx));
    h.render(cx);
    let suggest = |cx: &mut TestAppContext, sql: &str| {
        let index = h.model.read_with(cx, |model, _| model.index());
        sextant_pg::complete::complete(&index, sql, sql.len(), 10)
            .map(|found| {
                found
                    .suggestions
                    .into_iter()
                    .map(|s| s.label)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    assert_eq!(suggest(cx, "SELECT * FROM refu"), Vec::<String>::new());

    // Expanding what completion loaded loads nothing more.
    let before = h.fake.calls().len();
    h.open_shop_tables(cx);
    assert_eq!(
        h.fake.calls().len(),
        before,
        "{:?}",
        &h.fake.calls()[before..]
    );
    assert!(h.rows(cx).contains(&"    orders".to_owned()));

    // Refreshing the folder in the browser changes what completion suggests.
    h.fake
        .lock()
        .catalog
        .objects
        .get_mut(&(SHOP, SchemaObjectKind::Table))
        .unwrap()
        .push(table(SHOP, Oid(16_999), "refunds"));
    h.select(cx, "Tables, 5");
    h.press(cx, "f5");
    assert_eq!(suggest(cx, "SELECT * FROM refu"), ["refunds"]);
    assert!(h.rows(cx).contains(&"    refunds".to_owned()));
}

#[gpui_kit::test]
async fn tab_moves_between_the_tree_and_the_details(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    h.open_shop_tables(cx);
    h.select(cx, "orders");
    h.rest(cx);
    assert!(h.tree_focused(cx));

    h.press(cx, "tab");
    assert!(h.details_focused(cx));
    // In the details, the arrows scroll instead of moving the selection.
    h.press(cx, "down pagedown up");
    assert_eq!(h.selected(cx).as_deref(), Some("orders"));
    h.press(cx, "secondary-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("orders"),
        "the browser's commands work from the details too"
    );

    h.press(cx, "escape");
    assert!(h.tree_focused(cx));
    h.press(cx, "tab shift-tab");
    assert!(h.tree_focused(cx));
}

#[gpui_kit::test]
async fn the_browser_scrolls_smoothly_through_ten_thousand_tables(cx: &mut TestAppContext) {
    let mut catalog = served();
    let tables: Vec<SchemaObject> = (0..10_000u32)
        .map(|i| table(PUBLIC, Oid(100_000 + i), &format!("table_{i:05}")))
        .collect();
    catalog
        .objects
        .insert((PUBLIC, SchemaObjectKind::Table), tables);
    let h = Harness::open_with(cx, Fake::new(catalog), 1000, false).await;
    h.press(cx, "home down down right right right");
    let more = RowKey::LoadMore(Container::Folder(PUBLIC, SchemaObjectKind::Table));
    for _ in 0..9 {
        // The "Load more" row is far down the list: select it as the arrows would.
        h.browser.update(cx, |b, cx| {
            let index = b
                .tree()
                .rows()
                .iter()
                .position(|row| row.key == more)
                .unwrap();
            b.select_row(index, cx);
        });
        h.render(cx);
        assert_eq!(
            h.selected(cx).as_deref(),
            Some("Load more"),
            "scrolled into view"
        );
        h.press(cx, "enter");
    }
    assert_eq!(
        h.browser.read_with(cx, |b, cx| b
            .catalog(cx)
            .objects(PUBLIC, SchemaObjectKind::Table)
            .len()),
        10_000
    );

    // Only the rows in view are built.
    let built = h.rows(cx).len();
    assert!(built < 100, "{built} rows built for 10,000");

    // End jumps to the last row, past the 10,000 tables, and keeps it in view; Page Up
    // moves back a page at a time.
    h.press(cx, "end");
    assert_eq!(h.selected(cx).as_deref(), Some("shop"));
    h.press(cx, "up up up up up up");
    assert_eq!(h.selected(cx).as_deref(), Some("table_09999"));
    h.press(cx, "pageup");
    assert_eq!(h.selected(cx).as_deref(), Some("table_09979"));
    h.press(cx, "home");
    assert_eq!(h.selected(cx).as_deref(), Some("Databases"));
    let built = h.rows(cx);
    assert_eq!(built[0], "Databases", "scrolled back to the top");

    h.type_text(cx, "table_0999");
    assert_eq!(
        h.browser.read_with(cx, |b, _| b.tree().rows().len()),
        2 + 10
    );
}

// Go to object.

impl Harness {
    fn open_go_to(&self, cx: &mut TestAppContext) -> (Entity<GoToDialog>, Arc<Mutex<Vec<Target>>>) {
        let chosen: Arc<Mutex<Vec<Target>>> = Arc::default();
        let record = chosen.clone();
        let browser = self.browser.clone();
        let dialog = cx
            .update_window(self.window, |_, window, cx| {
                go_to::open(
                    vec![("Local".into(), browser)],
                    move |target, _, _| record.lock().unwrap().push(target.clone()),
                    window,
                    cx,
                )
            })
            .unwrap();
        self.render(cx);
        (dialog, chosen)
    }

    /// Types `text` and draws a frame, without letting background work run: a ranking started
    /// by a key is still running when the next key comes.
    fn type_while_ranking(&self, cx: &mut TestAppContext, text: &'static str) {
        for (offset, key) in text.char_indices() {
            let key = Keystroke::parse(&text[offset..offset + key.len_utf8()]).unwrap();
            cx.dispatch_keystroke(self.window, key);
        }
        cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }
}

/// Records what the dialog shows each time it changes.
fn record_shown(
    cx: &mut TestAppContext,
    dialog: &Entity<GoToDialog>,
) -> Arc<Mutex<Vec<Vec<String>>>> {
    let seen: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let record = seen.clone();
    cx.update(|cx| {
        cx.observe(dialog, move |dialog, cx| {
            let labels = dialog.read(cx).labels();
            let mut seen = record.lock().unwrap();
            if seen.last() != Some(&labels) {
                seen.push(labels);
            }
        })
        .detach();
    });
    seen
}

#[gpui_kit::test]
async fn go_to_loads_every_user_schema_and_shows_the_chosen_object(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 2, false).await;
    // Load the last page of schemas.
    h.press(cx, "end enter");
    h.fake.hold(true);
    let (dialog, chosen) = h.open_go_to(cx);

    // Everything in the user schemas loads, page by page; pg_catalog doesn't.
    for _ in 0..10 {
        h.release(cx);
    }
    let calls = h.fake.calls();
    assert!(
        calls
            .iter()
            .any(Call::folder(SHOP, SchemaObjectKind::Table))
    );
    assert!(
        calls
            .iter()
            .any(Call::folder(PUBLIC, SchemaObjectKind::Sequence))
    );
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, Call::Objects(CATALOG, ..)))
    );
    assert_eq!(dialog.read_with(cx, |d, _| d.target_count()), 9);
    assert!(h.has_label(cx, "9 objects"));

    h.type_text(cx, "shoporder");
    let labels = dialog.read_with(cx, |d, _| d.labels());
    assert_eq!(labels[0], "shop.order");
    assert!(labels.contains(&"shop.order_items".to_owned()));
    assert!(!labels.contains(&"public.notes".to_owned()));

    h.press(cx, "down enter");
    let chosen = chosen.lock().unwrap().clone();
    assert_eq!(chosen.len(), 1);
    assert_eq!(chosen[0].label, labels[1]);
    assert_eq!(chosen[0].profile, ProfileId::new("local"));

    // Showing it reveals it in the tree and selects it.
    let target = chosen[0].clone();
    let browser = h.browser.clone();
    cx.update_window(h.window, |_, window, cx| {
        browser.update(cx, |b, cx| b.reveal(target.kind, target.oid, window, cx))
    })
    .unwrap();
    h.render(cx);
    assert_eq!(
        h.selected(cx),
        Some(labels[1].trim_start_matches("shop.").to_owned())
    );
}

#[gpui_kit::test]
async fn closing_go_to_cancels_its_loads(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    h.fake.hold(true);
    let (dialog, _) = h.open_go_to(cx);
    // Only the open dialog keeps itself alive.
    drop(dialog);
    let pending = h.fake.pending();
    assert!(!pending.is_empty());
    assert!(h.has_label(cx, "Loading objects… 0 so far"));

    h.press(cx, "escape");
    let mut cancelled = h.fake.cancelled();
    let mut pending = pending;
    cancelled.sort_by_key(|c| format!("{c:?}"));
    pending.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(cancelled, pending);
    assert!(h.browser.read_with(cx, |b, cx| b.loading(cx).is_empty()));
}

#[gpui_kit::test]
async fn go_to_says_when_nothing_matches(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    let (dialog, _) = h.open_go_to(cx);
    h.type_text(cx, "zzz");
    assert!(dialog.read_with(cx, |d, _| d.shown().is_empty()));
    assert!(h.has_label(cx, "No matching objects"));
}

#[gpui_kit::test]
async fn a_query_typed_while_a_ranking_runs_replaces_it(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    let (dialog, _) = h.open_go_to(cx);
    let everything = dialog.read_with(cx, |d, _| d.labels());
    assert_eq!(everything.len(), 9);
    let seen = record_shown(cx, &dialog);

    // The ranking for "s" starts in the background; until it arrives, the dialog keeps showing
    // the last one, and doesn't say that nothing matches.
    h.type_while_ranking(cx, "s");
    assert!(dialog.read_with(cx, |d, _| d.is_ranking()));
    assert_eq!(dialog.read_with(cx, |d, _| d.labels()), everything);
    assert!(!h.has_label(cx, "No matching objects"));

    // More is typed while it still runs: the newer query replaces it.
    h.type_while_ranking(cx, "hoporder");
    h.render(cx);
    assert!(!dialog.read_with(cx, |d, _| d.is_ranking()));
    let labels = dialog.read_with(cx, |d, _| d.labels());
    assert_eq!(labels[0], "shop.order");
    assert!(labels.contains(&"shop.order_items".to_owned()));
    assert!(!labels.contains(&"public.notes".to_owned()));
    assert_eq!(
        *seen.lock().unwrap(),
        [everything, labels],
        "the ranking for \"s\" was never shown"
    );

    // A query that matches nothing says so once its ranking arrives.
    h.type_while_ranking(cx, "zzz");
    assert!(!h.has_label(cx, "No matching objects"));
    h.render(cx);
    assert!(dialog.read_with(cx, |d, _| d.shown().is_empty()));
    assert!(h.has_label(cx, "No matching objects"));
}

#[gpui_kit::test]
async fn enter_while_a_ranking_runs_goes_to_the_best_match_of_the_query(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    let (dialog, chosen) = h.open_go_to(cx);
    let everything = dialog.read_with(cx, |d, _| d.labels());
    assert_ne!(everything[0], "shop.order_items");

    // Enter comes before the ranking for the query arrives: what is chosen is still what the
    // query finds, not the row shown before.
    h.type_while_ranking(cx, "shopitems");
    assert!(dialog.read_with(cx, |d, _| d.is_ranking()));
    assert_eq!(dialog.read_with(cx, |d, _| d.labels()), everything);

    h.press(cx, "enter");
    let chosen = chosen.lock().unwrap().clone();
    assert_eq!(chosen.len(), 1);
    assert_eq!(chosen[0].label, "shop.order_items");
}

#[gpui_kit::test]
async fn objects_arriving_while_a_ranking_runs_are_ranked_too(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    h.fake.hold(true);
    let (dialog, _) = h.open_go_to(cx);
    assert_eq!(dialog.read_with(cx, |d, _| d.target_count()), 0);

    // The query's ranking hasn't run when the objects arrive: the ranking that runs is of the
    // new objects, for the query.
    h.type_while_ranking(cx, "shoporder");
    for _ in 0..10 {
        h.release(cx);
    }
    assert_eq!(dialog.read_with(cx, |d, _| d.target_count()), 9);
    assert!(!dialog.read_with(cx, |d, _| d.is_ranking()));
    let labels = dialog.read_with(cx, |d, _| d.labels());
    assert_eq!(labels[0], "shop.order");
    assert!(!labels.contains(&"public.notes".to_owned()));
}

/// What "go to object" listed before it took in objects a page at a time: every object the
/// browser has loaded, read again.
fn every_object(h: &Harness, cx: &mut TestAppContext) -> Vec<Target> {
    h.browser.read_with(cx, |browser, cx| {
        let catalog = browser.catalog(cx);
        catalog
            .all_objects()
            .map(|object| {
                let schema = catalog
                    .schema(object.schema())
                    .map_or("", |schema| schema.id.name.as_str());
                Target {
                    profile: browser.profile(cx).clone(),
                    kind: object.kind(),
                    oid: object.id().oid,
                    label: format!("{schema}.{}", super::view::object_label(object)),
                    kind_label: super::view::object_kind_label(object, cx),
                    connection: "Local".into(),
                }
            })
            .collect()
    })
}

fn listed(dialog: &Entity<GoToDialog>, cx: &mut TestAppContext) -> Vec<Target> {
    dialog.read_with(cx, |dialog, _| {
        dialog
            .targets()
            .iter()
            .map(|target| Target::clone(target))
            .collect()
    })
}

#[gpui_kit::test]
async fn go_to_lists_the_objects_in_the_order_they_load_page_by_page(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 2, false).await;
    h.press(cx, "end enter");
    h.fake.hold(true);
    let (dialog, _) = h.open_go_to(cx);
    assert!(listed(&dialog, cx).is_empty());

    // Each page is taken in where its folder lists it, not at the end.
    for _ in 0..10 {
        h.release(cx);
        assert_eq!(listed(&dialog, cx), every_object(&h, cx));
    }
    assert_eq!(dialog.read_with(cx, |d, _| d.target_count()), 9);

    // Loaded again, each list is replaced by its first page: the objects are listed as they
    // are now loaded, not as they were, while the next pages load again.
    let before = dialog.read_with(cx, |d, _| d.targets().clone());
    h.model.update(cx, |model, cx| model.refresh_all(cx));
    h.render(cx);
    for _ in 0..20 {
        if h.fake.pending().is_empty() {
            break;
        }
        h.release(cx);
        assert_eq!(listed(&dialog, cx), every_object(&h, cx));
    }
    assert!(h.fake.pending().is_empty());
    let after = dialog.read_with(cx, |d, _| d.targets().clone());
    assert_eq!(after.len(), before.len());
    assert!(
        after
            .iter()
            .all(|target| before.iter().all(|old| !Arc::ptr_eq(target, old))),
        "every list loaded again is read again"
    );
}

/// Releases held loads until none is left, drawing a frame after each round.
fn release_all(h: &Harness, cx: &mut TestAppContext) {
    for _ in 0..30 {
        if h.fake.pending().is_empty() {
            return;
        }
        h.release(cx);
    }
    panic!("loads keep coming: {:?}", h.fake.pending());
}

/// Whether every page of every user schema's folders and of the schemas is loaded.
fn everything_loaded(h: &Harness, cx: &mut TestAppContext) -> bool {
    h.model.read_with(cx, |model, _| {
        let catalog = model.catalog();
        catalog.is_complete(Container::Root)
            && [PUBLIC, SHOP].into_iter().all(|schema| {
                crate::schema_model::KINDS
                    .into_iter()
                    .all(|kind| catalog.is_complete(Container::Folder(schema, kind)))
            })
    })
}

#[gpui_kit::test]
async fn a_refresh_while_go_to_is_open_loads_every_page_again(cx: &mut TestAppContext) {
    // Pages of 2: the schemas and the tables of shop take several pages.
    let h = Harness::open(cx, 2, false).await;
    h.fake.hold(true);
    let (dialog, _) = h.open_go_to(cx);
    release_all(&h, cx);
    assert!(everything_loaded(&h, cx));
    assert_eq!(dialog.read_with(cx, |d, _| d.target_count()), 9);
    let calls = h.fake.calls().len();

    // The whole schema loads again, as the refresh command or the connection opening again
    // does: each list starts again from its first page, and the next pages load again too.
    h.model.update(cx, |model, cx| model.refresh_all(cx));
    h.render(cx);
    release_all(&h, cx);
    let again = &h.fake.calls()[calls..];
    assert!(
        again.iter().any(|call| matches!(
            call,
            Call::Objects(SHOP, SchemaObjectKind::Table, page) if page.after.is_some()
        )),
        "the next pages of shop's tables load again: {again:?}"
    );
    assert!(everything_loaded(&h, cx));
    assert_eq!(dialog.read_with(cx, |d, _| d.target_count()), 9);
    assert_eq!(listed(&dialog, cx), every_object(&h, cx));
    assert!(h.has_label(cx, "9 objects"));

    // So does one folder the browser loads again.
    let tables = Container::Folder(SHOP, SchemaObjectKind::Table);
    h.model.update(cx, |model, cx| model.refresh(&[tables], cx));
    h.render(cx);
    release_all(&h, cx);
    assert!(everything_loaded(&h, cx));
    assert_eq!(dialog.read_with(cx, |d, _| d.target_count()), 9);
}

#[gpui_kit::test]
async fn closing_go_to_leaves_a_refresh_that_replaced_its_load_running(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    h.fake.hold(true);
    let (dialog, _) = h.open_go_to(cx);
    drop(dialog);
    let searching = h.fake.pending();
    let tables = Container::Folder(SHOP, SchemaObjectKind::Table);
    assert!(
        searching
            .iter()
            .any(Call::folder(SHOP, SchemaObjectKind::Table))
    );

    // The browser loads shop's tables again, in place of the search's load.
    h.model.update(cx, |model, cx| model.refresh(&[tables], cx));
    h.render(cx);
    let refresh = h
        .fake
        .pending()
        .into_iter()
        .filter(Call::folder(SHOP, SchemaObjectKind::Table))
        .collect::<Vec<_>>();
    assert_eq!(refresh.len(), 1);

    // Closing the dialog cancels what the search started, and only that: the refresh goes on.
    h.press(cx, "escape");
    let mut cancelled = h.fake.cancelled();
    let mut searching = searching;
    cancelled.sort_by_key(|c| format!("{c:?}"));
    searching.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(cancelled, searching);
    assert_eq!(h.fake.pending(), refresh);
    assert_eq!(h.browser.read_with(cx, |b, cx| b.loading(cx)), [tables]);

    h.release(cx);
    assert!(h.browser.read_with(cx, |b, cx| b.loading(cx).is_empty()));
    assert!(
        h.model
            .read_with(cx, |model, _| model.catalog().is_complete(tables))
    );
}

#[gpui_kit::test]
async fn a_browser_change_that_changes_no_object_keeps_the_list(cx: &mut TestAppContext) {
    let h = Harness::open(cx, 100, false).await;
    let (dialog, _) = h.open_go_to(cx);
    let list = dialog.read_with(cx, |d, _| d.targets().clone());
    assert_eq!(list.len(), 9);
    let notified: Arc<Mutex<usize>> = Arc::default();
    let count = notified.clone();
    cx.update(|cx| {
        cx.observe(&h.browser, move |_, _| *count.lock().unwrap() += 1)
            .detach();
    });

    // The selection moves: the browser changes, but no object does. The list isn't built
    // again, and nothing is ranked again.
    let selected = h.selected(cx);
    h.browser.update(cx, |b, cx| b.select_row(1, cx));
    assert!(!dialog.read_with(cx, |d, _| d.is_ranking()));
    h.rest(cx);
    assert_ne!(h.selected(cx), selected);
    assert!(*notified.lock().unwrap() > 0);
    assert!(Arc::ptr_eq(
        &list,
        &dialog.read_with(cx, |d, _| d.targets().clone())
    ));
}

#[gpui_kit::test]
async fn every_browser_command_has_a_default_shortcut(cx: &mut TestAppContext) {
    cx.update(crate::init);
    cx.update(|cx| {
        for action in [
            "schema_browser::SelectNext",
            "schema_browser::Expand",
            "schema_browser::OpenData",
            "schema_browser::CopyQualifiedName",
            "schema_browser::Refresh",
            "schema_browser::GoToObject",
        ] {
            let spec = crate::commands::find(cx, action)
                .unwrap_or_else(|| panic!("{action} is registered"));
            assert!(!spec.defaults().is_empty(), "{action} has a shortcut");
        }
    });
}

#[gpui_kit::test]
async fn go_to_keeps_each_objects_kind_clear_of_the_scrollbar(cx: &mut TestAppContext) {
    let mut catalog = served();
    let tables: Vec<SchemaObject> = (0..40u32)
        .map(|i| table(PUBLIC, Oid(100_000 + i), &format!("table_{i:02}")))
        .collect();
    catalog
        .objects
        .insert((PUBLIC, SchemaObjectKind::Table), tables);
    let h = Harness::open_with(cx, Fake::new(catalog), 100, false).await;
    let (dialog, _) = h.open_go_to(cx);
    let count = dialog.read_with(cx, |d, _| d.target_count());
    assert!(count >= 40, "{count} objects");

    let checked = cx
        .update_window(h.window, |_, window, _| {
            crate::list_gutter::assert_rows_clear_the_scrollbar(window, "go-to-object", "command")
        })
        .unwrap();
    assert!(checked > 5, "{checked} rows checked");
}
