//! The schema tree's model: what is loaded, what is expanded, what is selected, and the rows
//! that shows, flattened for a virtualized list.
//!
//! ```text
//! Databases                   the server's databases, loaded on expand
//!   postgres
//!   shop (current)            the database the connection is open on
//! public                      schema
//!   Tables (2)                folder: one per kind of object, loaded on expand
//!     customers               object
//!     orders
//!   Views (0)
//!   …
//! shop
//! ```
//!
//! The databases load when their folder is expanded; only those the user can open are listed.
//! The schemas, and the objects of each folder, load a page at a time. [`SchemaTree`] does no
//! I/O: methods that need a page return a [`LoadRequest`], the caller loads it and hands the
//! result to [`SchemaTree::finish`]. Methods that make a running load pointless (collapsing a
//! folder that is still loading) return the [`Container`] whose load to cancel.
//!
//! Typing filters the tree: the rows become the loaded objects whose name contains the filter,
//! under their schema and folder, whether those are expanded or not.

use std::collections::{HashMap, HashSet};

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

/// What loads its children: the databases folder, the root, whose children are the schemas, or
/// a folder of one kind of object in a schema. Schemas and objects load a page at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Container {
    /// The databases of the server, all at once.
    Databases,
    /// The schemas of the database.
    Root,
    /// The objects of one kind in a schema.
    Folder(Oid, SchemaObjectKind),
}

/// A node of the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NodeId {
    /// The folder of the server's databases.
    Databases,
    /// A database of the server, by OID.
    Database(Oid),
    /// A schema, by OID.
    Schema(Oid),
    /// The folder of one kind of object in a schema.
    Folder(Oid, SchemaObjectKind),
    /// An object, by kind and OID.
    Object(SchemaObjectKind, Oid),
}

/// A row of the tree: a node, or a line about a container's loading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowKey {
    /// A schema, folder or object.
    Node(NodeId),
    /// The container is loading a page.
    Loading(Container),
    /// The container's last load failed. Activating the row tries again.
    Failed(Container),
    /// The container has more objects than it loaded. Activating the row loads the next page.
    LoadMore(Container),
}

/// A row as the list draws it: what it shows, and how deep it is indented.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    /// What the row shows.
    pub key: RowKey,
    /// The indentation level, from 0.
    pub depth: usize,
}

/// Where a container's loading stands.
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

/// A page to load for a container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadRequest {
    /// What the page is for.
    pub container: Container,
    /// Which page.
    pub page: PageRequest,
}

/// A loaded page, for [`SchemaTree::finish`].
#[derive(Clone, Debug, PartialEq)]
pub enum Loaded {
    /// The server's databases.
    Databases(Vec<Database>),
    /// A page of schemas.
    Schemas(Page<Schema>),
    /// A page of the objects in a folder.
    Objects(Page<SchemaObject>),
}

/// The items of a container, loaded a page at a time.
#[derive(Clone, Debug)]
struct Paged<T> {
    items: Vec<T>,
    /// Where the next page starts, when there is one.
    next: Option<PageCursor>,
    state: LoadState,
    /// Whether the load in flight replaces the items (a first page) rather than adding to them.
    replacing: bool,
}

impl<T> Default for Paged<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            next: None,
            state: LoadState::NotLoaded,
            replacing: false,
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
                } else {
                    self.items.extend(page.items);
                }
                self.next = page.next;
                self.state = LoadState::Loaded;
            }
            Err(message) => self.state = LoadState::Failed(message),
        }
    }

    /// Forgets a load in flight: a first page never loaded leaves the container unloaded.
    /// Returns whether a load was in flight.
    fn cancel(&mut self) -> bool {
        if self.state != LoadState::Loading {
            return false;
        }
        self.state = if self.replacing && self.items.is_empty() && self.next.is_none() {
            LoadState::NotLoaded
        } else {
            LoadState::Loaded
        };
        true
    }

    fn has_more(&self) -> bool {
        self.next.is_some()
    }
}

/// The schema tree of one connection. See the [module documentation](self).
#[derive(Clone, Debug)]
pub struct SchemaTree {
    databases: Paged<Database>,
    schemas: Paged<Schema>,
    folders: HashMap<(Oid, SchemaObjectKind), Paged<SchemaObject>>,
    expanded: HashSet<NodeId>,
    filter: String,
    rows: Vec<Row>,
    selected: Option<RowKey>,
    selected_index: Option<usize>,
    page_size: u32,
}

impl SchemaTree {
    /// An empty tree that loads pages of `page_size` objects.
    pub fn new(page_size: u32) -> Self {
        Self {
            databases: Paged::default(),
            schemas: Paged::default(),
            folders: HashMap::new(),
            expanded: HashSet::new(),
            filter: String::new(),
            rows: Vec::new(),
            selected: None,
            selected_index: None,
            page_size,
        }
    }

    /// Starts loading the schemas, the tree's first level.
    pub fn start(&mut self) -> LoadRequest {
        let page = self.schemas.start_first(self.page_size);
        self.rebuild();
        LoadRequest {
            container: Container::Root,
            page,
        }
    }

    /// The rows shown, in order.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The selected row.
    pub fn selected(&self) -> Option<RowKey> {
        self.selected
    }

    /// The position of the selected row in [`SchemaTree::rows`].
    pub fn selected_index(&self) -> Option<usize> {
        self.selected_index
    }

    /// The selected object, if an object row is selected.
    pub fn selected_object(&self) -> Option<&SchemaObject> {
        match self.selected? {
            RowKey::Node(NodeId::Object(kind, oid)) => self.object(kind, oid),
            _ => None,
        }
    }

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

    /// The selected database, if a database row is selected.
    pub fn selected_database(&self) -> Option<&Database> {
        match self.selected? {
            RowKey::Node(NodeId::Database(oid)) => self.database(oid),
            _ => None,
        }
    }

    /// The schema `oid`, if it is loaded.
    pub fn schema(&self, oid: Oid) -> Option<&Schema> {
        self.schemas
            .items
            .iter()
            .find(|schema| schema.id.oid == oid)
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

    /// Where a container's loading stands.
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

    /// Whether a container has more objects than it loaded.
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

    /// Whether `node` is expanded. Objects and databases never are.
    pub fn is_expanded(&self, node: NodeId) -> bool {
        (self.filtering() && !is_leaf(node)) || self.expanded.contains(&node)
    }

    /// The filter typed so far.
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Whether a filter is typed.
    pub fn filtering(&self) -> bool {
        !self.filter.is_empty()
    }

    /// Filters the tree to the loaded objects whose name contains `filter`, ignoring case. An
    /// empty filter shows the tree as expanded again, with the selected object revealed.
    pub fn set_filter(&mut self, filter: &str) {
        if filter == self.filter {
            return;
        }
        let was_filtering = self.filtering();
        // Deleting characters keeps whatever is selected; typing more moves to a match.
        let typed = !self.filter.starts_with(filter);
        self.filter = filter.to_owned();
        if was_filtering
            && !self.filtering()
            && let Some(RowKey::Node(node)) = self.selected
        {
            self.expand_ancestors(node);
        }
        self.rebuild();
        // Typing keeps a selected object or database that still matches, and otherwise selects
        // the first matching object, else database: the schemas and folders shown are only the
        // way to the matches.
        let on_match = self.selected_index.is_some()
            && matches!(self.selected, Some(RowKey::Node(node)) if is_leaf(node));
        if self.filtering() && (self.selected_index.is_none() || typed && !on_match) {
            let first_object = self
                .rows
                .iter()
                .find(|row| matches!(row.key, RowKey::Node(NodeId::Object(..))))
                .or_else(|| {
                    self.rows
                        .iter()
                        .find(|row| matches!(row.key, RowKey::Node(NodeId::Database(_))))
                })
                .or_else(|| self.rows.first())
                .map(|row| row.key);
            self.select(first_object);
        }
    }

    /// Selects `key`, or nothing. A key that is not shown selects nothing.
    pub fn select(&mut self, key: Option<RowKey>) {
        self.selected_index = key.and_then(|key| self.rows.iter().position(|row| row.key == key));
        self.selected = self.selected_index.map(|index| self.rows[index].key);
    }

    /// Selects the row at `index`, clamped to the rows shown.
    pub fn select_index(&mut self, index: usize) {
        let index = index.min(self.rows.len().saturating_sub(1));
        let key = self.rows.get(index).map(|row| row.key);
        self.select(key);
    }

    /// Moves the selection `delta` rows down (or up, if negative), staying within the rows.
    /// Without a selection, selects the first row.
    pub fn move_selection(&mut self, delta: isize) {
        match self.selected_index {
            Some(index) => self.select_index(index.saturating_add_signed(delta)),
            None => self.select_index(0),
        }
    }

    /// Selects the first row.
    pub fn select_first(&mut self) {
        self.select_index(0);
    }

    /// Selects the last row.
    pub fn select_last(&mut self) {
        self.select_index(usize::MAX);
    }

    /// Expands `node`. Returns the page to load when it is a folder that was never loaded, or
    /// whose last load failed.
    pub fn expand(&mut self, node: NodeId) -> Option<LoadRequest> {
        let request = match node {
            NodeId::Object(..) | NodeId::Database(_) => return None,
            NodeId::Schema(_) => None,
            NodeId::Databases => match self.databases.state {
                LoadState::NotLoaded | LoadState::Failed(_) => Some(LoadRequest {
                    container: Container::Databases,
                    page: self.databases.start_first(self.page_size),
                }),
                LoadState::Loading | LoadState::Loaded => None,
            },
            NodeId::Folder(schema, kind) => {
                let paged = self.folders.entry((schema, kind)).or_default();
                match paged.state {
                    LoadState::NotLoaded | LoadState::Failed(_) => Some(LoadRequest {
                        container: Container::Folder(schema, kind),
                        page: paged.start_first(self.page_size),
                    }),
                    LoadState::Loading | LoadState::Loaded => None,
                }
            }
        };
        self.expanded.insert(node);
        self.rebuild_keeping_selection();
        request
    }

    /// Collapses `node`, moving the selection to it if it was inside. Returns the container
    /// whose load to cancel, when the folder was still loading.
    pub fn collapse(&mut self, node: NodeId) -> Option<Container> {
        if !self.expanded.remove(&node) {
            return None;
        }
        let inside = self
            .selected
            .is_some_and(|selected| self.is_inside(selected, node));
        let cancel = match node {
            NodeId::Folder(schema, kind) => self.cancel(Container::Folder(schema, kind)),
            NodeId::Databases => self.cancel(Container::Databases),
            _ => None,
        };
        self.rebuild();
        if inside || self.selected_index.is_none() {
            self.select(Some(RowKey::Node(node)));
        }
        cancel
    }

    /// Expands a collapsed node or collapses an expanded one. See [`SchemaTree::expand`] and
    /// [`SchemaTree::collapse`].
    pub fn toggle(&mut self, node: NodeId) -> Toggled {
        if self.expanded.contains(&node) {
            Toggled::Collapsed(self.collapse(node))
        } else {
            Toggled::Expanded(self.expand(node))
        }
    }

    /// The arrow to the right: expands the selected node, or moves into it when it is
    /// expanded already.
    pub fn move_right(&mut self) -> Option<LoadRequest> {
        let Some(RowKey::Node(node)) = self.selected else {
            return None;
        };
        if is_leaf(node) {
            return None;
        }
        if self.is_expanded(node) {
            if let Some(index) = self.selected_index {
                let child = self
                    .rows
                    .get(index + 1)
                    .filter(|row| row.depth > self.rows[index].depth);
                if let Some(child) = child.map(|row| row.key) {
                    self.select(Some(child));
                }
            }
            None
        } else {
            self.expand(node)
        }
    }

    /// The arrow to the left: collapses the selected node, or moves to its parent when it is
    /// collapsed. Returns the container whose load to cancel, as [`SchemaTree::collapse`].
    pub fn move_left(&mut self) -> Option<Container> {
        let selected = self.selected?;
        if let RowKey::Node(node) = selected
            && !is_leaf(node)
            && self.expanded.contains(&node)
            && !self.filtering()
        {
            return self.collapse(node);
        }
        let index = self.selected_index?;
        let depth = self.rows[index].depth;
        let parent = self.rows[..index]
            .iter()
            .rev()
            .find(|row| row.depth < depth)
            .map(|row| row.key);
        if parent.is_some() {
            self.select(parent);
        }
        None
    }

    /// Starts loading the next page of `container`, if it has one and nothing is loading.
    pub fn load_more(&mut self, container: Container) -> Option<LoadRequest> {
        let limit = self.page_size;
        let page = match container {
            Container::Databases => self.databases.start_next(limit),
            Container::Root => self.schemas.start_next(limit),
            Container::Folder(schema, kind) => {
                self.folders.get_mut(&(schema, kind))?.start_next(limit)
            }
        }?;
        self.rebuild_keeping_selection();
        Some(LoadRequest { container, page })
    }

    /// Loads `container`'s first page again, replacing what it shows once it arrives, as after
    /// a failed load or to refresh it. A collapsed folder stays collapsed.
    pub fn reload(&mut self, container: Container) -> LoadRequest {
        let limit = self.page_size;
        let page = match container {
            Container::Databases => self.databases.start_first(limit),
            Container::Root => self.schemas.start_first(limit),
            Container::Folder(schema, kind) => self
                .folders
                .entry((schema, kind))
                .or_default()
                .start_first(limit),
        };
        self.rebuild_keeping_selection();
        LoadRequest { container, page }
    }

    /// The containers a refresh of `node` loads again: an object's folder, a folder, the
    /// databases for the databases folder or a database, or for a schema the schemas and its
    /// folders that were loaded.
    pub fn refresh_targets(&self, node: NodeId) -> Vec<Container> {
        match node {
            NodeId::Databases | NodeId::Database(_) => vec![Container::Databases],
            NodeId::Object(kind, oid) => self
                .object(kind, oid)
                .map(|object| vec![Container::Folder(object.schema(), kind)])
                .unwrap_or_default(),
            NodeId::Folder(schema, kind) => vec![Container::Folder(schema, kind)],
            NodeId::Schema(schema) => std::iter::once(Container::Root)
                .chain(
                    KINDS
                        .iter()
                        .filter(|kind| self.folders.contains_key(&(schema, **kind)))
                        .map(|kind| Container::Folder(schema, *kind)),
                )
                .collect(),
        }
    }

    /// Takes a loaded page, or why it failed. A result for a container that is not loading
    /// any more (its load was canceled) is dropped.
    pub fn finish(&mut self, container: Container, result: Result<Loaded, String>) {
        match container {
            Container::Databases => {
                if self.databases.state != LoadState::Loading {
                    return;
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
                    Ok(_) => return,
                    Err(message) => Err(message),
                };
                self.databases.finish(page);
            }
            Container::Root => {
                if self.schemas.state != LoadState::Loading {
                    return;
                }
                let page = match result {
                    Ok(Loaded::Schemas(page)) => Ok(page),
                    Ok(_) => return,
                    Err(message) => Err(message),
                };
                self.schemas.finish(page);
                // Folders of schemas that are gone go with them.
                if self.schemas.state == LoadState::Loaded && !self.schemas.has_more() {
                    let schemas: HashSet<Oid> =
                        self.schemas.items.iter().map(|s| s.id.oid).collect();
                    self.folders
                        .retain(|(schema, _), _| schemas.contains(schema));
                }
            }
            Container::Folder(schema, kind) => {
                let Some(paged) = self.folders.get_mut(&(schema, kind)) else {
                    return;
                };
                if paged.state != LoadState::Loading {
                    return;
                }
                let page = match result {
                    Ok(Loaded::Objects(page)) => Ok(page),
                    Ok(_) => return,
                    Err(message) => Err(message),
                };
                paged.finish(page);
            }
        }
        self.rebuild_keeping_selection();
    }

    /// Forgets the load in flight for `container`, returning it if there was one, so the caller
    /// cancels it.
    pub fn cancel(&mut self, container: Container) -> Option<Container> {
        let cancelled = match container {
            Container::Databases => self.databases.cancel(),
            Container::Root => self.schemas.cancel(),
            Container::Folder(schema, kind) => self.folders.get_mut(&(schema, kind))?.cancel(),
        };
        if !cancelled {
            return None;
        }
        self.rebuild_keeping_selection();
        Some(container)
    }

    /// Shows the object `oid` of `kind`: clears the filter, expands its schema and folder and
    /// selects it. False if it isn't loaded.
    pub fn reveal(&mut self, kind: SchemaObjectKind, oid: Oid) -> bool {
        let Some(schema) = self.object(kind, oid).map(SchemaObject::schema) else {
            return false;
        };
        self.filter.clear();
        self.expanded.insert(NodeId::Schema(schema));
        self.expanded.insert(NodeId::Folder(schema, kind));
        self.rebuild();
        self.select(Some(RowKey::Node(NodeId::Object(kind, oid))));
        true
    }

    /// The next pages to load so that every object of the user's schemas is loaded, for
    /// searching them all: the first page of each folder never loaded, and the next page of
    /// each folder that has more. System schemas are left out. Each container is marked as
    /// loading; call again as the pages arrive until it returns nothing.
    pub fn load_everything(&mut self) -> Vec<LoadRequest> {
        let limit = self.page_size;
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
        if !requests.is_empty() {
            self.rebuild_keeping_selection();
        }
        requests
    }

    /// Whether `key` is shown inside `node`.
    fn is_inside(&self, key: RowKey, node: NodeId) -> bool {
        let container = match key {
            RowKey::Node(NodeId::Object(kind, oid)) => {
                let Some(object) = self.object(kind, oid) else {
                    return false;
                };
                return match node {
                    NodeId::Schema(schema) => object.schema() == schema,
                    NodeId::Folder(schema, folder_kind) => {
                        object.schema() == schema && folder_kind == kind
                    }
                    NodeId::Object(..) | NodeId::Databases | NodeId::Database(_) => false,
                };
            }
            RowKey::Node(NodeId::Folder(schema, _)) => {
                return node == NodeId::Schema(schema);
            }
            RowKey::Node(NodeId::Database(_)) => return node == NodeId::Databases,
            RowKey::Node(NodeId::Schema(_) | NodeId::Databases) => return false,
            RowKey::Loading(container)
            | RowKey::Failed(container)
            | RowKey::LoadMore(container) => container,
        };
        match (container, node) {
            (Container::Databases, NodeId::Databases) => true,
            (Container::Folder(schema, _), NodeId::Schema(parent)) => schema == parent,
            (Container::Folder(schema, kind), NodeId::Folder(parent, parent_kind)) => {
                schema == parent && kind == parent_kind
            }
            _ => false,
        }
    }

    fn expand_ancestors(&mut self, node: NodeId) {
        match node {
            NodeId::Object(kind, oid) => {
                if let Some(schema) = self.object(kind, oid).map(SchemaObject::schema) {
                    self.expanded.insert(NodeId::Schema(schema));
                    self.expanded.insert(NodeId::Folder(schema, kind));
                }
            }
            NodeId::Folder(schema, _) => {
                self.expanded.insert(NodeId::Schema(schema));
            }
            NodeId::Database(_) => {
                self.expanded.insert(NodeId::Databases);
            }
            NodeId::Schema(_) | NodeId::Databases => {}
        }
    }

    /// Rebuilds the rows, keeping the selected row if it is still shown, or else the row now
    /// where it was.
    fn rebuild_keeping_selection(&mut self) {
        let old_index = self.selected_index;
        self.rebuild();
        if self.selected_index.is_none()
            && let Some(index) = old_index
        {
            self.select_index(index);
        }
    }

    fn rebuild(&mut self) {
        let mut rows = Vec::with_capacity(self.rows.len());
        if self.filtering() {
            self.filtered_rows(&mut rows);
        } else {
            self.tree_rows(&mut rows);
        }
        self.rows = rows;
        self.select(self.selected);
    }

    fn tree_rows(&self, rows: &mut Vec<Row>) {
        rows.push(node_row(NodeId::Databases, 0));
        if self.expanded.contains(&NodeId::Databases) {
            rows.extend(
                self.databases
                    .items
                    .iter()
                    .map(|database| node_row(NodeId::Database(database.id.oid), 1)),
            );
            status_rows(rows, &self.databases, Container::Databases, 1);
        }
        for schema in &self.schemas.items {
            let schema_oid = schema.id.oid;
            rows.push(node_row(NodeId::Schema(schema_oid), 0));
            if !self.expanded.contains(&NodeId::Schema(schema_oid)) {
                continue;
            }
            for kind in KINDS {
                let folder = NodeId::Folder(schema_oid, kind);
                rows.push(node_row(folder, 1));
                if !self.expanded.contains(&folder) {
                    continue;
                }
                if let Some(paged) = self.folders.get(&(schema_oid, kind)) {
                    rows.extend(
                        paged
                            .items
                            .iter()
                            .map(|object| node_row(NodeId::Object(kind, object.id().oid), 2)),
                    );
                    status_rows(rows, paged, Container::Folder(schema_oid, kind), 2);
                }
            }
        }
        status_rows(rows, &self.schemas, Container::Root, 0);
    }

    fn filtered_rows(&self, rows: &mut Vec<Row>) {
        let filter = self.filter.to_lowercase();
        let matches = |name: &str| name.to_lowercase().contains(&filter);
        let mut databases = self
            .databases
            .items
            .iter()
            .filter(|database| matches(&database.id.name))
            .peekable();
        if databases.peek().is_some() {
            rows.push(node_row(NodeId::Databases, 0));
            rows.extend(databases.map(|database| node_row(NodeId::Database(database.id.oid), 1)));
        }
        for schema in &self.schemas.items {
            let schema_oid = schema.id.oid;
            let start = rows.len();
            rows.push(node_row(NodeId::Schema(schema_oid), 0));
            let mut any = matches(&schema.id.name);
            for kind in KINDS {
                let objects = self.objects(schema_oid, kind);
                let mut found = objects
                    .iter()
                    .filter(|object| matches(&object.id().name))
                    .peekable();
                if found.peek().is_none() {
                    continue;
                }
                any = true;
                rows.push(node_row(NodeId::Folder(schema_oid, kind), 1));
                rows.extend(found.map(|object| node_row(NodeId::Object(kind, object.id().oid), 2)));
            }
            if !any {
                rows.truncate(start);
            }
        }
    }
}

/// What [`SchemaTree::toggle`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Toggled {
    /// Expanded, with the page to load if any.
    Expanded(Option<LoadRequest>),
    /// Collapsed, with the container whose load to cancel if any.
    Collapsed(Option<Container>),
}

/// Whether `node` never has children: an object or a database.
fn is_leaf(node: NodeId) -> bool {
    matches!(node, NodeId::Object(..) | NodeId::Database(_))
}

fn node_row(node: NodeId, depth: usize) -> Row {
    Row {
        key: RowKey::Node(node),
        depth,
    }
}

/// The row after a container's items that says how its loading stands, if any.
fn status_rows<T>(rows: &mut Vec<Row>, paged: &Paged<T>, container: Container, depth: usize) {
    let key = match &paged.state {
        LoadState::Loading => RowKey::Loading(container),
        LoadState::Failed(_) => RowKey::Failed(container),
        LoadState::Loaded if paged.has_more() => RowKey::LoadMore(container),
        LoadState::Loaded | LoadState::NotLoaded => return,
    };
    rows.push(Row { key, depth });
}

#[cfg(test)]
mod tests;
