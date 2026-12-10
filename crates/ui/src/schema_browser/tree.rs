//! The schema tree's model: what is expanded, filtered and selected, and the rows that shows,
//! flattened for a virtualized list.
//!
//! ```text
//! Databases                   the server's databases, loaded on expand
//!   archive
//!   shop (connected)          the database the connection is open on
//! public                      schema
//!   Tables (2)                folder: one per kind of object, loaded on expand
//!     customers               object
//!     orders
//!   Views (0)
//!   …
//! shop
//! ```
//!
//! What the tree shows comes from the connection's shared schema model ([`Catalog`]), passed in
//! to the methods that need it; the tree itself only knows what is expanded, filtered and
//! selected. [`SchemaTree`] does no I/O: methods that need a list loaded return its
//! [`Container`], and the caller asks the model to load it. Methods that make a running load
//! pointless (collapsing a folder that is still loading) return the [`Container`] whose load to
//! cancel. When the model changes, [`SchemaTree::sync`] builds the rows again.
//!
//! Typing filters the tree: the rows become the loaded databases and objects whose name contains
//! the filter, under their folder and schema, whether those are expanded or not.

use std::collections::HashSet;

use sextant_core::schema::{Database, Oid, SchemaObject, SchemaObjectKind};

use crate::schema_model::{Catalog, Container, KINDS, LoadState};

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

/// The schema tree of one connection. See the [module documentation](self).
#[derive(Clone, Debug, Default)]
pub struct SchemaTree {
    expanded: HashSet<NodeId>,
    filter: String,
    rows: Vec<Row>,
    selected: Option<RowKey>,
    selected_index: Option<usize>,
}

impl SchemaTree {
    /// An empty tree: nothing expanded, filtered or selected.
    pub fn new() -> Self {
        Self::default()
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

    /// The selected object, if an object row is selected and the object is loaded.
    pub fn selected_object<'a>(&self, catalog: &'a Catalog) -> Option<&'a SchemaObject> {
        match self.selected? {
            RowKey::Node(NodeId::Object(kind, oid)) => catalog.object(kind, oid),
            _ => None,
        }
    }

    /// The selected database, if a database row is selected and the database is loaded.
    pub fn selected_database<'a>(&self, catalog: &'a Catalog) -> Option<&'a Database> {
        match self.selected? {
            RowKey::Node(NodeId::Database(oid)) => catalog.database(oid),
            _ => None,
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

    /// Builds the rows again from `catalog`, after it changed, keeping the selected row if it
    /// is still shown, or else the row now where it was.
    pub fn sync(&mut self, catalog: &Catalog) {
        let old_index = self.selected_index;
        self.rebuild(catalog);
        if self.selected_index.is_none()
            && let Some(index) = old_index
        {
            self.select_index(index);
        }
    }

    /// Filters the tree to the loaded objects whose name contains `filter`, ignoring case. An
    /// empty filter shows the tree as expanded again, with the selected object revealed.
    pub fn set_filter(&mut self, filter: &str, catalog: &Catalog) {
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
            self.expand_ancestors(node, catalog);
        }
        self.rebuild(catalog);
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

    /// Expands `node`. Returns the folder to load when it was never loaded, or its last load
    /// failed.
    pub fn expand(&mut self, node: NodeId, catalog: &Catalog) -> Option<Container> {
        let container = match node {
            NodeId::Object(..) | NodeId::Database(_) => return None,
            NodeId::Schema(_) => None,
            NodeId::Databases => Some(Container::Databases),
            NodeId::Folder(schema, kind) => Some(Container::Folder(schema, kind)),
        };
        let load = container.filter(|container| {
            matches!(
                catalog.state(*container),
                LoadState::NotLoaded | LoadState::Failed(_)
            )
        });
        self.expanded.insert(node);
        self.sync(catalog);
        load
    }

    /// Collapses `node`, moving the selection to it if it was inside. Returns the folder whose
    /// load to cancel, when it is still loading.
    pub fn collapse(&mut self, node: NodeId, catalog: &Catalog) -> Option<Container> {
        if !self.expanded.remove(&node) {
            return None;
        }
        let inside = self
            .selected
            .is_some_and(|selected| self.is_inside(selected, node, catalog));
        let cancel = match node {
            NodeId::Folder(schema, kind) => Some(Container::Folder(schema, kind)),
            NodeId::Databases => Some(Container::Databases),
            _ => None,
        }
        .filter(|container| catalog.state(*container) == &LoadState::Loading);
        self.rebuild(catalog);
        if inside || self.selected_index.is_none() {
            self.select(Some(RowKey::Node(node)));
        }
        cancel
    }

    /// Expands a collapsed node or collapses an expanded one. See [`SchemaTree::expand`] and
    /// [`SchemaTree::collapse`].
    pub fn toggle(&mut self, node: NodeId, catalog: &Catalog) -> Toggled {
        if self.expanded.contains(&node) {
            Toggled::Collapsed(self.collapse(node, catalog))
        } else {
            Toggled::Expanded(self.expand(node, catalog))
        }
    }

    /// The arrow to the right: expands the selected node, or moves into it when it is
    /// expanded already. Returns the folder to load, as [`SchemaTree::expand`].
    pub fn move_right(&mut self, catalog: &Catalog) -> Option<Container> {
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
            self.expand(node, catalog)
        }
    }

    /// The arrow to the left: collapses the selected node, or moves to its parent when it is
    /// collapsed. Returns the folder whose load to cancel, as [`SchemaTree::collapse`].
    pub fn move_left(&mut self, catalog: &Catalog) -> Option<Container> {
        let selected = self.selected?;
        if let RowKey::Node(node) = selected
            && !is_leaf(node)
            && self.expanded.contains(&node)
            && !self.filtering()
        {
            return self.collapse(node, catalog);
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

    /// The lists a refresh of `node` loads again: an object's folder, a folder, the databases
    /// for the databases folder or a database, or for a schema the schemas and its folders that
    /// were loaded.
    pub fn refresh_targets(&self, node: NodeId, catalog: &Catalog) -> Vec<Container> {
        match node {
            NodeId::Databases | NodeId::Database(_) => vec![Container::Databases],
            NodeId::Object(kind, oid) => catalog
                .object(kind, oid)
                .map(|object| vec![Container::Folder(object.schema(), kind)])
                .unwrap_or_default(),
            NodeId::Folder(schema, kind) => vec![Container::Folder(schema, kind)],
            NodeId::Schema(schema) => std::iter::once(Container::Root)
                .chain(
                    KINDS
                        .iter()
                        .map(|kind| Container::Folder(schema, *kind))
                        .filter(|folder| catalog.state(*folder) != &LoadState::NotLoaded),
                )
                .collect(),
        }
    }

    /// Shows the object `oid` of `kind`: clears the filter, expands its schema and folder and
    /// selects it. False if it isn't loaded.
    pub fn reveal(&mut self, kind: SchemaObjectKind, oid: Oid, catalog: &Catalog) -> bool {
        let Some(schema) = catalog.object(kind, oid).map(SchemaObject::schema) else {
            return false;
        };
        self.filter.clear();
        self.expanded.insert(NodeId::Schema(schema));
        self.expanded.insert(NodeId::Folder(schema, kind));
        self.rebuild(catalog);
        self.select(Some(RowKey::Node(NodeId::Object(kind, oid))));
        true
    }

    /// Whether `key` is shown inside `node`.
    fn is_inside(&self, key: RowKey, node: NodeId, catalog: &Catalog) -> bool {
        let container = match key {
            RowKey::Node(NodeId::Object(kind, oid)) => {
                let Some(object) = catalog.object(kind, oid) else {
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

    fn expand_ancestors(&mut self, node: NodeId, catalog: &Catalog) {
        match node {
            NodeId::Object(kind, oid) => {
                if let Some(schema) = catalog.object(kind, oid).map(SchemaObject::schema) {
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

    fn rebuild(&mut self, catalog: &Catalog) {
        let mut rows = Vec::with_capacity(self.rows.len());
        if self.filtering() {
            self.filtered_rows(catalog, &mut rows);
        } else {
            self.tree_rows(catalog, &mut rows);
        }
        self.rows = rows;
        self.select(self.selected);
    }

    fn tree_rows(&self, catalog: &Catalog, rows: &mut Vec<Row>) {
        rows.push(node_row(NodeId::Databases, 0));
        if self.expanded.contains(&NodeId::Databases) {
            rows.extend(
                catalog
                    .databases()
                    .iter()
                    .map(|database| node_row(NodeId::Database(database.id.oid), 1)),
            );
            status_rows(rows, catalog, Container::Databases, 1);
        }
        for schema in catalog.schemas() {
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
                rows.extend(
                    catalog
                        .objects(schema_oid, kind)
                        .iter()
                        .map(|object| node_row(NodeId::Object(kind, object.id().oid), 2)),
                );
                status_rows(rows, catalog, Container::Folder(schema_oid, kind), 2);
            }
        }
        status_rows(rows, catalog, Container::Root, 0);
    }

    fn filtered_rows(&self, catalog: &Catalog, rows: &mut Vec<Row>) {
        let filter = self.filter.to_lowercase();
        let matches = |name: &str| name.to_lowercase().contains(&filter);
        let mut databases = catalog
            .databases()
            .iter()
            .filter(|database| matches(&database.id.name))
            .peekable();
        if databases.peek().is_some() {
            rows.push(node_row(NodeId::Databases, 0));
            rows.extend(databases.map(|database| node_row(NodeId::Database(database.id.oid), 1)));
        }
        for schema in catalog.schemas() {
            let schema_oid = schema.id.oid;
            let start = rows.len();
            rows.push(node_row(NodeId::Schema(schema_oid), 0));
            let mut any = matches(&schema.id.name);
            for kind in KINDS {
                let objects = catalog.objects(schema_oid, kind);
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
    /// Expanded, with the folder to load if any.
    Expanded(Option<Container>),
    /// Collapsed, with the folder whose load to cancel if any.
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

/// The row after a list's items that says how its loading stands, if any.
fn status_rows(rows: &mut Vec<Row>, catalog: &Catalog, container: Container, depth: usize) {
    let key = match catalog.state(container) {
        LoadState::Loading => RowKey::Loading(container),
        LoadState::Failed(_) => RowKey::Failed(container),
        LoadState::Loaded if catalog.has_more(container) => RowKey::LoadMore(container),
        LoadState::Loaded | LoadState::NotLoaded => return,
    };
    rows.push(Row { key, depth });
}

#[cfg(test)]
mod tests;
