//! The schema model, loading from a stand-in source that counts what is asked of it: the
//! browser's lists and completion's index come from one catalog, loaded once.

use std::collections::HashMap;

use gpui_kit::{Entity, TestAppContext};
use sextant_core::schema::{
    Column, Function, FunctionKind, ObjectId, PageRequest, Persistence, Schema, Table, TableKind,
    Volatility,
};
use sextant_pg::complete::{self, SchemaIndex};
use sextant_pg::sql::changes::schema_change;

use super::fake::{Call, Fake, Served};
use super::*;

const CATALOG: Oid = Oid(11);
const PUBLIC: Oid = Oid(2200);
const SHOP: Oid = Oid(16_400);
const ORDERS: Oid = Oid(16_500);
const INVOICES: Oid = Oid(16_600);

fn schema(oid: Oid, name: &str) -> Schema {
    Schema {
        id: ObjectId::new(oid.0, name),
        owner: "app".into(),
        is_system: name.starts_with("pg_"),
        comment: None,
    }
}

fn table(schema: Oid, oid: u32, name: &str) -> SchemaObject {
    SchemaObject::Table(Table {
        id: ObjectId::new(oid, name),
        schema,
        kind: TableKind::Ordinary,
        persistence: Persistence::Permanent,
        is_partition: false,
        estimated_rows: None,
        owner: "app".into(),
        comment: None,
    })
}

fn column(position: i16, name: &str) -> Column {
    Column {
        position,
        name: name.into(),
        data_type: "integer".into(),
        type_oid: Oid(23),
        nullable: true,
        default: None,
        identity: None,
        generated: None,
        collation: None,
        comment: None,
    }
}

/// `public.orders` (with columns), `shop.invoices`, and `pg_catalog.count()`, with `public`
/// on the search path.
fn served() -> Served {
    let mut objects = HashMap::new();
    objects.insert(
        (PUBLIC, SchemaObjectKind::Table),
        vec![table(PUBLIC, ORDERS.0, "orders")],
    );
    objects.insert(
        (SHOP, SchemaObjectKind::Table),
        vec![table(SHOP, INVOICES.0, "invoices")],
    );
    objects.insert(
        (CATALOG, SchemaObjectKind::Function),
        vec![SchemaObject::Function(Function {
            id: ObjectId::new(2147, "count"),
            schema: CATALOG,
            kind: FunctionKind::Aggregate,
            arguments: "\"any\"".into(),
            result: Some("bigint".into()),
            language: "internal".into(),
            volatility: Volatility::Immutable,
            security_definer: false,
            owner: "postgres".into(),
            comment: None,
        })],
    );
    let mut columns = HashMap::new();
    columns.insert(ORDERS, vec![column(1, "id"), column(2, "total")]);
    Served {
        search_path: vec!["public".into()],
        schemas: vec![
            schema(CATALOG, "pg_catalog"),
            schema(PUBLIC, "public"),
            schema(SHOP, "shop"),
        ],
        objects,
        columns,
        ..Served::default()
    }
}

fn open(cx: &mut TestAppContext, fake: &Fake, page_size: u32) -> Entity<SchemaModel> {
    cx.update(crate::init);
    let source = Rc::new(fake.clone());
    cx.new(|_| SchemaModel::with_source(ProfileId::new("local"), source, page_size))
}

fn update<R>(
    cx: &mut TestAppContext,
    model: &Entity<SchemaModel>,
    f: impl FnOnce(&mut SchemaModel, &mut Context<SchemaModel>) -> R,
) -> R {
    let result = model.update(cx, f);
    cx.run_until_parked();
    result
}

/// How many times each load was asked for.
fn counts(fake: &Fake) -> HashMap<Call, usize> {
    let mut counts = HashMap::new();
    for call in fake.calls() {
        *counts.entry(call).or_default() += 1;
    }
    counts
}

/// The names completion suggests for `sql`, with the cursor at its end.
fn suggest(model: &Entity<SchemaModel>, cx: &mut TestAppContext, sql: &str) -> Vec<String> {
    let index = model.read_with(cx, |model, _| model.index());
    complete::complete(&index, sql, sql.len(), 50)
        .map(|found| found.suggestions.into_iter().map(|s| s.label).collect())
        .unwrap_or_default()
}

fn tables(schema: Oid) -> Container {
    Container::Folder(schema, SchemaObjectKind::Table)
}

#[gpui_kit::test]
async fn the_browser_and_completion_load_the_catalog_once(cx: &mut TestAppContext) {
    let fake = Fake::new(served());
    let model = open(cx, &fake, 100);

    // The browser opens and loads the schemas, then completion starts on the connection.
    update(cx, &model, |model, cx| model.load(Container::Root, cx));
    update(cx, &model, |model, cx| model.enable_completion(cx));
    // The browser expands the folders completion loaded, and completion asks for what the
    // browser loaded.
    update(cx, &model, |model, cx| {
        model.load(tables(PUBLIC), cx);
        model.load(Container::Folder(PUBLIC, SchemaObjectKind::View), cx);
    });
    update(cx, &model, |model, cx| {
        model.load(tables(SHOP), cx);
    });
    let waited = update(cx, &model, |model, cx| {
        model.request(&[SHOP], &[ORDERS], cx)
    });
    assert!(waited.is_some(), "shop's other lists and the columns load");
    update(cx, &model, |model, cx| {
        model.request(&[SHOP], &[ORDERS], cx)
    });

    let counts = counts(&fake);
    assert!(
        counts.values().all(|&count| count == 1),
        "each part loaded once: {counts:?}"
    );
    assert_eq!(
        counts.get(&Call::Schemas(PageRequest::first(100))),
        Some(&1)
    );
    assert_eq!(counts.get(&Call::SearchPath), Some(&1));
    assert_eq!(counts.get(&Call::Columns(ORDERS)), Some(&1));
    // pg_catalog and public are searched; shop was asked for: four lists each.
    let lists = counts
        .keys()
        .filter(|call| matches!(call, Call::Objects(..)))
        .count();
    assert_eq!(lists, 3 * COMPLETION_KINDS.len());

    // Both see the same objects.
    assert_eq!(
        suggest(&model, cx, "SELECT * FROM inv"),
        Vec::<String>::new()
    );
    assert_eq!(suggest(&model, cx, "SELECT * FROM shop.inv"), ["invoices"]);
    assert_eq!(
        suggest(&model, cx, "SELECT * FROM orders o WHERE o.to"),
        ["total"]
    );
    model.read_with(cx, |model, _| {
        assert_eq!(
            model.catalog().objects(SHOP, SchemaObjectKind::Table).len(),
            1
        );
        assert!(!model.is_loading());
        assert!(model.completes());
    });
}

#[gpui_kit::test]
async fn the_browser_loads_a_page_at_a_time_and_completion_loads_the_rest(cx: &mut TestAppContext) {
    let mut served = served();
    served.objects.insert(
        (PUBLIC, SchemaObjectKind::Table),
        (0..5)
            .map(|i| table(PUBLIC, 20_000 + i, &format!("t{i}")))
            .collect(),
    );
    let fake = Fake::new(served);
    let model = open(cx, &fake, 2);
    update(cx, &model, |model, cx| {
        model.load(Container::Root, cx);
        model.load(tables(PUBLIC), cx);
    });
    model.read_with(cx, |model, _| {
        let catalog = model.catalog();
        assert_eq!(catalog.schemas().len(), 2, "a page of two");
        assert!(catalog.has_more(Container::Root));
        assert_eq!(catalog.objects(PUBLIC, SchemaObjectKind::Table).len(), 2);
        assert_eq!(model.index().schema_count(), 0, "completion isn't on");
    });

    update(cx, &model, |model, cx| model.enable_completion(cx));
    model.read_with(cx, |model, _| {
        let catalog = model.catalog();
        assert!(catalog.is_complete(Container::Root));
        assert!(catalog.is_complete(tables(PUBLIC)));
        assert_eq!(catalog.objects(PUBLIC, SchemaObjectKind::Table).len(), 5);
        assert_eq!(model.index().schema_count(), 3);
    });
    assert!(
        fake.calls().iter().any(|call| matches!(
            call,
            Call::Objects(PUBLIC, SchemaObjectKind::Table, page)
                if page.after.is_some() && page.limit == MAX_PAGE_SIZE
        )),
        "the rest loads in pages as large as allowed"
    );
    assert_eq!(
        suggest(&model, cx, "SELECT * FROM t4")
            .first()
            .map(String::as_str),
        Some("t4")
    );
}

#[gpui_kit::test]
async fn a_refresh_in_the_browser_reaches_completion_and_the_reverse(cx: &mut TestAppContext) {
    let fake = Fake::new(served());
    let model = open(cx, &fake, 100);
    update(cx, &model, |model, cx| model.enable_completion(cx));
    update(cx, &model, |model, cx| model.request(&[], &[ORDERS], cx));
    assert_eq!(
        suggest(&model, cx, "SELECT * FROM ref"),
        Vec::<String>::new()
    );

    // Another session adds a table and a column; the browser refreshes public's tables.
    {
        let mut shared = fake.lock();
        shared
            .catalog
            .objects
            .get_mut(&(PUBLIC, SchemaObjectKind::Table))
            .unwrap()
            .push(table(PUBLIC, 16_700, "refunds"));
        shared
            .catalog
            .columns
            .get_mut(&ORDERS)
            .unwrap()
            .push(column(3, "refunded"));
    }
    update(cx, &model, |model, cx| model.refresh(&[tables(PUBLIC)], cx));
    assert_eq!(suggest(&model, cx, "SELECT * FROM ref"), ["refunds"]);
    assert_eq!(
        suggest(&model, cx, "SELECT * FROM orders o WHERE o.refu"),
        ["refunded"],
        "the loaded columns of the folder's relations load again"
    );

    // Completion's refresh changes what the browser shows.
    fake.lock()
        .catalog
        .objects
        .get_mut(&(SHOP, SchemaObjectKind::Table))
        .unwrap()
        .push(table(SHOP, 16_800, "credit_notes"));
    update(cx, &model, |model, cx| model.load(tables(SHOP), cx));
    assert_eq!(
        model.read_with(cx, |m, _| m
            .catalog()
            .objects(SHOP, SchemaObjectKind::Table)
            .len()),
        2
    );
    fake.lock()
        .catalog
        .objects
        .get_mut(&(SHOP, SchemaObjectKind::Table))
        .unwrap()
        .clear();
    update(cx, &model, |model, cx| model.refresh_all(cx));
    assert!(model.read_with(cx, |m, _| {
        m.catalog()
            .objects(SHOP, SchemaObjectKind::Table)
            .is_empty()
    }));
}

#[gpui_kit::test]
async fn ddl_loads_what_it_touched(cx: &mut TestAppContext) {
    let fake = Fake::new(served());
    let model = open(cx, &fake, 100);
    update(cx, &model, |model, cx| model.enable_completion(cx));
    update(cx, &model, |model, cx| {
        model.load(Container::Folder(SHOP, SchemaObjectKind::Sequence), cx);
        model.request(&[], &[ORDERS], cx)
    });
    let before = counts(&fake);
    let change = |sql: &str| schema_change(sql).unwrap();

    // A new table on the search path: public's tables and sequences load again; the
    // sequences of shop, which aren't searched, don't.
    fake.lock()
        .catalog
        .objects
        .get_mut(&(PUBLIC, SchemaObjectKind::Table))
        .unwrap()
        .push(table(PUBLIC, 16_900, "shipments"));
    update(cx, &model, |model, cx| {
        model.schema_changed(vec![change("CREATE TABLE shipments (id int)")], cx);
    });
    assert_eq!(suggest(&model, cx, "SELECT * FROM ship"), ["shipments"]);
    let after = counts(&fake);
    let more = |call: Call| {
        after.get(&call).copied().unwrap_or(0) - before.get(&call).copied().unwrap_or(0)
    };
    assert_eq!(
        more(Call::Objects(
            PUBLIC,
            SchemaObjectKind::Table,
            PageRequest::first(MAX_PAGE_SIZE)
        )),
        1
    );
    assert_eq!(
        more(Call::Objects(
            SHOP,
            SchemaObjectKind::Sequence,
            PageRequest::first(100)
        )),
        0
    );
    assert_eq!(more(Call::Schemas(PageRequest::first(MAX_PAGE_SIZE))), 0);
    assert_eq!(more(Call::Columns(ORDERS)), 0, "orders wasn't named");

    // Altering a table loads its columns again.
    fake.lock()
        .catalog
        .columns
        .get_mut(&ORDERS)
        .unwrap()
        .push(column(3, "shipped_at"));
    update(cx, &model, |model, cx| {
        model.schema_changed(
            vec![change("ALTER TABLE public.orders ADD shipped_at date")],
            cx,
        );
    });
    assert_eq!(
        suggest(&model, cx, "SELECT * FROM orders o WHERE o.ship"),
        ["shipped_at"]
    );

    // A sequence in shop: shop's loaded sequences load again.
    let calls = fake.calls().len();
    update(cx, &model, |model, cx| {
        model.schema_changed(vec![change("CREATE SEQUENCE shop.s")], cx);
    });
    assert_eq!(
        fake.calls()[calls..],
        [Call::Objects(
            SHOP,
            SchemaObjectKind::Sequence,
            PageRequest::first(100)
        )]
    );

    // A new schema loads the list of schemas, and so does a name in a schema not known yet.
    for sql in ["CREATE SCHEMA billing", "CREATE TABLE billing.t (a int)"] {
        let calls = fake.calls().len();
        update(cx, &model, |model, cx| {
            model.schema_changed(vec![change(sql)], cx)
        });
        assert_eq!(
            fake.calls()[calls..],
            [Call::Schemas(PageRequest::first(MAX_PAGE_SIZE))]
        );
    }

    // Anything else loads everything again.
    let calls = fake.calls().len();
    update(cx, &model, |model, cx| {
        model.schema_changed(vec![change("CREATE EXTENSION hstore")], cx);
    });
    let reloaded = &fake.calls()[calls..];
    assert!(reloaded.contains(&Call::SearchPath));
    assert!(reloaded.contains(&Call::Columns(ORDERS)));
    assert!(reloaded.contains(&Call::Objects(
        SHOP,
        SchemaObjectKind::Sequence,
        PageRequest::first(100)
    )));
    assert!(!model.read_with(cx, |m, _| m.has_pending_changes()));

    // A kind named without a name: every loaded list of that kind.
    let calls = fake.calls().len();
    update(cx, &model, |model, cx| {
        model.schema_changed(
            vec![SchemaChange::Objects {
                kinds: vec![SchemaObjectKind::Sequence],
                names: vec![],
                columns: false,
            }],
            cx,
        );
    });
    assert_eq!(
        fake.calls()[calls..],
        [Call::Objects(
            SHOP,
            SchemaObjectKind::Sequence,
            PageRequest::first(100)
        )]
    );
}

#[gpui_kit::test]
async fn completion_waits_for_what_it_asked_for(cx: &mut TestAppContext) {
    let fake = Fake::new(served());
    let model = open(cx, &fake, 100);
    fake.hold(true);
    let mut waiting = update(cx, &model, |model, cx| model.request(&[], &[], cx)).unwrap();
    assert!(waiting.try_recv().unwrap().is_none(), "the base is loading");
    assert!(fake.pending().contains(&Call::SearchPath));
    fake.release();
    cx.run_until_parked();
    // The schemas arrived, and the searched schemas' lists started.
    assert!(model.read_with(cx, |m, _| m.is_loading()));
    fake.release();
    cx.run_until_parked();
    assert!(waiting.try_recv().unwrap().is_some());

    let mut shop = update(cx, &model, |model, cx| {
        model.request(&[SHOP], &[INVOICES], cx)
    })
    .unwrap();
    assert!(model.read_with(cx, |m, _| m.loading().contains(&tables(SHOP))));
    // The browser can't cancel what completion waits for.
    assert!(!update(cx, &model, |model, cx| model.cancel(tables(SHOP), cx)));
    update(cx, &model, |model, cx| model.cancel_browsing(cx));
    assert!(fake.cancelled().is_empty());
    fake.release();
    cx.run_until_parked();
    assert!(shop.try_recv().unwrap().is_some());
    assert_eq!(suggest(&model, cx, "SELECT * FROM shop.inv"), ["invoices"]);
    assert!(
        update(cx, &model, |model, cx| model.request(
            &[SHOP],
            &[INVOICES],
            cx
        ))
        .is_none()
    );
}

#[gpui_kit::test]
async fn the_browser_cancels_what_only_it_wants(cx: &mut TestAppContext) {
    let fake = Fake::new(served());
    let model = open(cx, &fake, 100);
    fake.hold(true);
    update(cx, &model, |model, cx| {
        model.load(Container::Root, cx);
        model.load(tables(SHOP), cx);
        model.load(Container::Folder(SHOP, SchemaObjectKind::Type), cx);
    });
    assert!(update(cx, &model, |model, cx| model.cancel(tables(SHOP), cx)));
    assert_eq!(
        model.read_with(cx, |m, _| m.catalog().state(tables(SHOP)).clone()),
        LoadState::NotLoaded
    );
    update(cx, &model, |model, cx| model.cancel_browsing(cx));
    assert_eq!(fake.cancelled().len(), 3);
    assert!(!model.read_with(cx, |m, _| m.is_loading()));
    // A late result of a cancelled load is dropped, and the list loads again on request.
    fake.hold(false);
    update(cx, &model, |model, cx| model.load(tables(SHOP), cx));
    assert_eq!(
        model.read_with(cx, |m, _| m
            .catalog()
            .objects(SHOP, SchemaObjectKind::Table)
            .len()),
        1
    );
    // A list loaded asks for no load; a next page there isn't, neither.
    let calls = fake.calls().len();
    update(cx, &model, |model, cx| {
        model.load(tables(SHOP), cx);
        model.load_more(tables(SHOP), cx);
    });
    assert_eq!(fake.calls().len(), calls);
}

#[gpui_kit::test]
async fn failures_wait_for_a_refresh(cx: &mut TestAppContext) {
    let fake = Fake::new(served());
    fake.fail(|call| matches!(call, Call::Objects(SHOP, ..) | Call::Columns(_)));
    let model = open(cx, &fake, 100);
    update(cx, &model, |model, cx| model.enable_completion(cx));
    let waited = update(cx, &model, |model, cx| {
        model.request(&[SHOP], &[ORDERS], cx)
    });
    assert!(waited.is_some());
    let failed = fake.calls().len();
    // Nothing that failed loads again until a refresh.
    assert!(
        update(cx, &model, |model, cx| model.request(
            &[SHOP],
            &[ORDERS],
            cx
        ))
        .is_none()
    );
    assert_eq!(fake.calls().len(), failed);
    assert!(matches!(
        model.read_with(cx, |m, _| m.catalog().state(tables(SHOP)).clone()),
        LoadState::Failed(message) if message.contains("unavailable")
    ));

    fake.lock().failing = None;
    update(cx, &model, |model, cx| model.refresh_all(cx));
    // The refresh loaded shop again; the columns that failed load when asked for again.
    assert_eq!(suggest(&model, cx, "SELECT * FROM shop.inv"), ["invoices"]);
    let waited = update(cx, &model, |model, cx| {
        model.request(&[SHOP], &[ORDERS], cx)
    });
    assert!(waited.is_some(), "the columns load again");
    assert_eq!(suggest(&model, cx, "SELECT * FROM shop.inv"), ["invoices"]);
    assert_eq!(
        suggest(&model, cx, "SELECT * FROM orders o WHERE o.to"),
        ["total"]
    );
}

#[gpui_kit::test]
async fn go_to_loads_every_user_schema(cx: &mut TestAppContext) {
    let fake = Fake::new(served());
    let model = open(cx, &fake, 100);
    update(cx, &model, |model, cx| model.load(Container::Root, cx));
    let started = update(cx, &model, |model, cx| model.load_everything(cx));
    assert_eq!(
        started.len(),
        2 * KINDS.len(),
        "public and shop, not pg_catalog"
    );
    assert!(update(cx, &model, |model, cx| model.load_everything(cx)).is_empty());
    let names: Vec<String> = model.read_with(cx, |m, _| {
        m.catalog()
            .all_objects()
            .map(|o| o.id().name.clone())
            .collect()
    });
    assert_eq!(names, ["orders", "invoices"]);
}

#[gpui_kit::test]
async fn the_registry_keeps_one_model_per_connection(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let id = ProfileId::new("local");
    let first = cx.update(|cx| schema_model(&id, cx));
    let again = cx.update(|cx| schema_model(&id, cx));
    assert_eq!(first, again);
    assert!(
        cx.update(|cx| existing_schema_model(&ProfileId::new("other"), cx))
            .is_none()
    );
    // Without an open connection, nothing loads.
    first.update(cx, |model, cx| {
        model.enable_completion(cx);
        model.load(Container::Root, cx);
        model.refresh_all(cx);
        assert!(!model.is_loading());
        assert!(model.source(cx).is_none());
        assert_eq!(model.page_size(), DEFAULT_PAGE_SIZE);
        assert_eq!(model.profile(), &id);
        // Changes made while closed are dropped: opening loads everything again.
        model.schema_changed(vec![SchemaChange::Schemas], cx);
        assert!(!model.has_pending_changes());
    });
    let index = SchemaIndex::default();
    first.update(cx, |model, cx| model.set_index(index, cx));
}

fn database(oid: u32, name: &str, current: bool) -> sextant_core::schema::Database {
    sextant_core::schema::Database {
        id: ObjectId::new(oid, name),
        owner: "app".into(),
        encoding: "UTF8".into(),
        is_template: false,
        allows_connections: true,
        can_connect: true,
        is_current: current,
        comment: None,
    }
}

#[gpui_kit::test]
async fn the_databases_load_when_asked_and_again_with_everything(cx: &mut TestAppContext) {
    let mut served = served();
    served.databases = vec![database(16_384, "local", true)];
    let fake = Fake::new(served);
    let model = open(cx, &fake, 100);

    // Completion needs no other database: only the browser asks for them.
    update(cx, &model, |model, cx| model.enable_completion(cx));
    update(cx, &model, |model, cx| model.request(&[PUBLIC], &[], cx));
    assert!(!fake.calls().contains(&Call::Databases));
    update(cx, &model, |model, cx| model.refresh_all(cx));
    assert!(
        !fake.calls().contains(&Call::Databases),
        "a refresh loads only what was loaded before"
    );

    update(cx, &model, |model, cx| model.load(Container::Databases, cx));
    let names = |cx: &mut TestAppContext| {
        model.read_with(cx, |m, _| {
            m.catalog()
                .databases()
                .iter()
                .map(|d| d.id.name.clone())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(names(cx), ["local"]);
    assert!(model.read_with(cx, |m, _| m.catalog().is_complete(Container::Databases)));

    // A database created meanwhile shows after a refresh of everything.
    fake.lock()
        .catalog
        .databases
        .push(database(16_390, "reports", false));
    update(cx, &model, |model, cx| model.refresh_all(cx));
    assert_eq!(names(cx), ["local", "reports"]);
    assert_eq!(counts(&fake)[&Call::Databases], 2);
}
