use super::*;
use sextant_core::schema::{ObjectId, Persistence, Table, TableKind};

const PUBLIC: Oid = Oid(2200);

fn schema(oid: Oid, name: &str) -> Schema {
    Schema {
        id: ObjectId::new(oid.0, name),
        owner: "app".into(),
        is_system: false,
        comment: None,
    }
}

fn table(oid: u32, name: &str) -> SchemaObject {
    SchemaObject::Table(Table {
        id: ObjectId::new(oid, name),
        schema: PUBLIC,
        kind: TableKind::Ordinary,
        persistence: Persistence::Permanent,
        is_partition: false,
        estimated_rows: None,
        owner: "app".into(),
        comment: None,
    })
}

const TABLES: Container = Container::Folder(PUBLIC, SchemaObjectKind::Table);

#[test]
fn a_list_is_complete_once_its_last_page_loaded() {
    let mut catalog = Catalog::default();
    assert!(!catalog.is_complete(Container::Root));
    assert_eq!(catalog.folders().count(), 0);
    catalog.start_first(Container::Root, 10);
    assert!(catalog.finish(
        Container::Root,
        Ok(Loaded::Schemas(Page {
            items: vec![schema(PUBLIC, "public")],
            next: None,
        })),
    ));
    assert!(catalog.is_complete(Container::Root));
    assert_eq!(
        catalog.schema_named("public").map(|s| s.id.oid),
        Some(PUBLIC)
    );
    assert!(catalog.schema_named("Public").is_none(), "names are exact");

    let first = catalog.start_first(TABLES, 1);
    assert_eq!(first.page, PageRequest::first(1));
    assert_eq!(catalog.folders().collect::<Vec<_>>(), [TABLES]);
    let orders = table(1, "orders");
    catalog.finish(
        TABLES,
        Ok(Loaded::Objects(Page {
            next: Some(PageCursor::after(orders.id())),
            items: vec![orders],
        })),
    );
    assert!(!catalog.is_complete(TABLES), "a page is left");
    let next = catalog.start_next(TABLES, 1).unwrap();
    assert!(next.page.after.is_some());
    catalog.finish(
        TABLES,
        Ok(Loaded::Objects(Page {
            items: vec![table(2, "refunds")],
            next: None,
        })),
    );
    assert!(catalog.is_complete(TABLES));
    assert_eq!(catalog.objects(PUBLIC, SchemaObjectKind::Table).len(), 2);
    assert_eq!(catalog.start_next(TABLES, 1), None, "no next page");

    // A failure leaves what was loaded, and the list isn't complete any more.
    catalog.start_first(TABLES, 1);
    catalog.finish(TABLES, Err("gone".into()));
    assert!(!catalog.is_complete(TABLES));
    assert_eq!(catalog.objects(PUBLIC, SchemaObjectKind::Table).len(), 2);
}

#[test]
fn results_for_lists_not_loading_or_of_the_wrong_kind_are_dropped() {
    let mut catalog = Catalog::default();
    let page = || Page {
        items: vec![table(1, "orders")],
        next: None,
    };
    assert!(
        !catalog.finish(TABLES, Ok(Loaded::Objects(page()))),
        "never asked for"
    );
    assert!(!catalog.finish(Container::Root, Ok(Loaded::Objects(page()))));
    catalog.start_first(Container::Root, 10);
    assert!(!catalog.finish(Container::Root, Ok(Loaded::Objects(page()))));
    catalog.start_first(TABLES, 10);
    assert!(!catalog.finish(
        TABLES,
        Ok(Loaded::Schemas(Page {
            items: vec![],
            next: None
        }))
    ));
    assert!(catalog.cancel(TABLES));
    assert!(!catalog.cancel(TABLES), "nothing loading");
    assert!(!catalog.finish(TABLES, Ok(Loaded::Objects(page()))));
    assert_eq!(catalog.state(TABLES), &LoadState::NotLoaded);
    assert!(!catalog.cancel(Container::Folder(Oid(1), SchemaObjectKind::View)));
}

#[test]
fn the_revision_changes_only_with_the_schemas_and_objects() {
    let mut catalog = Catalog::default();
    let objects = |items: Vec<SchemaObject>, next: bool| {
        let next = next.then(|| PageCursor::after(items[items.len() - 1].id()));
        Ok(Loaded::Objects(Page { items, next }))
    };
    let mut revision = catalog.revision();
    let mut changed = |catalog: &Catalog| {
        let now = catalog.revision();
        std::mem::replace(&mut revision, now) != now
    };

    // Starting, failing and cancelling loads, and loading the databases, change no object.
    catalog.start_first(Container::Root, 10);
    catalog.start_first(TABLES, 1);
    catalog.cancel(TABLES);
    catalog.start_first(Container::Databases, 10);
    catalog.finish(Container::Databases, Ok(Loaded::Databases(vec![])));
    catalog.finish(Container::Root, Err("gone".into()));
    assert!(catalog.load_everything(10).is_empty());
    assert!(!changed(&catalog));
    assert_eq!(catalog.generation(TABLES), 0, "never loaded");

    catalog.start_first(Container::Root, 10);
    catalog.finish(
        Container::Root,
        Ok(Loaded::Schemas(Page {
            items: vec![schema(PUBLIC, "public")],
            next: None,
        })),
    );
    assert!(changed(&catalog));

    // The first page replaces the folder's items; the next one adds to them.
    catalog.start_first(TABLES, 1);
    catalog.finish(TABLES, objects(vec![table(1, "orders")], true));
    assert!(changed(&catalog));
    let first = catalog.generation(TABLES);
    assert_ne!(first, 0);
    catalog.start_next(TABLES, 1);
    catalog.finish(TABLES, objects(vec![table(2, "refunds")], false));
    assert!(changed(&catalog));
    assert_eq!(catalog.generation(TABLES), first, "a page was only added");

    // A dropped result changes nothing.
    assert!(!catalog.finish(TABLES, objects(vec![table(3, "late")], false)));
    catalog.start_first(TABLES, 1);
    catalog.finish(TABLES, Err("gone".into()));
    assert!(!changed(&catalog));
    assert_eq!(catalog.generation(TABLES), first);

    // Loading the folder again replaces its items, even with the same objects.
    catalog.start_first(TABLES, 1);
    catalog.finish(TABLES, objects(vec![table(1, "orders")], false));
    assert!(changed(&catalog));
    assert_ne!(catalog.generation(TABLES), first);

    // A copy changes on its own, never to a number the original had.
    let mut copy = catalog.clone();
    copy.start_first(TABLES, 1);
    copy.finish(TABLES, objects(vec![table(4, "copied")], false));
    catalog.start_first(TABLES, 1);
    catalog.finish(TABLES, objects(vec![table(5, "kept")], false));
    assert_ne!(copy.revision(), catalog.revision());
    assert_ne!(copy.generation(TABLES), catalog.generation(TABLES));
    assert_ne!(catalog.generation(Container::Root), 0);
    assert_eq!(
        catalog.generation(Container::Folder(PUBLIC, SchemaObjectKind::View)),
        0
    );
}
