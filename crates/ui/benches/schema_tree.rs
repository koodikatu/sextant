//! The schema browser's model over a schema with 100,000 tables: filtering the tree as the user
//! types, moving the selection, ranking every object for "go to object", and "go to object"
//! taking in a new page of objects. Run with `cargo bench -p sextant-ui --bench schema_tree`.
//!
//! These run on every keystroke or page, so each must stay well under a frame (16 ms). "Go to
//! object" ranks on a background executor, so a keystroke never waits for it; it still has to
//! stay under a frame for the list to keep up with typing. Taking in a page runs on the UI
//! thread, so it must stay under a frame however many objects are loaded already.

#![allow(missing_docs, clippy::unwrap_used)]

use std::hint::black_box;
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use gpui_kit::SharedString;
use sextant_core::connection::ProfileId;
use sextant_core::schema::{
    ObjectId, Oid, Page, PageCursor, Persistence, Schema, SchemaObject, SchemaObjectKind, Table,
    TableKind,
};
use sextant_ui::schema_browser::go_to::{MAX_SHOWN, Ranking, Target, Targets, rank};
use sextant_ui::schema_browser::{Catalog, Container, Loaded, NodeId, SchemaTree};

const TABLES: u32 = 100_000;
const PAGE: u32 = 1_000;
const SCHEMA: Oid = Oid(2200);
const OTHER: Oid = Oid(2201);

fn table(oid: u32) -> SchemaObject {
    table_in(SCHEMA, oid)
}

fn table_in(schema: Oid, oid: u32) -> SchemaObject {
    SchemaObject::Table(Table {
        id: ObjectId::new(oid, format!("t_{oid:06}")),
        schema,
        kind: TableKind::Ordinary,
        persistence: Persistence::Permanent,
        is_partition: false,
        estimated_rows: Some(0.0),
        owner: "app".into(),
        comment: None,
    })
}

/// A tree with one schema whose [`TABLES`] tables are all loaded and shown, and the catalog
/// it shows.
fn tree() -> (SchemaTree, Catalog) {
    let mut catalog = Catalog::default();
    load_schemas(&mut catalog, &[(SCHEMA, "big")]);
    let mut tree = SchemaTree::new();
    tree.sync(&catalog);
    tree.expand(NodeId::Schema(SCHEMA), &catalog);
    let folder = Container::Folder(SCHEMA, SchemaObjectKind::Table);
    tree.expand(NodeId::Folder(SCHEMA, SchemaObjectKind::Table), &catalog);
    catalog.start_first(folder, PAGE);
    for start in (0..TABLES).step_by(PAGE as usize) {
        let items: Vec<_> = (start..start + PAGE).map(table).collect();
        let last = start + PAGE == TABLES;
        let next = (!last).then(|| PageCursor::after(items[items.len() - 1].id()));
        catalog.finish(folder, Ok(Loaded::Objects(Page { items, next })));
        if !last {
            catalog.start_next(folder, PAGE);
        }
    }
    tree.sync(&catalog);
    assert!(tree.rows().len() > TABLES as usize);
    (tree, catalog)
}

/// Loads the schemas, replacing those loaded.
fn load_schemas(catalog: &mut Catalog, schemas: &[(Oid, &str)]) {
    catalog.start_first(Container::Root, PAGE);
    let items = schemas
        .iter()
        .map(|(oid, name)| Schema {
            id: ObjectId::new(oid.0, *name),
            owner: "app".into(),
            is_system: false,
            comment: None,
        })
        .collect();
    catalog.finish(
        Container::Root,
        Ok(Loaded::Schemas(Page { items, next: None })),
    );
}

fn targets() -> Vec<Target> {
    let profile = ProfileId::new("bench");
    (0..TABLES)
        .map(|oid| Target {
            profile: profile.clone(),
            kind: SchemaObjectKind::Table,
            oid: Oid(oid),
            label: format!("big.t_{oid:06}"),
            kind_label: SharedString::new_static("Table"),
            connection: SharedString::new_static("bench"),
        })
        .collect()
}

fn schema_tree(c: &mut Criterion) {
    let (mut tree, catalog) = tree();
    c.bench_function("filter 100k tables by a typed name, then clear it", |b| {
        b.iter(|| {
            tree.set_filter("t_04", &catalog);
            tree.set_filter("t_042", &catalog);
            tree.set_filter("", &catalog);
        })
    });

    tree.select_first();
    c.bench_function("move the selection one row in 100k tables", |b| {
        b.iter(|| {
            tree.move_selection(1);
            tree.move_selection(-1);
        })
    });

    let targets = targets();
    c.bench_function("rank 100k objects for go to object", |b| {
        b.iter(|| rank(&targets, "big.t42", MAX_SHOWN))
    });

    c.bench_function(
        "rank 100k objects for go to object before anything is typed",
        |b| b.iter(|| rank(&targets, "", MAX_SHOWN)),
    );

    // Typing one more character only tries the objects the previous query matched.
    let typed = Ranking::new(&targets, "big.t4", MAX_SHOWN);
    c.bench_function(
        "rank 100k objects for go to object after typing one more character",
        |b| b.iter(|| typed.narrow(&targets, "big.t42", MAX_SHOWN)),
    );

    // "Go to object" with the 100k tables taken in already, while the tables of another
    // schema arrive a page at a time.
    let mut catalog = catalog;
    load_schemas(&mut catalog, &[(SCHEMA, "big"), (OTHER, "more")]);
    let more = Container::Folder(OTHER, SchemaObjectKind::Table);
    let mut next_oid = TABLES;
    let mut arrive = |catalog: &mut Catalog, first: bool| {
        let items: Vec<_> = (next_oid..next_oid + PAGE)
            .map(|oid| table_in(OTHER, oid))
            .collect();
        next_oid += PAGE;
        let next = Some(PageCursor::after(items[items.len() - 1].id()));
        if first {
            catalog.start_first(more, PAGE);
        } else {
            catalog.start_next(more, PAGE).unwrap();
        }
        catalog.finish(more, Ok(Loaded::Objects(Page { items, next })));
    };
    let kind_label = |_: &SchemaObject| SharedString::new_static("Table");
    let mut objects = Targets::new([(ProfileId::new("bench"), SharedString::new_static("bench"))]);
    arrive(&mut catalog, true);
    assert!(objects.read([Some(&catalog)], kind_label));
    assert_eq!(objects.all().len(), (TABLES + PAGE) as usize);
    c.bench_function(
        "take in a page of 1,000 objects for go to object when 100k are loaded",
        |b| {
            b.iter_custom(|iters| {
                let mut spent = Duration::ZERO;
                for i in 0..iters {
                    // Up to ten pages pile up in the other schema; then it loads again from its
                    // first page, which is also a page of 1,000 to take in.
                    arrive(&mut catalog, i % 10 == 9);
                    let start = Instant::now();
                    black_box(objects.read([Some(&catalog)], kind_label));
                    spent += start.elapsed();
                }
                spent
            })
        },
    );
}

criterion_group!(benches, schema_tree);
criterion_main!(benches);
