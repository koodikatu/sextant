//! The schema browser view: the tree on the left, the details of the selected object on the
//! right.
//!
//! The view owns the loads the tree asks for. Each runs on the connection's metadata session as
//! a cancellable operation; its result goes back to the [`SchemaTree`]. A load that is no
//! longer wanted (its folder collapsed, the browser closed) is cancelled with a real cancel
//! request.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::input::Copy as InputCopy;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, ClipboardItem, Context, ElementId, EventEmitter, FocusHandle, Focusable, FontWeight,
    HighlightStyle, KeyDownEvent, Role, ScrollHandle, ScrollStrategy, SharedString, StyledText,
    Task, TestSupportExt as _, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use sextant_core::connection::ProfileId;
use sextant_core::schema::{
    ConstraintKind, DataType, FunctionKind, SchemaObject, SchemaObjectKind, TableKind, TypeKind,
};
use sextant_pg::QueryError;
use sextant_pg::ddl::{Ddl, Keywords, Unsupported};

use super::details::{self, Details, DetailsState};
use super::source::SchemaSource;
use super::tree::{Container, LoadRequest, LoadState, Loaded, NodeId, RowKey, SchemaTree};
use super::{
    Activate, BROWSER_CONTEXT, ClearFilter, Collapse, CopyDdl, CopyName, CopyQualifiedName,
    DETAILS_CONTEXT, DeleteFilterCharacter, Expand, FocusDetails, FocusTree, OpenData, Refresh,
    ScrollDetailsDown, ScrollDetailsUp, SelectFirst, SelectLast, SelectNext, SelectPageDown,
    SelectPageUp, SelectPrevious, TREE_CONTEXT,
};
use crate::t;
use crate::theme::{ActiveTokens as _, scale};

/// How many rows "open data" reads: `SELECT * FROM … LIMIT` this.
pub const DATA_PREVIEW_LIMIT: u32 = 1000;

/// How long the selection must rest on an object before its details load, so moving through
/// the tree with the arrows doesn't start a load for every object passed.
pub const DETAILS_DELAY: Duration = Duration::from_millis(150);

/// How many rows Page Down and Page Up move.
const PAGE_ROWS: isize = 20;

/// How far the arrows scroll the details panel.
const DETAILS_SCROLL_STEP: f32 = 48.;

/// What the browser asks its owner to do.
#[derive(Clone, Debug, PartialEq)]
pub enum BrowserEvent {
    /// Show the rows of `object` by running `sql`.
    OpenData {
        /// The table or view.
        object: Box<SchemaObject>,
        /// The query that reads it.
        sql: String,
    },
    /// Open the same saved connection on another database of the server, in a tab of its own.
    OpenDatabase {
        /// The database's name.
        database: String,
    },
}

/// `SELECT * FROM schema.name LIMIT …`, with the names quoted as needed.
pub fn data_preview_sql(schema: &str, name: &str, keywords: &Keywords) -> String {
    format!(
        "SELECT * FROM {} LIMIT {DATA_PREVIEW_LIMIT}",
        keywords.qualify(schema, name)
    )
}

/// A load in flight.
struct InFlight {
    id: u64,
    cancel: Arc<dyn Fn() + Send + Sync>,
    _task: Task<()>,
}

/// A connection's schema browser.
pub struct SchemaBrowser {
    profile: ProfileId,
    source: Rc<dyn SchemaSource>,
    tree: SchemaTree,
    keywords: Keywords,
    loads: HashMap<Container, InFlight>,
    /// The loads started to load everything for "go to object".
    search_loads: HashSet<Container>,
    searching: bool,
    next_load: u64,
    details: Option<DetailsState>,
    details_load: Option<InFlight>,
    focus: FocusHandle,
    details_focus: FocusHandle,
    list_scroll: UniformListScrollHandle,
    details_scroll: ScrollHandle,
    _keywords: Task<()>,
}

impl EventEmitter<BrowserEvent> for SchemaBrowser {}

impl SchemaBrowser {
    /// A browser of the connection of `profile`, loading from `source`. Starts loading the
    /// schemas at once.
    pub fn new(
        profile: ProfileId,
        source: Rc<dyn SchemaSource>,
        page_size: u32,
        cx: &mut Context<Self>,
    ) -> Self {
        let keywords = source.keywords();
        let keywords_task = cx.spawn(async move |this, cx| {
            // Without them, names are still quoted when they aren't plain lower case.
            if let Ok(keywords) = keywords.result.await {
                this.update(cx, |this, _| this.keywords = keywords).ok();
            }
        });
        let mut this = Self {
            profile,
            source,
            tree: SchemaTree::new(page_size),
            keywords: Keywords::default(),
            loads: HashMap::new(),
            search_loads: HashSet::new(),
            searching: false,
            next_load: 0,
            details: None,
            details_load: None,
            focus: cx.focus_handle(),
            details_focus: cx.focus_handle(),
            list_scroll: UniformListScrollHandle::new(),
            details_scroll: ScrollHandle::new(),
            _keywords: keywords_task,
        };
        let request = this.tree.start();
        this.run(request, cx);
        this
    }

    /// The saved connection this browser shows.
    pub fn profile(&self) -> &ProfileId {
        &self.profile
    }

    /// The tree's model.
    pub fn tree(&self) -> &SchemaTree {
        &self.tree
    }

    /// The details of the selected object, if one is selected.
    pub fn details(&self) -> Option<&DetailsState> {
        self.details.as_ref()
    }

    /// The keywords names are quoted for.
    pub fn keywords(&self) -> &Keywords {
        &self.keywords
    }

    /// The containers loading right now.
    pub fn loading(&self) -> Vec<Container> {
        self.loads.keys().copied().collect()
    }

    /// The focus handle of the details panel.
    pub fn details_focus_handle(&self) -> &FocusHandle {
        &self.details_focus
    }

    /// `object`'s name with its schema, quoted for SQL where needed.
    pub fn qualified_name(&self, object: &SchemaObject) -> String {
        let schema = self
            .tree
            .schema(object.schema())
            .map_or("", |schema| schema.id.name.as_str());
        self.keywords.qualify(schema, &object.id().name)
    }

    /// Starts `request`, cancelling a load of the same container that is still running.
    fn run(&mut self, request: LoadRequest, cx: &mut Context<Self>) {
        let LoadRequest { container, page } = request;
        if let Some(old) = self.loads.remove(&container) {
            (old.cancel)();
        }
        let id = self.next_load;
        self.next_load += 1;
        let (result, cancel) = match container {
            Container::Databases => {
                let load = self.source.databases();
                let result: std::pin::Pin<Box<dyn Future<Output = _> + Send>> =
                    Box::pin(async move { load.result.await.map(Loaded::Databases) });
                (result, load.cancel)
            }
            Container::Root => {
                let load = self.source.schemas(page);
                let result: std::pin::Pin<Box<dyn Future<Output = _> + Send>> =
                    Box::pin(async move { load.result.await.map(Loaded::Schemas) });
                (result, load.cancel)
            }
            Container::Folder(schema, kind) => {
                let load = self.source.objects(schema, kind, page);
                let result: std::pin::Pin<Box<dyn Future<Output = _> + Send>> =
                    Box::pin(async move { load.result.await.map(Loaded::Objects) });
                (result, load.cancel)
            }
        };
        let task = cx.spawn(async move |this, cx| {
            let result = result.await;
            this.update(cx, |this, cx| this.finished(container, id, result, cx))
                .ok();
        });
        self.loads.insert(
            container,
            InFlight {
                id,
                cancel,
                _task: task,
            },
        );
    }

    fn finished(
        &mut self,
        container: Container,
        id: u64,
        result: Result<Loaded, QueryError>,
        cx: &mut Context<Self>,
    ) {
        if self.loads.get(&container).is_none_or(|load| load.id != id) {
            return;
        }
        self.loads.remove(&container);
        let from_search = self.search_loads.remove(&container);
        match result {
            Err(QueryError::Canceled) => {
                self.tree.cancel(container);
            }
            result => {
                let result = result.map_err(|err| failure_message(&err, cx).to_string());
                self.tree.finish(container, result);
            }
        }
        if from_search && self.searching {
            self.continue_search(cx);
        }
        self.after_change(cx);
    }

    fn cancel(&mut self, container: Container) {
        if let Some(load) = self.loads.remove(&container) {
            (load.cancel)();
        }
        self.search_loads.remove(&container);
    }

    /// Starts loading every object of the user's schemas, for "go to object", until
    /// [`SchemaBrowser::stop_search`].
    pub fn start_search(&mut self, cx: &mut Context<Self>) {
        self.searching = true;
        self.continue_search(cx);
    }

    /// Stops loading for "go to object": what is still loading for it is cancelled.
    pub fn stop_search(&mut self, cx: &mut Context<Self>) {
        self.searching = false;
        for container in std::mem::take(&mut self.search_loads) {
            if let Some(load) = self.loads.remove(&container) {
                (load.cancel)();
            }
            self.tree.cancel(container);
        }
        cx.notify();
    }

    fn continue_search(&mut self, cx: &mut Context<Self>) {
        for request in self.tree.load_everything() {
            self.search_loads.insert(request.container);
            self.run(request, cx);
        }
    }

    /// Called after every change to the tree: keeps the selected row in view and the details
    /// panel on the selected object.
    fn after_change(&mut self, cx: &mut Context<Self>) {
        if let Some(index) = self.tree.selected_index() {
            self.list_scroll
                .scroll_to_item(index, ScrollStrategy::Nearest);
        }
        let selected = self.tree.selected_object().cloned();
        let shown = self.details.as_ref().map(DetailsState::object);
        let same =
            |a: &SchemaObject, b: &SchemaObject| a.kind() == b.kind() && a.id().oid == b.id().oid;
        match (selected, shown) {
            (Some(selected), Some(shown)) if same(&selected, shown) => {}
            (Some(selected), _) => self.load_details(selected, DETAILS_DELAY, cx),
            (None, _) => {
                self.cancel_details();
                self.details = None;
            }
        }
        cx.notify();
    }

    fn cancel_details(&mut self) {
        if let Some(load) = self.details_load.take() {
            (load.cancel)();
        }
    }

    /// Loads the details of `object` after `delay`.
    fn load_details(&mut self, object: SchemaObject, delay: Duration, cx: &mut Context<Self>) {
        self.cancel_details();
        self.details = Some(DetailsState::Loading(object.clone()));
        self.details_scroll
            .set_offset(gpui_kit::point(px(0.), px(0.)));
        let id = self.next_load;
        self.next_load += 1;
        let source = self.source.clone();
        let task = cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            // Until now there was nothing to cancel: dropping this task stopped the wait.
            let Ok(load) = this.update(cx, |this, _| {
                let load = details::load(source.as_ref(), object);
                if let Some(in_flight) = this.details_load.as_mut().filter(|l| l.id == id) {
                    in_flight.cancel = load.cancel.clone();
                }
                load
            }) else {
                return;
            };
            let result = load.result.await;
            this.update(cx, |this, cx| {
                if this.details_load.as_ref().is_none_or(|load| load.id != id) {
                    return;
                }
                this.details_load = None;
                let object = this.details.as_ref().map(|d| d.object().clone());
                this.details = match (result, object) {
                    (Ok(details), _) => Some(DetailsState::Loaded(Box::new(details))),
                    (Err(QueryError::Canceled), _) | (Err(_), None) => None,
                    (Err(err), Some(object)) => Some(DetailsState::Failed(
                        object,
                        failure_message(&err, cx).to_string(),
                    )),
                };
                cx.notify();
            })
            .ok();
        });
        self.details_load = Some(InFlight {
            id,
            cancel: Arc::new(|| {}),
            _task: task,
        });
    }

    /// Shows the object `oid` of `kind`, if it is loaded: clears the filter, expands its
    /// schema and folder, selects it and focuses the tree.
    pub fn reveal(
        &mut self,
        kind: SchemaObjectKind,
        oid: sextant_core::schema::Oid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let revealed = self.tree.reveal(kind, oid);
        if revealed {
            self.focus.focus(window, cx);
            self.after_change(cx);
        }
        revealed
    }

    /// Selects the row at `index`, as a click does.
    pub fn select_row(&mut self, index: usize, cx: &mut Context<Self>) {
        self.tree.select_index(index);
        self.after_change(cx);
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.tree.move_selection(delta);
        self.after_change(cx);
    }

    fn expand(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.tree.move_right() {
            self.run(request, cx);
        }
        self.after_change(cx);
    }

    fn collapse(&mut self, cx: &mut Context<Self>) {
        if let Some(container) = self.tree.move_left() {
            self.cancel(container);
        }
        self.after_change(cx);
    }

    /// Does what Enter does on the selected row: opens an object's data or a database,
    /// expands or collapses a schema or folder, loads the next page, or tries a failed load
    /// again.
    pub fn activate(&mut self, cx: &mut Context<Self>) {
        let Some(selected) = self.tree.selected() else {
            return;
        };
        match selected {
            RowKey::Node(NodeId::Object(..)) => self.open_data(cx),
            RowKey::Node(NodeId::Database(_)) => self.open_database(cx),
            RowKey::Node(node) => self.toggle(node, cx),
            RowKey::LoadMore(container) | RowKey::Loading(container) => {
                if let Some(request) = self.tree.load_more(container) {
                    self.run(request, cx);
                }
            }
            RowKey::Failed(container) => {
                let request = self.tree.reload(container);
                self.run(request, cx);
            }
        }
        self.after_change(cx);
    }

    fn toggle(&mut self, node: NodeId, cx: &mut Context<Self>) {
        match self.tree.toggle(node) {
            super::Toggled::Expanded(Some(request)) => self.run(request, cx),
            super::Toggled::Collapsed(Some(container)) => self.cancel(container),
            _ => {}
        }
    }

    /// Asks the owner to show the selected table's or view's rows.
    pub fn open_data(&mut self, cx: &mut Context<Self>) {
        let Some(object) = self
            .tree
            .selected_object()
            .filter(|o| o.has_rows())
            .cloned()
        else {
            return;
        };
        let schema = self
            .tree
            .schema(object.schema())
            .map(|schema| schema.id.name.clone())
            .unwrap_or_default();
        let sql = data_preview_sql(&schema, &object.id().name, &self.keywords);
        cx.emit(BrowserEvent::OpenData {
            object: Box::new(object),
            sql,
        });
    }

    /// Asks the owner to open the selected database in a tab of its own. The database the
    /// connection is open on is here already: nothing happens.
    pub fn open_database(&mut self, cx: &mut Context<Self>) {
        let Some(database) = self
            .tree
            .selected_database()
            .filter(|database| !database.is_current)
        else {
            return;
        };
        let database = database.id.name.clone();
        cx.emit(BrowserEvent::OpenDatabase { database });
    }

    /// Shows the server's databases: expands their folder, loading it if needed, selects it
    /// and focuses the tree, so the arrows and Enter open one.
    pub fn show_databases(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tree.set_filter("");
        if let Some(request) = self.tree.expand(NodeId::Databases) {
            self.run(request, cx);
        }
        self.tree.select(Some(RowKey::Node(NodeId::Databases)));
        self.focus.focus(window, cx);
        self.after_change(cx);
    }

    /// Loads the selected item again: an object's folder (and its details), a folder, the
    /// databases, or a schema's folders and the list of schemas. Without a selection, the
    /// schemas.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let targets = match self.tree.selected() {
            Some(RowKey::Node(node)) => self.tree.refresh_targets(node),
            Some(
                RowKey::Loading(container)
                | RowKey::Failed(container)
                | RowKey::LoadMore(container),
            ) => vec![container],
            None => vec![Container::Root],
        };
        for container in targets {
            let request = self.tree.reload(container);
            self.run(request, cx);
        }
        if let Some(object) = self.tree.selected_object().cloned() {
            self.load_details(object, Duration::ZERO, cx);
        }
        self.after_change(cx);
    }

    /// The text "copy name" copies for the selected row.
    pub fn selected_name(&self, qualified: bool) -> Option<String> {
        match self.tree.selected()? {
            RowKey::Node(NodeId::Database(oid)) => Some(
                self.keywords
                    .quote(&self.tree.database(oid)?.id.name)
                    .into_owned(),
            ),
            RowKey::Node(NodeId::Schema(oid)) => Some(
                self.keywords
                    .quote(&self.tree.schema(oid)?.id.name)
                    .into_owned(),
            ),
            RowKey::Node(NodeId::Object(..)) => {
                let object = self.tree.selected_object()?;
                Some(if qualified {
                    self.qualified_name(object)
                } else {
                    self.keywords.quote(&object.id().name).into_owned()
                })
            }
            _ => None,
        }
    }

    fn copy_name(&mut self, qualified: bool, cx: &mut Context<Self>) {
        if let Some(name) = self.selected_name(qualified) {
            cx.write_to_clipboard(ClipboardItem::new_string(name));
        }
    }

    fn copy_ddl(&mut self, cx: &mut Context<Self>) {
        if let Some(DetailsState::Loaded(details)) = &self.details
            && let Some(ddl) = details.ddl_text()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(ddl.to_owned()));
        }
    }

    /// Sets the filter, as typing does.
    pub fn set_filter(&mut self, filter: &str, cx: &mut Context<Self>) {
        self.tree.set_filter(filter);
        self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.after_change(cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if modifiers.control || modifiers.platform || modifiers.alt || modifiers.function {
            return;
        }
        let Some(typed) = keystroke.key_char.as_deref() else {
            return;
        };
        if typed.chars().any(char::is_control) || typed.is_empty() {
            return;
        }
        let filter = format!("{}{typed}", self.tree.filter());
        self.set_filter(&filter, cx);
        cx.stop_propagation();
    }

    fn scroll_details(&mut self, down: bool, cx: &mut Context<Self>) {
        let offset = self.details_scroll.offset();
        let max = self.details_scroll.max_offset();
        let step = if down {
            -DETAILS_SCROLL_STEP
        } else {
            DETAILS_SCROLL_STEP
        };
        // Offsets grow negative as the content moves up.
        let y = (f32::from(offset.y) + step).clamp(-f32::from(max.y), 0.);
        self.details_scroll
            .set_offset(gpui_kit::point(offset.x, px(y)));
        cx.notify();
    }
}

impl Drop for SchemaBrowser {
    fn drop(&mut self) {
        // Dropping an operation doesn't stop it on the server: cancel what is still running.
        for load in self.loads.values() {
            (load.cancel)();
        }
        if let Some(load) = &self.details_load {
            (load.cancel)();
        }
    }
}

impl Focusable for SchemaBrowser {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A failed load described for the user.
fn failure_message(err: &QueryError, cx: &App) -> SharedString {
    match err {
        QueryError::Server(server) => SharedString::from(server.message.clone()),
        QueryError::ConnectionLost => t!(cx, "schema-load-connection-lost"),
        other => SharedString::from(other.to_string()),
    }
}

/// The folder label of a kind of object.
pub(crate) fn kind_name(kind: SchemaObjectKind, cx: &App) -> SharedString {
    match kind {
        SchemaObjectKind::Table => t!(cx, "schema-kind-tables"),
        SchemaObjectKind::View => t!(cx, "schema-kind-views"),
        SchemaObjectKind::MaterializedView => t!(cx, "schema-kind-materialized-views"),
        SchemaObjectKind::Sequence => t!(cx, "schema-kind-sequences"),
        SchemaObjectKind::Function => t!(cx, "schema-kind-functions"),
        SchemaObjectKind::Type => t!(cx, "schema-kind-types"),
    }
}

/// What kind of object `object` is, in a word or two, such as "partitioned table".
pub(crate) fn object_kind_label(object: &SchemaObject, cx: &App) -> SharedString {
    match object {
        SchemaObject::Table(table) => match (table.kind, table.is_partition) {
            (_, true) => t!(cx, "schema-object-partition"),
            (TableKind::Partitioned, false) => t!(cx, "schema-object-partitioned-table"),
            (TableKind::Foreign, false) => t!(cx, "schema-object-foreign-table"),
            (TableKind::Ordinary, false) => t!(cx, "schema-object-table"),
        },
        SchemaObject::View(_) => t!(cx, "schema-object-view"),
        SchemaObject::MaterializedView(_) => t!(cx, "schema-object-materialized-view"),
        SchemaObject::Sequence(_) => t!(cx, "schema-object-sequence"),
        SchemaObject::Function(function) => match function.kind {
            FunctionKind::Function => t!(cx, "schema-object-function"),
            FunctionKind::Procedure => t!(cx, "schema-object-procedure"),
            FunctionKind::Aggregate => t!(cx, "schema-object-aggregate"),
            FunctionKind::Window => t!(cx, "schema-object-window-function"),
        },
        SchemaObject::Type(DataType { kind, .. }) => match kind {
            TypeKind::Base => t!(cx, "schema-object-base-type"),
            TypeKind::Composite { .. } => t!(cx, "schema-object-composite-type"),
            TypeKind::Domain(_) => t!(cx, "schema-object-domain"),
            TypeKind::Enum { .. } => t!(cx, "schema-object-enum"),
            TypeKind::Range { .. } => t!(cx, "schema-object-range-type"),
            TypeKind::Pseudo => t!(cx, "schema-object-pseudo-type"),
        },
    }
}

/// The text of an object's row: its name, and a function's arguments.
pub(crate) fn object_label(object: &SchemaObject) -> String {
    match object {
        SchemaObject::Function(function) => {
            format!("{}({})", function.id.name, function.arguments)
        }
        other => other.id().name.clone(),
    }
}

/// The byte ranges of `text` that contain `filter`, ignoring case.
fn filter_ranges(text: &str, filter: &str) -> Vec<Range<usize>> {
    if filter.is_empty() {
        return Vec::new();
    }
    let lower = text.to_lowercase();
    let filter = filter.to_lowercase();
    // Lower-casing can change byte lengths; only highlight when it doesn't.
    if lower.len() != text.len() {
        return Vec::new();
    }
    lower
        .match_indices(&filter)
        .map(|(start, found)| start..start + found.len())
        .collect()
}

impl SchemaBrowser {
    fn row_text(&self, key: RowKey, cx: &App) -> (SharedString, Option<SharedString>) {
        match key {
            RowKey::Node(NodeId::Databases) => {
                let container = Container::Databases;
                let count = match self.tree.state(container) {
                    LoadState::Loaded => Some(t!(
                        cx,
                        "schema-folder-count",
                        count = self.tree.databases().len()
                    )),
                    _ => None,
                };
                (t!(cx, "schema-kind-databases"), count)
            }
            RowKey::Node(NodeId::Database(oid)) => {
                let Some(database) = self.tree.database(oid) else {
                    return (SharedString::default(), None);
                };
                let note = database
                    .is_current
                    .then(|| t!(cx, "schema-database-current"));
                (SharedString::from(database.id.name.clone()), note)
            }
            RowKey::Node(NodeId::Schema(oid)) => (
                self.tree
                    .schema(oid)
                    .map(|s| SharedString::from(s.id.name.clone()))
                    .unwrap_or_default(),
                None,
            ),
            RowKey::Node(NodeId::Folder(schema, kind)) => {
                let container = Container::Folder(schema, kind);
                let loaded = self.tree.objects(schema, kind).len();
                let count = match self.tree.state(container) {
                    LoadState::NotLoaded => None,
                    LoadState::Loading | LoadState::Failed(_) if loaded == 0 => None,
                    _ => Some(if self.tree.has_more(container) {
                        t!(cx, "schema-folder-count-more", count = loaded)
                    } else {
                        t!(cx, "schema-folder-count", count = loaded)
                    }),
                };
                (kind_name(kind, cx), count)
            }
            RowKey::Node(NodeId::Object(kind, oid)) => {
                let Some(object) = self.tree.object(kind, oid) else {
                    return (SharedString::default(), None);
                };
                let note = match object {
                    SchemaObject::Table(table) if table.is_partition => {
                        Some(t!(cx, "schema-object-partition"))
                    }
                    SchemaObject::Table(table) if table.kind == TableKind::Partitioned => {
                        Some(t!(cx, "schema-object-partitioned-table"))
                    }
                    SchemaObject::Table(table) if table.kind == TableKind::Foreign => {
                        Some(t!(cx, "schema-object-foreign-table"))
                    }
                    SchemaObject::MaterializedView(view) if !view.is_populated => {
                        Some(t!(cx, "schema-object-not-populated"))
                    }
                    _ => None,
                };
                (SharedString::from(object_label(object)), note)
            }
            RowKey::Loading(_) => (t!(cx, "schema-loading"), None),
            RowKey::Failed(container) => {
                let message = match self.tree.state(container) {
                    LoadState::Failed(message) => message.clone(),
                    _ => String::new(),
                };
                (t!(cx, "schema-load-failed", message = message), None)
            }
            RowKey::LoadMore(_) => (t!(cx, "schema-load-more"), None),
        }
    }

    fn render_row(
        &self,
        index: usize,
        tree_focused: bool,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tokens = *cx.tokens();
        let Some(row) = self.tree.rows().get(index).copied() else {
            return div().into_any_element();
        };
        let selected = self.tree.selected_index() == Some(index);
        let (text, note) = self.row_text(row.key, cx);
        let chevron = match row.key {
            RowKey::Node(node @ (NodeId::Databases | NodeId::Schema(_) | NodeId::Folder(..))) => {
                Some(if self.tree.is_expanded(node) {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
            }
            _ => None,
        };
        let status = matches!(
            row.key,
            RowKey::Loading(_) | RowKey::Failed(_) | RowKey::LoadMore(_)
        );
        let color = match row.key {
            RowKey::Failed(_) => tokens.status_danger,
            RowKey::Node(NodeId::Schema(oid))
                if self.tree.schema(oid).is_some_and(|s| s.is_system) =>
            {
                tokens.text_muted
            }
            _ if status => tokens.text_muted,
            _ => tokens.text_primary,
        };
        let emphasis = HighlightStyle {
            color: Some(tokens.accent.into()),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..HighlightStyle::default()
        };
        let highlights = match row.key {
            RowKey::Node(NodeId::Object(..) | NodeId::Database(_)) => {
                filter_ranges(&text, self.tree.filter())
            }
            _ => Vec::new(),
        };
        let label = StyledText::new(text.clone())
            .with_highlights(highlights.into_iter().map(|range| (range, emphasis)));
        let mut accessible = text.to_string();
        if let Some(note) = &note {
            accessible = format!("{accessible}, {note}");
        }
        let indent = scale::SPACE_LG * (row.depth as f32);
        h_flex()
            .id(ElementId::NamedInteger("schema-row".into(), index as u64))
            .role(Role::TreeItem)
            .aria_label(accessible)
            .test_support()
            .w_full()
            .h(scale::SIZE_ROW)
            .pl(indent + scale::SPACE_XS)
            .pr(scale::SPACE_SM)
            .gap(scale::SPACE_XS)
            .rounded(scale::RADIUS_SM)
            .text_color(color)
            .when(selected, |row| {
                row.bg(if tree_focused {
                    tokens.state_selected
                } else {
                    tokens.state_hover
                })
            })
            .hover(|row| row.bg(tokens.state_hover))
            .child(
                div()
                    .flex_none()
                    .w(scale::SIZE_ICON)
                    .children(chevron.map(|icon| Icon::new(icon).xsmall())),
            )
            .when(matches!(row.key, RowKey::Loading(_)), |row| {
                row.child(Icon::new(IconName::LoaderCircle).xsmall())
            })
            .child(div().flex_1().min_w_0().truncate().child(label))
            .children(note.map(|note| {
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(tokens.text_muted)
                    .child(note)
            }))
            .on_click(
                cx.listener(move |this, event: &gpui_kit::ClickEvent, window, cx| {
                    this.focus.focus(window, cx);
                    this.select_row(index, cx);
                    let toggles = matches!(
                        this.tree.rows().get(index).map(|row| row.key),
                        Some(RowKey::Node(
                            NodeId::Databases | NodeId::Schema(_) | NodeId::Folder(..)
                        )) | Some(RowKey::LoadMore(_) | RowKey::Failed(_))
                    );
                    if event.click_count() > 1 || toggles {
                        this.activate(cx);
                    }
                }),
            )
            .into_any_element()
    }

    fn render_tree(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let count = self.tree.rows().len();
        let filter = self.tree.filter().to_owned();
        let empty = (count == 0).then(|| {
            let message = if filter.is_empty() {
                t!(cx, "schema-empty")
            } else {
                t!(cx, "schema-filter-no-match", filter = filter.clone())
            };
            div()
                .id("schema-tree-empty")
                .role(Role::Status)
                .aria_label(message.clone())
                .test_support()
                .p(scale::SPACE_MD)
                .text_color(tokens.text_muted)
                .child(message)
        });
        let filter_bar = (!filter.is_empty()).then(|| {
            let message = t!(cx, "schema-filter", filter = filter.clone());
            h_flex()
                .id("schema-filter")
                .role(Role::Status)
                .aria_label(message.clone())
                .test_support()
                .flex_none()
                .gap(scale::SPACE_XS)
                .px(scale::SPACE_SM)
                .h(scale::SIZE_ROW)
                .border_b(scale::SIZE_BORDER)
                .border_color(tokens.border_subtle)
                .text_color(tokens.text_muted)
                .child(Icon::new(IconName::Search).xsmall())
                .child(div().flex_1().truncate().child(message))
        });
        let list = uniform_list(
            "schema-tree-rows",
            count,
            cx.processor(|this, range: Range<usize>, window, cx| {
                let focused = this.focus.contains_focused(window, cx);
                range
                    .map(|index| this.render_row(index, focused, cx))
                    .collect()
            }),
        )
        .track_scroll(&self.list_scroll)
        .flex_1()
        .min_h_0()
        .p(scale::SPACE_XXS);
        v_flex()
            .id("schema-tree")
            .key_context(TREE_CONTEXT)
            .track_focus(&self.focus)
            .role(Role::Tree)
            .aria_label(t!(cx, "schema-tree-label"))
            .test_support()
            .size_full()
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_selection(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.move_selection(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| {
                this.tree.select_first();
                this.after_change(cx)
            }))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| {
                this.tree.select_last();
                this.after_change(cx)
            }))
            .on_action(
                cx.listener(|this, _: &SelectPageDown, _, cx| this.move_selection(PAGE_ROWS, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectPageUp, _, cx| this.move_selection(-PAGE_ROWS, cx)),
            )
            .on_action(cx.listener(|this, _: &Expand, _, cx| this.expand(cx)))
            .on_action(cx.listener(|this, _: &Collapse, _, cx| this.collapse(cx)))
            .on_action(cx.listener(|this, _: &Activate, _, cx| this.activate(cx)))
            .on_action(cx.listener(|this, _: &ClearFilter, _, cx| {
                if this.tree.filtering() {
                    this.set_filter("", cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &DeleteFilterCharacter, _, cx| {
                let mut filter = this.tree.filter().to_owned();
                if filter.pop().is_some() {
                    this.set_filter(&filter, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &FocusDetails, window, cx| {
                this.details_focus.focus(window, cx);
                cx.notify();
            }))
            .children(filter_bar)
            .children(empty)
            .child(list)
    }
}

impl Render for SchemaBrowser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let details_focused = self.details_focus.contains_focused(window, cx);
        h_flex()
            .id("schema-browser")
            .key_context(BROWSER_CONTEXT)
            .size_full()
            .on_action(cx.listener(|this, _: &OpenData, _, cx| this.open_data(cx)))
            .on_action(cx.listener(|this, _: &CopyName, _, cx| this.copy_name(false, cx)))
            .on_action(cx.listener(|this, _: &InputCopy, _, cx| this.copy_name(false, cx)))
            .on_action(cx.listener(|this, _: &CopyQualifiedName, _, cx| this.copy_name(true, cx)))
            .on_action(cx.listener(|this, _: &CopyDdl, _, cx| this.copy_ddl(cx)))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.refresh(cx)))
            .child(
                div()
                    .flex_none()
                    .w(scale::SIZE_SCHEMA_TREE)
                    .h_full()
                    .border_r(scale::SIZE_BORDER)
                    .border_color(tokens.border_subtle)
                    .child(self.render_tree(cx)),
            )
            .child(self.render_details(details_focused, cx))
    }
}

impl SchemaBrowser {
    fn render_details(&self, focused: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let content: gpui_kit::AnyElement = match &self.details {
            None => muted(t!(cx, "schema-details-none"), &tokens).into_any_element(),
            Some(DetailsState::Loading(object)) => v_flex()
                .gap(scale::SPACE_MD)
                .child(self.details_header(object, cx))
                .child(
                    div()
                        .id("schema-details-loading")
                        .role(Role::Status)
                        .aria_label(t!(cx, "schema-loading"))
                        .test_support()
                        .text_color(tokens.text_muted)
                        .child(t!(cx, "schema-loading")),
                )
                .into_any_element(),
            Some(DetailsState::Failed(object, message)) => {
                let text = t!(cx, "schema-load-failed", message = message.clone());
                v_flex()
                    .gap(scale::SPACE_MD)
                    .child(self.details_header(object, cx))
                    .child(
                        div()
                            .id("schema-details-failed")
                            .role(Role::Alert)
                            .aria_label(text.clone())
                            .test_support()
                            .text_color(tokens.status_danger)
                            .child(text),
                    )
                    .into_any_element()
            }
            Some(DetailsState::Loaded(details)) => {
                self.render_loaded(details, cx).into_any_element()
            }
        };
        div()
            .id("schema-details")
            .key_context(DETAILS_CONTEXT)
            .track_focus(&self.details_focus)
            .role(Role::Region)
            .aria_label(t!(cx, "schema-details-label"))
            .test_support()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.details_scroll)
            .p(scale::SPACE_LG)
            .when(focused, |panel| {
                panel
                    .border(scale::SIZE_BORDER)
                    .border_color(tokens.border_focus)
            })
            .on_action(cx.listener(|this, _: &FocusTree, window, cx| {
                this.focus.focus(window, cx);
                cx.notify();
            }))
            .on_action(
                cx.listener(|this, _: &ScrollDetailsDown, _, cx| this.scroll_details(true, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ScrollDetailsUp, _, cx| this.scroll_details(false, cx)),
            )
            .child(content)
    }

    fn details_header(&self, object: &SchemaObject, cx: &App) -> impl IntoElement + use<> {
        let tokens = *cx.tokens();
        let name = self.qualified_name(object);
        v_flex()
            .gap(scale::SPACE_XXS)
            .child(
                div()
                    .text_xs()
                    .text_color(tokens.text_muted)
                    .child(object_kind_label(object, cx)),
            )
            .child(
                div()
                    .id("schema-details-name")
                    .role(Role::Heading)
                    .aria_label(name.clone())
                    .test_support()
                    .text_color(tokens.text_primary)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name),
            )
            .children(object.comment().map(|comment| {
                div()
                    .text_color(tokens.text_muted)
                    .child(comment.to_owned())
            }))
    }

    fn render_loaded(&self, details: &Details, cx: &App) -> impl IntoElement + use<> {
        let tokens = *cx.tokens();
        let mono = cx.theme().mono_font_family.clone();
        let mut sections: Vec<gpui_kit::AnyElement> = Vec::new();
        sections.push(self.details_header(&details.object, cx).into_any_element());
        sections.extend(object_summary(&details.object, cx).map(|lines| {
            section(
                "schema-details-summary",
                t!(cx, "schema-details-summary"),
                lines,
                &tokens,
            )
            .into_any_element()
        }));
        if !details.columns.is_empty() {
            let pk: HashSet<&str> = details
                .primary_key()
                .map(|pk| pk.columns.iter().map(String::as_str).collect())
                .unwrap_or_default();
            let lines = details.columns.iter().map(|column| {
                let mut parts = vec![column.data_type.clone()];
                if !column.nullable {
                    parts.push(t!(cx, "schema-column-not-null").to_string());
                }
                if let Some(default) = &column.default {
                    parts.push(
                        t!(cx, "schema-column-default", default = default.clone()).to_string(),
                    );
                }
                if let Some(generated) = &column.generated {
                    parts.push(
                        t!(
                            cx,
                            "schema-column-generated",
                            expression = generated.expression.clone()
                        )
                        .to_string(),
                    );
                }
                if column.identity.is_some() {
                    parts.push(t!(cx, "schema-column-identity").to_string());
                }
                let key = if pk.contains(column.name.as_str()) {
                    Some(t!(cx, "schema-column-primary-key"))
                } else {
                    None
                };
                detail_line(column.name.clone(), parts.join(" · "), key, &tokens)
            });
            sections.push(
                section(
                    "schema-details-columns",
                    t!(cx, "schema-details-columns"),
                    lines.collect(),
                    &tokens,
                )
                .into_any_element(),
            );
        }
        let keys: Vec<_> = details
            .primary_key()
            .into_iter()
            .chain(details.foreign_keys())
            .chain(details.other_constraints())
            .map(|constraint| {
                let mut definition = constraint.definition.clone();
                if !constraint.validated {
                    definition.push_str(" · ");
                    definition.push_str(&t!(cx, "schema-constraint-not-validated"));
                }
                let kind = match constraint.kind {
                    ConstraintKind::PrimaryKey => t!(cx, "schema-constraint-primary-key"),
                    ConstraintKind::ForeignKey => t!(cx, "schema-constraint-foreign-key"),
                    ConstraintKind::Unique => t!(cx, "schema-constraint-unique"),
                    ConstraintKind::Check => t!(cx, "schema-constraint-check"),
                    ConstraintKind::Exclusion => t!(cx, "schema-constraint-exclusion"),
                };
                detail_line(constraint.id.name.clone(), definition, Some(kind), &tokens)
            })
            .collect();
        if !keys.is_empty() {
            sections.push(
                section(
                    "schema-details-keys",
                    t!(cx, "schema-details-keys"),
                    keys,
                    &tokens,
                )
                .into_any_element(),
            );
        }
        if !details.indexes.is_empty() {
            let lines = details
                .indexes
                .iter()
                .map(|index| {
                    let mut text = format!("{} ({})", index.method, index.key_columns.join(", "));
                    if !index.included_columns.is_empty() {
                        text = format!("{text} INCLUDE ({})", index.included_columns.join(", "));
                    }
                    if let Some(predicate) = &index.predicate {
                        text = format!("{text} WHERE {predicate}");
                    }
                    let tag = if index.is_primary {
                        Some(t!(cx, "schema-constraint-primary-key"))
                    } else if index.is_unique {
                        Some(t!(cx, "schema-constraint-unique"))
                    } else {
                        None
                    };
                    detail_line(index.id.name.clone(), text, tag, &tokens)
                })
                .collect();
            sections.push(
                section(
                    "schema-details-indexes",
                    t!(cx, "schema-details-indexes"),
                    lines,
                    &tokens,
                )
                .into_any_element(),
            );
        }
        let ddl: Option<gpui_kit::AnyElement> = match &details.ddl {
            Some(Ddl::Sql(sql)) => Some(
                div()
                    .id("schema-details-ddl-text")
                    .role(Role::Document)
                    .aria_label(SharedString::from(sql.clone()))
                    .test_support()
                    .p(scale::SPACE_SM)
                    .rounded(scale::RADIUS_SM)
                    .bg(tokens.surface_raised)
                    .font_family(mono)
                    .text_size(scale::TEXT_UI)
                    .whitespace_normal()
                    .children(sql.lines().map(|line| {
                        div()
                            .min_h(scale::SIZE_ROW / 2.)
                            .child(SharedString::from(line.to_owned()))
                    }))
                    .into_any_element(),
            ),
            Some(Ddl::Unsupported(reason)) => {
                Some(muted(unsupported_ddl(*reason, cx), &tokens).into_any_element())
            }
            None if matches!(
                details.object,
                SchemaObject::Function(_) | SchemaObject::Type(_)
            ) =>
            {
                Some(muted(t!(cx, "schema-ddl-not-for-kind"), &tokens).into_any_element())
            }
            None => None,
        };
        if let Some(ddl) = ddl {
            sections.push(
                v_flex()
                    .id("schema-details-ddl")
                    .role(Role::Group)
                    .aria_label(t!(cx, "schema-details-ddl"))
                    .test_support()
                    .gap(scale::SPACE_XS)
                    .child(section_title(t!(cx, "schema-details-ddl"), &tokens))
                    .child(ddl)
                    .into_any_element(),
            );
        }
        v_flex().gap(scale::SPACE_LG).children(sections)
    }
}

/// Facts about an object that the columns and DDL don't show: a function's signature, a
/// type's values, a table's estimated size.
fn object_summary(object: &SchemaObject, cx: &App) -> Option<Vec<gpui_kit::AnyElement>> {
    let tokens = *cx.tokens();
    let line = |label: SharedString, value: String| {
        detail_line(label.to_string(), value, None, &tokens).into_any_element()
    };
    let lines = match object {
        SchemaObject::Table(table) => {
            let rows = table.estimated_rows?;
            vec![line(
                t!(cx, "schema-summary-rows"),
                t!(cx, "schema-summary-rows-value", rows = rows.round()).to_string(),
            )]
        }
        SchemaObject::Function(function) => {
            let mut lines = vec![line(
                t!(cx, "schema-summary-arguments"),
                function.arguments.clone(),
            )];
            if let Some(result) = &function.result {
                lines.push(line(t!(cx, "schema-summary-returns"), result.clone()));
            }
            lines.push(line(
                t!(cx, "schema-summary-language"),
                function.language.clone(),
            ));
            lines
        }
        SchemaObject::Type(ty) => match &ty.kind {
            TypeKind::Enum { labels } => {
                vec![line(t!(cx, "schema-summary-values"), labels.join(", "))]
            }
            TypeKind::Domain(domain) => {
                let mut lines = vec![line(
                    t!(cx, "schema-summary-base-type"),
                    domain.base_type.clone(),
                )];
                lines.extend(
                    domain
                        .checks
                        .iter()
                        .map(|check| line(t!(cx, "schema-constraint-check"), check.clone())),
                );
                lines
            }
            TypeKind::Range { subtype } => {
                vec![line(t!(cx, "schema-summary-subtype"), subtype.clone())]
            }
            _ => return None,
        },
        SchemaObject::Sequence(sequence) => vec![line(
            t!(cx, "schema-summary-data-type"),
            sequence.data_type.clone(),
        )],
        SchemaObject::View(_) | SchemaObject::MaterializedView(_) => return None,
    };
    Some(lines)
}

fn unsupported_ddl(reason: Unsupported, cx: &App) -> SharedString {
    match reason {
        Unsupported::PartitionedTable => t!(cx, "schema-ddl-unsupported-partitioned"),
        Unsupported::Partition => t!(cx, "schema-ddl-unsupported-partition"),
        Unsupported::ForeignTable => t!(cx, "schema-ddl-unsupported-foreign"),
        Unsupported::InheritingTable => t!(cx, "schema-ddl-unsupported-inheriting"),
        Unsupported::TypedTable => t!(cx, "schema-ddl-unsupported-typed"),
        _ => t!(cx, "schema-ddl-not-for-kind"),
    }
}

fn muted(text: SharedString, tokens: &crate::theme::Tokens) -> gpui_kit::Div {
    div().text_color(tokens.text_muted).child(text)
}

fn section_title(title: SharedString, tokens: &crate::theme::Tokens) -> gpui_kit::Div {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(tokens.text_muted)
        .child(title)
}

fn section(
    id: &'static str,
    title: SharedString,
    lines: Vec<gpui_kit::AnyElement>,
    tokens: &crate::theme::Tokens,
) -> gpui_kit::AnyElement {
    v_flex()
        .id(id)
        .role(Role::Group)
        .aria_label(title.clone())
        .test_support()
        .gap(scale::SPACE_XXS)
        .child(section_title(title, tokens))
        .children(lines)
        .into_any_element()
}

fn detail_line(
    name: String,
    value: String,
    tag: Option<SharedString>,
    tokens: &crate::theme::Tokens,
) -> gpui_kit::AnyElement {
    h_flex()
        .gap(scale::SPACE_SM)
        .items_start()
        .child(
            div()
                .flex_none()
                .w(scale::SIZE_DETAILS_NAME)
                .truncate()
                .text_color(tokens.text_primary)
                .child(name),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(tokens.text_primary)
                .child(value),
        )
        .children(tag.map(|tag| {
            div()
                .flex_none()
                .text_xs()
                .text_color(tokens.text_muted)
                .child(tag)
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_ranges_find_every_match_ignoring_case() {
        assert_eq!(filter_ranges("Orders_order", "ORD"), [0..3, 7..10]);
        assert!(filter_ranges("orders", "").is_empty());
        assert!(
            filter_ranges("İx", "x").is_empty(),
            "lower case changes the length"
        );
    }

    #[test]
    fn data_preview_quotes_names() {
        let keywords = Keywords::new(["select"]);
        assert_eq!(
            data_preview_sql("Shop", "select", &keywords),
            "SELECT * FROM \"Shop\".\"select\" LIMIT 1000"
        );
    }
}
