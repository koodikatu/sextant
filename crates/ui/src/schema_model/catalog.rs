//! What a connection's schema model has loaded: the server's databases, the schemas, and the
//! objects of each kind in a schema. The databases load at once; every other list loads a page
//! at a time.
//!
//! [`Catalog`] does no I/O. Methods that start a load mark the list as loading and return the
//! [`LoadRequest`] to run; the result goes back through [`Catalog::finish`]. A list keeps what
//! it shows while it loads again, until the new first page replaces it.
//!
//! What reads every loaded object, like "go to object", doesn't have to read them all again
//! after each change: [`Catalog::revision`] tells whether any schema or object changed since
//! the last read, and [`Catalog::generation`] whether a list's items were replaced or only
//! added to.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

use sextant_core::schema::{
    Database, Oid, Page, PageCursor, PageRequest, Schema, SchemaObject, SchemaObjectKind,
};

/// The kinds of object, in the order their folders appear under a schema.
pub const KINDS: [SchemaObjectKind; 6] = [
    SchemaObjectKind::Table,
    SchemaObjectKind::View,
    SchemaObjectKind::MaterializedView,
    SchemaObjectKind::Sequence,
    SchemaObjectKind::Function,
    SchemaObjectKind::Type,
];

/// A number never handed out before, in this process: a revision or a generation.
fn fresh() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A list the model loads: the server's databases, all at once, or, a page at a time, the
/// schemas of the database or the objects of one kind in a schema (a folder in the schema
/// browser).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Container {
    /// The databases of the server that the user can open.
    Databases,
    /// The schemas of the database.
    Root,
    /// The objects of one kind in a schema.
    Folder(Oid, SchemaObjectKind),
}

/// Where a list's loading stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LoadState {
    /// Nothing was asked for yet.
    #[default]
    NotLoaded,
    /// A page is being loaded.
    Loading,
    /// The pages asked for are loaded.
    Loaded,
    /// The last load failed, with this message.
    Failed(String),
}

/// A page to load for a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadRequest {
    /// The list the page is for.
    pub container: Container,
    /// Which page.
    pub page: PageRequest,
}

/// A loaded page, for [`Catalog::finish`].
#[derive(Clone, Debug, PartialEq)]
pub enum Loaded {
    /// The server's databases.
    Databases(Vec<Database>),
    /// A page of schemas.
    Schemas(Page<Schema>),
    /// A page of the objects in a folder.
    Objects(Page<SchemaObject>),
}

/// The items of a list, loaded a page at a time.
#[derive(Clone, Debug)]
struct Paged<T> {
    items: Vec<T>,
    /// Where the next page starts, when there is one.
    next: Option<PageCursor>,
    state: LoadState,
    /// Whether the load in flight replaces the items (a first page) rather than adding to them.
    replacing: bool,
    /// Changes each time the items are replaced; a page added to them keeps it.
    generation: u64,
}

impl<T> Default for Paged<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            next: None,
            state: LoadState::NotLoaded,
            replacing: false,
            generation: 0,
        }
    }
}

impl<T> Paged<T> {
    /// Starts loading the first page, keeping the items shown until it arrives.
    fn start_first(&mut self, limit: u32) -> PageRequest {
        self.state = LoadState::Loading;
        self.replacing = true;
        PageRequest::first(limit)
    }

    /// Starts loading the next page, if there is one and nothing is loading.
    fn start_next(&mut self, limit: u32) -> Option<PageRequest> {
        if self.state == LoadState::Loading {
            return None;
        }
        let cursor = self.next.clone()?;
        self.state = LoadState::Loading;
        self.replacing = false;
        Some(PageRequest::after(cursor, limit))
    }

    fn finish(&mut self, page: Result<Page<T>, String>) {
        match page {
            Ok(page) => {
                if self.replacing {
                    self.items = page.items;
                    self.generation = fresh();
                } else {
                    self.items.extend(page.items);
                }
                self.next = page.next;
                self.state = LoadState::Loaded;
            }
            Err(message) => self.state = LoadState::Failed(message),
        }
    }

    /// Forgets a load in flight: a first page never loaded leaves the list unloaded.
    fn cancel(&mut self) {
        if self.state == LoadState::Loading {
            self.state = if self.replacing && self.items.is_empty() && self.next.is_none() {
                LoadState::NotLoaded
            } else {
                LoadState::Loaded
            };
        }
    }

    fn has_more(&self) -> bool {
        self.next.is_some()
    }

    /// Whether every page is loaded.
    fn is_complete(&self) -> bool {
        self.state == LoadState::Loaded && !self.has_more()
    }
}

/// The loaded part of a database's schema. See the [module documentation](self).
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    databases: Paged<Database>,
    schemas: Paged<Schema>,
    folders: HashMap<(Oid, SchemaObjectKind), Paged<SchemaObject>>,
    /// Changes each time a schema or an object is added, replaced or removed.
    revision: u64,
}

impl Catalog {
    /// The database `oid`, if it is loaded.
    pub fn database(&self, oid: Oid) -> Option<&Database> {
        self.databases
            .items
            .iter()
            .find(|database| database.id.oid == oid)
    }

    /// The loaded databases the user can open, in order.
    pub fn databases(&self) -> &[Database] {
        &self.databases.items
    }

    /// The schema `oid`, if it is loaded.
    pub fn schema(&self, oid: Oid) -> Option<&Schema> {
        self.schemas
            .items
            .iter()
            .find(|schema| schema.id.oid == oid)
    }

    /// The loaded schema named `name`.
    pub fn schema_named(&self, name: &str) -> Option<&Schema> {
        self.schemas
            .items
            .iter()
            .find(|schema| schema.id.name == name)
    }

    /// The loaded schemas, in order.
    pub fn schemas(&self) -> &[Schema] {
        &self.schemas.items
    }

    /// The object `oid` of `kind`, if it is loaded.
    pub fn object(&self, kind: SchemaObjectKind, oid: Oid) -> Option<&SchemaObject> {
        self.folders
            .iter()
            .filter(|((_, folder_kind), _)| *folder_kind == kind)
            .find_map(|(_, paged)| paged.items.iter().find(|o| o.id().oid == oid))
    }

    /// The loaded objects of a folder, in order.
    pub fn objects(&self, schema: Oid, kind: SchemaObjectKind) -> &[SchemaObject] {
        self.folders
            .get(&(schema, kind))
            .map_or(&[], |paged| paged.items.as_slice())
    }

    /// Every loaded object, schema by schema and folder by folder.
    pub fn all_objects(&self) -> impl Iterator<Item = &SchemaObject> {
        self.schemas.items.iter().flat_map(move |schema| {
            KINDS
                .iter()
                .flat_map(move |kind| self.objects(schema.id.oid, *kind).iter())
        })
    }

    /// A number that changes each time a loaded schema or object is added, replaced or
    /// removed, and only then: while it stays the same, so do [`Catalog::schemas`] and every
    /// folder's [`Catalog::objects`]. A load that starts, fails or is cancelled, or the
    /// databases loading, keep it. No two changes, in any catalog, give the same number.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// A number that changes each time a list's items are replaced, by the first page of a
    /// load, and only then. A page added after them keeps it, so while it stays the same, the
    /// items read before are still the first items of the list. No two lists, in any catalog,
    /// are given the same number by a replacement; a list never loaded has 0.
    pub fn generation(&self, container: Container) -> u64 {
        match container {
            Container::Databases => self.databases.generation,
            Container::Root => self.schemas.generation,
            Container::Folder(schema, kind) => self
                .folders
                .get(&(schema, kind))
                .map_or(0, |paged| paged.generation),
        }
    }

    /// The folders that have been asked for, loaded or not, in no particular order.
    pub fn folders(&self) -> impl Iterator<Item = Container> + '_ {
        self.folders
            .iter()
            .filter(|(_, paged)| paged.state != LoadState::NotLoaded)
            .map(|((schema, kind), _)| Container::Folder(*schema, *kind))
    }

    /// Where a list's loading stands.
    pub fn state(&self, container: Container) -> &LoadState {
        match container {
            Container::Databases => &self.databases.state,
            Container::Root => &self.schemas.state,
            Container::Folder(schema, kind) => self
                .folders
                .get(&(schema, kind))
                .map_or(&LoadState::NotLoaded, |paged| &paged.state),
        }
    }

    /// Whether a list has more objects than it loaded.
    pub fn has_more(&self, container: Container) -> bool {
        match container {
            Container::Databases => self.databases.has_more(),
            Container::Root => self.schemas.has_more(),
            Container::Folder(schema, kind) => self
                .folders
                .get(&(schema, kind))
                .is_some_and(Paged::has_more),
        }
    }

    /// Whether every page of a list is loaded, and the last load didn't fail.
    pub fn is_complete(&self, container: Container) -> bool {
        match container {
            Container::Databases => self.databases.is_complete(),
            Container::Root => self.schemas.is_complete(),
            Container::Folder(schema, kind) => self
                .folders
                .get(&(schema, kind))
                .is_some_and(Paged::is_complete),
        }
    }

    /// Starts loading a list's first page, which replaces what it holds once it arrives.
    pub fn start_first(&mut self, container: Container, limit: u32) -> LoadRequest {
        let page = match container {
            Container::Databases => self.databases.start_first(limit),
            Container::Root => self.schemas.start_first(limit),
            Container::Folder(schema, kind) => self
                .folders
                .entry((schema, kind))
                .or_default()
                .start_first(limit),
        };
        LoadRequest { container, page }
    }

    /// Starts loading a list's next page, if it has one and nothing is loading.
    pub fn start_next(&mut self, container: Container, limit: u32) -> Option<LoadRequest> {
        let page = match container {
            Container::Databases => self.databases.start_next(limit),
            Container::Root => self.schemas.start_next(limit),
            Container::Folder(schema, kind) => {
                self.folders.get_mut(&(schema, kind))?.start_next(limit)
            }
        }?;
        Some(LoadRequest { container, page })
    }

    /// Takes a loaded page, or why it failed. A result for a list that is not loading any
    /// more (its load was canceled), or of the wrong kind, is dropped: returns whether it was
    /// taken.
    pub fn finish(&mut self, container: Container, result: Result<Loaded, String>) -> bool {
        match container {
            Container::Databases => {
                if self.databases.state != LoadState::Loading {
                    return false;
                }
                let page = match result {
                    // Only the databases the user can open are worth listing.
                    Ok(Loaded::Databases(databases)) => Ok(Page {
                        items: databases
                            .into_iter()
                            .filter(Database::can_be_opened)
                            .collect(),
                        next: None,
                    }),
                    Ok(_) => return false,
                    Err(message) => Err(message),
                };
                self.databases.finish(page);
            }
            Container::Root => {
                if self.schemas.state != LoadState::Loading {
                    return false;
                }
                let page = match result {
                    Ok(Loaded::Schemas(page)) => Ok(page),
                    Ok(_) => return false,
                    Err(message) => Err(message),
                };
                if page.is_ok() {
                    self.revision = fresh();
                }
                self.schemas.finish(page);
                // Folders of schemas that are gone go with them.
                if self.schemas.is_complete() {
                    let schemas: HashSet<Oid> =
                        self.schemas.items.iter().map(|s| s.id.oid).collect();
                    self.folders
                        .retain(|(schema, _), _| schemas.contains(schema));
                }
            }
            Container::Folder(schema, kind) => {
                let Some(paged) = self.folders.get_mut(&(schema, kind)) else {
                    return false;
                };
                if paged.state != LoadState::Loading {
                    return false;
                }
                let page = match result {
                    Ok(Loaded::Objects(page)) => Ok(page),
                    Ok(_) => return false,
                    Err(message) => Err(message),
                };
                if page.is_ok() {
                    self.revision = fresh();
                }
                paged.finish(page);
            }
        }
        true
    }

    /// Forgets the load in flight for a list. Returns whether one was loading.
    pub fn cancel(&mut self, container: Container) -> bool {
        fn cancel<T>(paged: &mut Paged<T>) -> bool {
            if paged.state != LoadState::Loading {
                return false;
            }
            paged.cancel();
            true
        }
        match container {
            Container::Databases => cancel(&mut self.databases),
            Container::Root => cancel(&mut self.schemas),
            Container::Folder(schema, kind) => {
                self.folders.get_mut(&(schema, kind)).is_some_and(cancel)
            }
        }
    }

    /// The next pages to load so that every object of the user's schemas is loaded, for
    /// searching them all: the next page of schemas, the first page of each folder never
    /// loaded, and the next page of each folder that has more. System schemas are left out.
    /// Each list is marked as loading; call again as the pages arrive until it returns
    /// nothing.
    pub fn load_everything(&mut self, limit: u32) -> Vec<LoadRequest> {
        let mut requests = Vec::new();
        if let Some(page) = self.schemas.start_next(limit) {
            requests.push(LoadRequest {
                container: Container::Root,
                page,
            });
        }
        let schemas: Vec<Oid> = self
            .schemas
            .items
            .iter()
            .filter(|schema| !schema.is_system)
            .map(|schema| schema.id.oid)
            .collect();
        for schema in schemas {
            for kind in KINDS {
                let paged = self.folders.entry((schema, kind)).or_default();
                let page = match paged.state {
                    LoadState::NotLoaded => Some(paged.start_first(limit)),
                    LoadState::Loaded => paged.start_next(limit),
                    LoadState::Loading | LoadState::Failed(_) => None,
                };
                if let Some(page) = page {
                    requests.push(LoadRequest {
                        container: Container::Folder(schema, kind),
                        page,
                    });
                }
            }
        }
        requests
    }
}

#[cfg(test)]
mod tests;
