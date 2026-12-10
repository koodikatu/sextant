use std::ops::{Deref, DerefMut};

use super::*;
use crate::schema_model::{LoadRequest, Loaded};
use proptest::prelude::*;
use sextant_core::schema::{
    ObjectId, Page, PageCursor, PageRequest, Persistence, Schema, Table, TableKind, View,
};

const PUBLIC: Oid = Oid(2200);
const SHOP: Oid = Oid(16_400);
const CATALOG: Oid = Oid(11);

fn schema(oid: Oid, name: &str) -> Schema {
    Schema {
        id: ObjectId::new(oid.0, name),
        owner: "app".into(),
        is_system: name == "pg_catalog",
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

fn view(schema: Oid, oid: u32, name: &str) -> SchemaObject {
    SchemaObject::View(View {
        id: ObjectId::new(oid, name),
        schema,
        owner: "app".into(),
        comment: None,
    })
}

/// A tree and the catalog it shows, driven the way the browser drives the tree and the
/// schema model: what the tree asks to load starts loading in the catalog at once.
struct Tree {
    tree: SchemaTree,
    catalog: Catalog,
    page_size: u32,
}

impl Deref for Tree {
    type Target = SchemaTree;

    fn deref(&self) -> &SchemaTree {
        &self.tree
    }
}

impl DerefMut for Tree {
    fn deref_mut(&mut self) -> &mut SchemaTree {
        &mut self.tree
    }
}

impl Tree {
    fn new(page_size: u32) -> Self {
        Self {
            tree: SchemaTree::new(),
            catalog: Catalog::default(),
            page_size,
        }
    }

    fn sync(&mut self) {
        self.tree.sync(&self.catalog);
    }

    fn load(&mut self, container: Option<Container>) -> Option<LoadRequest> {
        let request = self.catalog.start_first(container?, self.page_size);
        self.sync();
        Some(request)
    }

    fn start(&mut self) -> LoadRequest {
        self.reload(Container::Root)
    }

    fn finish(&mut self, container: Container, result: Result<Loaded, String>) {
        self.catalog.finish(container, result);
        self.sync();
    }

    fn expand(&mut self, node: NodeId) -> Option<LoadRequest> {
        let load = self.tree.expand(node, &self.catalog);
        self.load(load)
    }

    fn collapse(&mut self, node: NodeId) -> Option<Container> {
        let cancel = self.tree.collapse(node, &self.catalog);
        self.cancel(cancel?)
    }

    fn toggle(&mut self, node: NodeId) -> Toggled {
        let toggled = self.tree.toggle(node, &self.catalog);
        match toggled {
            Toggled::Expanded(load) => {
                self.load(load);
            }
            Toggled::Collapsed(Some(container)) => {
                self.cancel(container);
            }
            Toggled::Collapsed(None) => {}
        }
        toggled
    }

    fn move_right(&mut self) -> Option<LoadRequest> {
        let load = self.tree.move_right(&self.catalog);
        self.load(load)
    }

    fn move_left(&mut self) -> Option<Container> {
        let cancel = self.tree.move_left(&self.catalog);
        self.cancel(cancel?)
    }

    fn load_more(&mut self, container: Container) -> Option<LoadRequest> {
        let request = self.catalog.start_next(container, self.page_size);
        self.sync();
        request
    }

    fn reload(&mut self, container: Container) -> LoadRequest {
        let request = self.catalog.start_first(container, self.page_size);
        self.sync();
        request
    }

    fn cancel(&mut self, container: Container) -> Option<Container> {
        let cancelled = self.catalog.cancel(container);
        self.sync();
        cancelled.then_some(container)
    }

    fn load_everything(&mut self) -> Vec<LoadRequest> {
        let requests = self.catalog.load_everything(self.page_size);
        self.sync();
        requests
    }

    fn set_filter(&mut self, filter: &str) {
        self.tree.set_filter(filter, &self.catalog);
    }

    fn reveal(&mut self, kind: SchemaObjectKind, oid: Oid) -> bool {
        self.tree.reveal(kind, oid, &self.catalog)
    }

    fn refresh_targets(&self, node: NodeId) -> Vec<Container> {
        self.tree.refresh_targets(node, &self.catalog)
    }

    fn selected_object(&self) -> Option<&SchemaObject> {
        self.tree.selected_object(&self.catalog)
    }

    fn selected_database(&self) -> Option<&Database> {
        self.tree.selected_database(&self.catalog)
    }

    fn databases(&self) -> &[Database] {
        self.catalog.databases()
    }

    fn state(&self, container: Container) -> &LoadState {
        self.catalog.state(container)
    }

    fn has_more(&self, container: Container) -> bool {
        self.catalog.has_more(container)
    }

    fn schema(&self, oid: Oid) -> Option<&Schema> {
        self.catalog.schema(oid)
    }

    fn schemas(&self) -> &[Schema] {
        self.catalog.schemas()
    }

    fn objects(&self, schema: Oid, kind: SchemaObjectKind) -> &[SchemaObject] {
        self.catalog.objects(schema, kind)
    }

    fn all_objects(&self) -> impl Iterator<Item = &SchemaObject> {
        self.catalog.all_objects()
    }
}

fn last_page<T>(items: Vec<T>) -> Page<T> {
    Page { items, next: None }
}

fn tables_folder(schema: Oid) -> Container {
    Container::Folder(schema, SchemaObjectKind::Table)
}

fn node(key: NodeId) -> RowKey {
    RowKey::Node(key)
}

fn table_node(oid: u32) -> RowKey {
    node(NodeId::Object(SchemaObjectKind::Table, Oid(oid)))
}

/// A tree with `public`, `shop` and `pg_catalog` loaded, nothing expanded.
fn loaded() -> Tree {
    let mut tree = Tree::new(2);
    let request = tree.start();
    assert_eq!(request.container, Container::Root);
    assert_eq!(request.page, PageRequest::first(2));
    tree.finish(
        Container::Root,
        Ok(Loaded::Schemas(last_page(vec![
            schema(CATALOG, "pg_catalog"),
            schema(PUBLIC, "public"),
            schema(SHOP, "shop"),
        ]))),
    );
    tree
}

/// [`loaded`], with the tables of `shop` loaded and shown: `customers`, `orders`, and a next
/// page.
fn with_shop_tables() -> Tree {
    let mut tree = loaded();
    assert_eq!(tree.expand(NodeId::Schema(SHOP)), None);
    let request = tree.expand(NodeId::Folder(SHOP, SchemaObjectKind::Table));
    assert_eq!(
        request,
        Some(LoadRequest {
            container: tables_folder(SHOP),
            page: PageRequest::first(2)
        })
    );
    let tables = vec![table(SHOP, 1, "customers"), table(SHOP, 2, "orders")];
    let next = Some(PageCursor::after(tables[1].id()));
    tree.finish(
        tables_folder(SHOP),
        Ok(Loaded::Objects(Page {
            items: tables,
            next,
        })),
    );
    tree
}

fn keys(tree: &SchemaTree) -> Vec<RowKey> {
    tree.rows().iter().map(|row| row.key).collect()
}

#[test]
fn the_schemas_load_first_with_a_loading_row_until_they_arrive() {
    let mut tree = Tree::new(10);
    tree.start();
    let databases = node(NodeId::Databases);
    assert_eq!(keys(&tree), [databases, RowKey::Loading(Container::Root)]);
    assert_eq!(tree.state(Container::Root), &LoadState::Loading);
    assert_eq!(tree.state(Container::Databases), &LoadState::NotLoaded);
    tree.finish(Container::Root, Err("no route".into()));
    assert_eq!(keys(&tree), [databases, RowKey::Failed(Container::Root)]);
    assert_eq!(
        tree.state(Container::Root),
        &LoadState::Failed("no route".into())
    );
    let retry = tree.reload(Container::Root);
    assert_eq!(retry.page, PageRequest::first(10));
    tree.finish(
        Container::Root,
        Ok(Loaded::Schemas(last_page(vec![schema(PUBLIC, "public")]))),
    );
    assert_eq!(keys(&tree), [databases, node(NodeId::Schema(PUBLIC))]);
    assert_eq!(tree.schemas().len(), 1);
    assert_eq!(
        tree.schema(PUBLIC).map(|s| s.id.name.as_str()),
        Some("public")
    );
}

#[test]
fn a_schema_shows_a_folder_for_each_kind_and_a_folder_loads_on_expand() {
    let tree = with_shop_tables();
    let rows = tree.rows();
    let shop = rows
        .iter()
        .position(|row| row.key == node(NodeId::Schema(SHOP)))
        .unwrap();
    let folders: Vec<_> = rows[shop + 1..shop + 2]
        .iter()
        .map(|row| (row.key, row.depth))
        .collect();
    assert_eq!(
        folders,
        [(node(NodeId::Folder(SHOP, SchemaObjectKind::Table)), 1)]
    );
    assert_eq!(
        keys(&tree)[shop + 2..shop + 5],
        [
            table_node(1),
            table_node(2),
            RowKey::LoadMore(tables_folder(SHOP))
        ]
    );
    assert_eq!(tree.rows()[shop + 2].depth, 2);
    // The other five folders follow.
    let folder_count = keys(&tree)
        .iter()
        .filter(|key| matches!(key, RowKey::Node(NodeId::Folder(SHOP, _))))
        .count();
    assert_eq!(folder_count, KINDS.len());
    assert!(tree.has_more(tables_folder(SHOP)));
    assert_eq!(tree.objects(SHOP, SchemaObjectKind::Table).len(), 2);
}

#[test]
fn more_pages_load_on_request_and_add_to_the_folder() {
    let mut tree = with_shop_tables();
    let request = tree.load_more(tables_folder(SHOP)).unwrap();
    assert_eq!(
        request.page.after.as_ref().map(|c| c.name.as_str()),
        Some("orders")
    );
    assert!(keys(&tree).contains(&RowKey::Loading(tables_folder(SHOP))));
    assert_eq!(tree.load_more(tables_folder(SHOP)), None, "already loading");
    tree.finish(
        tables_folder(SHOP),
        Ok(Loaded::Objects(last_page(vec![table(SHOP, 3, "products")]))),
    );
    assert_eq!(tree.objects(SHOP, SchemaObjectKind::Table).len(), 3);
    assert!(!tree.has_more(tables_folder(SHOP)));
    assert!(!keys(&tree).contains(&RowKey::LoadMore(tables_folder(SHOP))));
    assert_eq!(tree.load_more(tables_folder(SHOP)), None, "no more pages");
}

#[test]
fn collapsing_a_loading_folder_cancels_its_load_and_drops_a_late_result() {
    let mut tree = loaded();
    tree.expand(NodeId::Schema(SHOP));
    let folder = NodeId::Folder(SHOP, SchemaObjectKind::View);
    assert!(tree.expand(folder).is_some());
    tree.select(Some(RowKey::Loading(Container::Folder(
        SHOP,
        SchemaObjectKind::View,
    ))));
    assert_eq!(
        tree.collapse(folder),
        Some(Container::Folder(SHOP, SchemaObjectKind::View))
    );
    assert_eq!(tree.selected(), Some(node(folder)), "selection moves up");
    assert_eq!(
        tree.state(Container::Folder(SHOP, SchemaObjectKind::View)),
        &LoadState::NotLoaded
    );
    // The canceled load's result arrives anyway: it is dropped.
    tree.finish(
        Container::Folder(SHOP, SchemaObjectKind::View),
        Ok(Loaded::Objects(last_page(vec![view(SHOP, 9, "late")]))),
    );
    assert!(tree.objects(SHOP, SchemaObjectKind::View).is_empty());
    // Expanding again loads again.
    assert!(tree.expand(folder).is_some());
    assert_eq!(tree.collapse(NodeId::Schema(PUBLIC)), None, "not expanded");
}

#[test]
fn the_arrows_walk_the_tree() {
    let mut tree = with_shop_tables();
    tree.select(Some(node(NodeId::Schema(SHOP))));
    // Right on an expanded node moves into it; on a collapsed one it expands it.
    assert_eq!(tree.move_right(), None);
    let views = NodeId::Folder(SHOP, SchemaObjectKind::Table);
    assert_eq!(tree.selected(), Some(node(views)));
    tree.move_right();
    assert_eq!(tree.selected(), Some(table_node(1)));
    assert_eq!(tree.move_right(), None, "objects have no children");
    tree.move_selection(1);
    assert_eq!(tree.selected(), Some(table_node(2)));
    // Left on an object moves to its folder, then collapses the folder.
    assert_eq!(tree.move_left(), None);
    assert_eq!(tree.selected(), Some(node(views)));
    tree.move_left();
    assert!(!tree.is_expanded(views));
    assert_eq!(tree.selected(), Some(node(views)));
    tree.move_left();
    assert_eq!(tree.selected(), Some(node(NodeId::Schema(SHOP))));
    tree.move_left();
    assert!(!tree.is_expanded(NodeId::Schema(SHOP)));
    tree.move_left();
    assert_eq!(
        tree.selected(),
        Some(node(NodeId::Schema(SHOP))),
        "top level"
    );
    // Right on a collapsed folder expands it without a load when it is loaded.
    tree.move_right();
    tree.move_selection(1);
    assert_eq!(tree.move_right(), None, "loaded already");
    assert!(tree.is_expanded(views));
}

#[test]
fn moving_the_selection_stays_within_the_rows() {
    let mut tree = loaded();
    assert_eq!(tree.selected(), None);
    tree.move_selection(1);
    assert_eq!(
        tree.selected_index(),
        Some(0),
        "the first row without a selection"
    );
    tree.move_selection(-5);
    assert_eq!(tree.selected_index(), Some(0));
    tree.move_selection(10);
    assert_eq!(tree.selected_index(), Some(3));
    tree.select_first();
    assert_eq!(tree.selected(), Some(node(NodeId::Databases)));
    tree.select_last();
    assert_eq!(tree.selected(), Some(node(NodeId::Schema(SHOP))));
    tree.select(Some(table_node(42)));
    assert_eq!(tree.selected(), None, "not shown");
}

#[test]
fn the_filter_shows_matching_loaded_objects_under_their_folders() {
    let mut tree = with_shop_tables();
    tree.expand(NodeId::Schema(PUBLIC));
    tree.expand(NodeId::Folder(PUBLIC, SchemaObjectKind::View));
    tree.finish(
        Container::Folder(PUBLIC, SchemaObjectKind::View),
        Ok(Loaded::Objects(last_page(vec![view(
            PUBLIC,
            7,
            "Order_Totals",
        )]))),
    );
    // Collapsed folders are searched too.
    tree.collapse(NodeId::Folder(PUBLIC, SchemaObjectKind::View));
    tree.set_filter("ORDER");
    assert_eq!(tree.filter(), "ORDER");
    let shown: Vec<(RowKey, usize)> = tree.rows().iter().map(|r| (r.key, r.depth)).collect();
    assert_eq!(
        shown,
        [
            (node(NodeId::Schema(PUBLIC)), 0),
            (node(NodeId::Folder(PUBLIC, SchemaObjectKind::View)), 1),
            (node(NodeId::Object(SchemaObjectKind::View, Oid(7))), 2),
            (node(NodeId::Schema(SHOP)), 0),
            (node(NodeId::Folder(SHOP, SchemaObjectKind::Table)), 1),
            (table_node(2), 2),
        ]
    );
    assert_eq!(
        tree.selected(),
        Some(node(NodeId::Object(SchemaObjectKind::View, Oid(7)))),
        "the first match is selected"
    );
    assert!(tree.is_expanded(NodeId::Folder(PUBLIC, SchemaObjectKind::View)));
    // A schema whose name matches shows on its own.
    tree.set_filter("sho");
    assert_eq!(keys(&tree), [node(NodeId::Schema(SHOP))]);
    tree.set_filter("nothing like it");
    assert!(tree.rows().is_empty());
    assert_eq!(tree.selected(), None);
}

#[test]
fn clearing_the_filter_reveals_the_selected_object() {
    let mut tree = with_shop_tables();
    tree.collapse(NodeId::Schema(SHOP));
    tree.set_filter("cust");
    assert_eq!(tree.selected(), Some(table_node(1)));
    // Left moves to the parent while filtering; nothing collapses.
    tree.move_left();
    assert_eq!(
        tree.selected(),
        Some(node(NodeId::Folder(SHOP, SchemaObjectKind::Table)))
    );
    tree.move_selection(1);
    tree.set_filter("");
    assert!(tree.is_expanded(NodeId::Schema(SHOP)));
    assert_eq!(tree.selected(), Some(table_node(1)));
    assert_eq!(
        tree.selected_object().map(|o| o.id().name.as_str()),
        Some("customers")
    );
}

#[test]
fn reveal_expands_the_way_to_an_object() {
    let mut tree = with_shop_tables();
    tree.collapse(NodeId::Schema(SHOP));
    tree.set_filter("zzz");
    assert!(tree.reveal(SchemaObjectKind::Table, Oid(2)));
    assert_eq!(tree.filter(), "");
    assert_eq!(tree.selected(), Some(table_node(2)));
    assert!(!tree.reveal(SchemaObjectKind::Table, Oid(99)));
}

#[test]
fn refreshing_replaces_the_items_and_keeps_the_selection_when_the_object_remains() {
    let mut tree = with_shop_tables();
    tree.select(Some(table_node(2)));
    let targets = tree.refresh_targets(NodeId::Object(SchemaObjectKind::Table, Oid(2)));
    assert_eq!(targets, [tables_folder(SHOP)]);
    let request = tree.reload(tables_folder(SHOP));
    assert_eq!(request.page, PageRequest::first(2));
    // The old items stay until the new page arrives.
    assert_eq!(tree.objects(SHOP, SchemaObjectKind::Table).len(), 2);
    tree.finish(
        tables_folder(SHOP),
        Ok(Loaded::Objects(last_page(vec![
            table(SHOP, 2, "orders"),
            table(SHOP, 4, "refunds"),
        ]))),
    );
    assert_eq!(tree.selected(), Some(table_node(2)));
    let names: Vec<_> = tree
        .objects(SHOP, SchemaObjectKind::Table)
        .iter()
        .map(|o| o.id().name.clone())
        .collect();
    assert_eq!(names, ["orders", "refunds"]);
    // A selected object that disappears leaves the selection on the row where it was.
    tree.reload(tables_folder(SHOP));
    tree.finish(tables_folder(SHOP), Ok(Loaded::Objects(last_page(vec![]))));
    assert!(tree.selected().is_some());
}

#[test]
fn a_schema_refreshes_the_schemas_and_its_loaded_folders() {
    let tree = with_shop_tables();
    assert_eq!(
        tree.refresh_targets(NodeId::Schema(SHOP)),
        [Container::Root, tables_folder(SHOP)]
    );
    assert_eq!(
        tree.refresh_targets(NodeId::Folder(PUBLIC, SchemaObjectKind::Type)),
        [Container::Folder(PUBLIC, SchemaObjectKind::Type)]
    );
    assert!(
        tree.refresh_targets(NodeId::Object(SchemaObjectKind::Table, Oid(77)))
            .is_empty()
    );
}

#[test]
fn folders_of_schemas_that_are_gone_are_forgotten() {
    let mut tree = with_shop_tables();
    tree.reload(Container::Root);
    tree.finish(
        Container::Root,
        Ok(Loaded::Schemas(last_page(vec![schema(PUBLIC, "public")]))),
    );
    assert!(tree.objects(SHOP, SchemaObjectKind::Table).is_empty());
    assert_eq!(tree.all_objects().count(), 0);
}

#[test]
fn loading_everything_asks_for_every_folder_of_the_user_schemas_page_by_page() {
    let mut tree = with_shop_tables();
    let requests = tree.load_everything();
    let containers: HashSet<Container> = requests.iter().map(|r| r.container).collect();
    // shop's tables have a next page; every other folder of public and shop is new;
    // pg_catalog is left out.
    assert_eq!(containers.len(), 2 * KINDS.len());
    assert!(containers.contains(&tables_folder(SHOP)));
    assert!(
        !containers
            .iter()
            .any(|c| matches!(c, Container::Folder(CATALOG, _)))
    );
    let next = requests
        .iter()
        .find(|r| r.container == tables_folder(SHOP))
        .unwrap();
    assert!(next.page.after.is_some());
    assert!(tree.load_everything().is_empty(), "all are loading");
    for request in requests {
        tree.finish(request.container, Ok(Loaded::Objects(last_page(vec![]))));
    }
    assert!(tree.load_everything().is_empty(), "everything is loaded");
    assert!(tree.catalog.is_complete(tables_folder(PUBLIC)));
    assert_eq!(tree.catalog.folders().count(), 2 * KINDS.len());
    assert!(!tree.is_expanded(NodeId::Folder(PUBLIC, SchemaObjectKind::Table)));
}

#[test]
fn a_failed_folder_shows_why_and_loads_again_when_expanded() {
    let mut tree = loaded();
    tree.expand(NodeId::Schema(PUBLIC));
    let folder = NodeId::Folder(PUBLIC, SchemaObjectKind::Function);
    let container = Container::Folder(PUBLIC, SchemaObjectKind::Function);
    tree.expand(folder);
    tree.finish(container, Err("permission denied".into()));
    assert!(keys(&tree).contains(&RowKey::Failed(container)));
    tree.collapse(folder);
    assert!(tree.expand(folder).is_some(), "a failed folder loads again");
    // A mismatched result is ignored.
    tree.finish(container, Ok(Loaded::Schemas(last_page(vec![]))));
    assert_eq!(tree.state(container), &LoadState::Loading);
    assert_eq!(tree.cancel(container), Some(container));
    assert_eq!(tree.cancel(container), None, "nothing loading");
    assert_eq!(tree.cancel(Container::Root), None);
}

#[test]
fn toggling_expands_and_collapses() {
    let mut tree = loaded();
    let shop = NodeId::Schema(SHOP);
    assert_eq!(tree.toggle(shop), Toggled::Expanded(None));
    assert!(tree.is_expanded(shop));
    assert_eq!(tree.toggle(shop), Toggled::Collapsed(None));
    assert!(!tree.is_expanded(shop));
}

#[test]
fn ten_thousand_tables_flatten_and_filter() {
    let mut tree = loaded();
    tree.expand(NodeId::Schema(PUBLIC));
    tree.expand(NodeId::Folder(PUBLIC, SchemaObjectKind::Table));
    let tables = (0..10_000u32)
        .map(|i| table(PUBLIC, 100_000 + i, &format!("table_{i:05}")))
        .collect();
    tree.finish(
        Container::Folder(PUBLIC, SchemaObjectKind::Table),
        Ok(Loaded::Objects(last_page(tables))),
    );
    assert!(tree.rows().len() > 10_000);
    tree.set_filter("table_0999");
    // table_09990 to table_09999.
    assert_eq!(
        tree.rows()
            .iter()
            .filter(|r| matches!(r.key, RowKey::Node(NodeId::Object(..))))
            .count(),
        10
    );
}

proptest! {
    /// Whatever is expanded and filtered, every object row sits under its folder, which sits
    /// under its schema, and the selection, if any, is a shown row.
    #[test]
    fn rows_nest_and_the_selection_is_shown(
        expand in proptest::collection::vec((0usize..3, 0usize..6, any::<bool>()), 0..20),
        filter in "[a-c]{0,2}",
        moves in proptest::collection::vec(-3isize..3, 0..10),
    ) {
        let mut tree = loaded();
        let schemas = [CATALOG, PUBLIC, SHOP];
        for (schema, kind, collapse) in expand {
            let schema = schemas[schema];
            let kind = KINDS[kind];
            tree.expand(NodeId::Schema(schema));
            if let Some(request) = tree.expand(NodeId::Folder(schema, kind)) {
                let objects = vec![
                    table(schema, schema.0 * 10 + 1, "abc"),
                    table(schema, schema.0 * 10 + 2, "cab"),
                ];
                let objects = if kind == SchemaObjectKind::Table { objects } else { vec![] };
                tree.finish(request.container, Ok(Loaded::Objects(last_page(objects))));
            }
            if collapse {
                tree.collapse(NodeId::Folder(schema, kind));
            }
        }
        tree.set_filter(&filter);
        for delta in moves {
            tree.move_selection(delta);
        }
        let rows = tree.rows();
        for (index, row) in rows.iter().enumerate() {
            if let RowKey::Node(NodeId::Object(..)) = row.key {
                prop_assert_eq!(row.depth, 2);
                let parent = rows[..index].iter().rev().find(|r| r.depth < 2).unwrap();
                prop_assert!(matches!(parent.key, RowKey::Node(NodeId::Folder(..))));
            }
            if let RowKey::Node(NodeId::Folder(..)) = row.key {
                prop_assert_eq!(row.depth, 1);
            }
        }
        if let Some(index) = tree.selected_index() {
            prop_assert_eq!(Some(rows[index].key), tree.selected());
        }
    }
}

fn database(oid: u32, name: &str) -> Database {
    Database {
        id: ObjectId::new(oid, name),
        owner: "app".into(),
        encoding: "UTF8".into(),
        is_template: false,
        allows_connections: true,
        can_connect: true,
        is_current: false,
        comment: None,
    }
}

fn database_node(oid: u32) -> RowKey {
    node(NodeId::Database(Oid(oid)))
}

/// The databases the server reports: the current one, one more the user can open, and three
/// that can't be opened.
fn server_databases() -> Vec<Database> {
    vec![
        database(10, "archive"),
        Database {
            can_connect: false,
            ..database(11, "payroll")
        },
        Database {
            is_current: true,
            ..database(12, "shop")
        },
        Database {
            is_template: true,
            ..database(1, "template1")
        },
        Database {
            allows_connections: false,
            ..database(4, "template0")
        },
    ]
}

/// [`loaded`], with the databases folder expanded and loaded.
fn with_databases() -> Tree {
    let mut tree = loaded();
    let request = tree.expand(NodeId::Databases);
    assert_eq!(
        request.map(|request| request.container),
        Some(Container::Databases)
    );
    tree.finish(
        Container::Databases,
        Ok(Loaded::Databases(server_databases())),
    );
    tree
}

#[test]
fn the_databases_load_when_their_folder_opens_and_only_those_that_can_be_opened_show() {
    let mut tree = loaded();
    assert!(!tree.is_expanded(NodeId::Databases));
    assert_eq!(tree.state(Container::Databases), &LoadState::NotLoaded);
    tree.select_first();
    assert_eq!(tree.selected(), Some(node(NodeId::Databases)));

    let request = tree.move_right();
    assert_eq!(
        request.map(|request| request.container),
        Some(Container::Databases)
    );
    let shown: Vec<(RowKey, usize)> = tree.rows().iter().map(|r| (r.key, r.depth)).collect();
    assert_eq!(
        shown[..3],
        [
            (node(NodeId::Databases), 0),
            (RowKey::Loading(Container::Databases), 1),
            (node(NodeId::Schema(CATALOG)), 0),
        ]
    );

    tree.finish(
        Container::Databases,
        Ok(Loaded::Databases(server_databases())),
    );
    assert_eq!(
        keys(&tree)[..4],
        [
            node(NodeId::Databases),
            database_node(10),
            database_node(12),
            node(NodeId::Schema(CATALOG)),
        ],
        "templates, and databases the user may not connect to, are left out"
    );
    let names: Vec<&str> = tree
        .databases()
        .iter()
        .map(|d| d.id.name.as_str())
        .collect();
    assert_eq!(names, ["archive", "shop"]);
    assert!(!tree.has_more(Container::Databases));

    // Right moves to the first database; a database has nothing to expand.
    assert_eq!(tree.move_right(), None);
    assert_eq!(tree.selected(), Some(database_node(10)));
    assert_eq!(
        tree.selected_database().map(|d| d.id.name.as_str()),
        Some("archive")
    );
    assert_eq!(tree.move_right(), None);
    assert!(!tree.is_expanded(NodeId::Database(Oid(10))));
    // Left moves back to the folder, and again collapses it.
    tree.move_left();
    assert_eq!(tree.selected(), Some(node(NodeId::Databases)));
    assert_eq!(tree.selected_database(), None);
    tree.move_left();
    assert_eq!(
        keys(&tree)[..2],
        [node(NodeId::Databases), node(NodeId::Schema(CATALOG))]
    );

    // Opening it again shows what was loaded without loading again.
    assert_eq!(tree.expand(NodeId::Databases), None);
    assert_eq!(tree.databases().len(), 2);
}

#[test]
fn collapsing_the_databases_while_they_load_cancels_and_a_late_result_is_dropped() {
    let mut tree = loaded();
    tree.expand(NodeId::Databases);
    assert_eq!(
        tree.cancel(Container::Databases),
        Some(Container::Databases)
    );
    assert_eq!(tree.cancel(Container::Databases), None, "nothing loads now");
    assert_eq!(tree.state(Container::Databases), &LoadState::NotLoaded);

    tree.expand(NodeId::Databases);
    tree.select(Some(RowKey::Loading(Container::Databases)));
    assert_eq!(
        tree.collapse(NodeId::Databases),
        Some(Container::Databases),
        "collapsing cancels the load"
    );
    assert_eq!(
        tree.selected(),
        Some(node(NodeId::Databases)),
        "the selection moves out of the folder"
    );
    tree.finish(
        Container::Databases,
        Ok(Loaded::Databases(server_databases())),
    );
    assert!(
        tree.databases().is_empty(),
        "a cancelled load's result is dropped"
    );
}

#[test]
fn the_databases_refresh_and_a_failed_load_says_why() {
    let mut tree = with_databases();
    tree.select(Some(database_node(12)));
    assert_eq!(
        tree.refresh_targets(NodeId::Database(Oid(12))),
        [Container::Databases]
    );
    assert_eq!(
        tree.refresh_targets(NodeId::Databases),
        [Container::Databases]
    );
    let request = tree.reload(Container::Databases);
    assert_eq!(request.container, Container::Databases);
    assert_eq!(
        tree.selected(),
        Some(database_node(12)),
        "what was loaded stays until the new list arrives"
    );
    tree.finish(Container::Databases, Err("permission denied".into()));
    assert_eq!(
        tree.state(Container::Databases),
        &LoadState::Failed("permission denied".into())
    );
    assert!(keys(&tree).contains(&RowKey::Failed(Container::Databases)));

    // A schema's result never lands in the databases, nor the other way round.
    tree.reload(Container::Databases);
    tree.finish(
        Container::Databases,
        Ok(Loaded::Schemas(last_page(Vec::new()))),
    );
    assert_eq!(tree.state(Container::Databases), &LoadState::Loading);
    tree.finish(
        Container::Databases,
        Ok(Loaded::Databases(vec![Database {
            is_current: true,
            ..database(12, "shop")
        }])),
    );
    assert_eq!(
        keys(&tree)[..2],
        [node(NodeId::Databases), database_node(12)]
    );
    assert_eq!(tree.selected(), Some(database_node(12)));
}

#[test]
fn the_filter_finds_loaded_databases_after_objects() {
    let mut tree = with_shop_tables();
    tree.expand(NodeId::Databases);
    tree.finish(
        Container::Databases,
        Ok(Loaded::Databases(vec![
            database(10, "archive"),
            database(13, "orders_archive"),
        ])),
    );
    tree.collapse(NodeId::Databases);

    tree.set_filter("arch");
    let shown: Vec<(RowKey, usize)> = tree.rows().iter().map(|r| (r.key, r.depth)).collect();
    assert_eq!(
        shown,
        [
            (node(NodeId::Databases), 0),
            (database_node(10), 1),
            (database_node(13), 1),
        ],
        "collapsed, the databases are searched too"
    );
    assert_eq!(tree.selected(), Some(database_node(10)));
    assert!(tree.is_expanded(NodeId::Databases));
    assert!(!tree.is_expanded(NodeId::Database(Oid(10))));

    // An object that matches comes first; the databases stay listed above the schemas.
    tree.set_filter("orders");
    assert_eq!(
        keys(&tree),
        [
            node(NodeId::Databases),
            database_node(13),
            node(NodeId::Schema(SHOP)),
            node(NodeId::Folder(SHOP, SchemaObjectKind::Table)),
            table_node(2),
        ]
    );
    assert_eq!(tree.selected(), Some(table_node(2)));

    // Clearing the filter shows a selected database in its folder.
    tree.select(Some(database_node(13)));
    tree.set_filter("");
    assert!(tree.is_expanded(NodeId::Databases));
    assert_eq!(tree.selected(), Some(database_node(13)));
}
