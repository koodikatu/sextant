//! One schema model per saved connection, shared by everything that shows the schema: the
//! schema browser, "go to object" and autocompletion.
//!
//! A [`SchemaModel`] holds what has been loaded of a connection's database, as a [`Catalog`]
//! of lists that load a page at a time, and the [`SchemaIndex`] completion suggests from, kept
//! in step with it. Everything loads on the connection's metadata session, never the user's
//! (ADR 0011), and everything one feature loaded serves the others: the catalog is read once
//! per connection, not once per feature.
//!
//! - The schema browser loads lazily, a page at a time: the schemas when it opens, a folder
//!   when it is expanded, and the server's databases when their folder is expanded.
//! - Once an editor completes on the connection, the model also loads what completion needs:
//!   the search path, every schema, and every table, view, materialized view and function of
//!   the schemas on the search path or named in the SQL. The columns of a relation load the
//!   first time a suggestion needs them.
//!
//! What was loaded stays when the connection closes, so completion keeps working offline.
//!
//! A refresh loads lists again; each keeps what it showed until the new first page arrives,
//! and completion keeps the old objects of a schema until all of its lists are loaded again.
//! [`SchemaModel::refresh`] loads the lists the browser asks for; [`SchemaModel::refresh_all`]
//! loads everything loaded so far, also when the connection opens again. After the user's
//! session runs DDL, [`SchemaModel::schema_changed`] loads the lists it touched once the
//! change is committed, and the columns it may have changed.
//!
//! Both refreshes also make the user's session forget the types it looked up (ADR 0021), so
//! the next query sees enum labels another session added or renamed.

mod catalog;
#[cfg(test)]
pub(crate) mod fake;
mod source;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use futures_channel::oneshot;
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, Global, SharedString, Subscription, Task,
};
use sextant_core::connection::ProfileId;
use sextant_core::schema::{DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE, Oid, SchemaObject, SchemaObjectKind};
use sextant_pg::QueryError;
use sextant_pg::complete::{SchemaIndex, SchemaObjects};
use sextant_pg::sql::changes::SchemaChange;

pub use catalog::{Catalog, Container, KINDS, LoadRequest, LoadState, Loaded};
pub use source::{Load, SchemaSource};

use crate::connections::{self, ManagerEvent};

/// The kinds of object completion suggests.
const COMPLETION_KINDS: [SchemaObjectKind; 4] = [
    SchemaObjectKind::Table,
    SchemaObjectKind::View,
    SchemaObjectKind::MaterializedView,
    SchemaObjectKind::Function,
];

/// The kinds of object that have columns.
const RELATION_KINDS: [SchemaObjectKind; 3] = [
    SchemaObjectKind::Table,
    SchemaObjectKind::View,
    SchemaObjectKind::MaterializedView,
];

/// Something the model loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum LoadKey {
    /// The session's default search path.
    SearchPath,
    /// A page of a list.
    List(Container),
    /// The columns of a relation.
    Columns(Oid),
}

/// What a completion waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Need {
    /// The search path and the schemas.
    Base,
    /// The objects of a schema that completion suggests.
    Schema(Oid),
    /// The columns of a relation.
    Columns(Oid),
}

/// A completion waiting for loads to finish.
struct Waiter {
    needs: Vec<Need>,
    done: oneshot::Sender<()>,
}

/// A load in flight.
struct InFlight {
    id: u64,
    cancel: Arc<dyn Fn() + Send + Sync>,
    /// Whether only the browser wants it: then the browser may cancel it.
    browsing: bool,
    /// Whether [`SchemaModel::load_everything`] started it, for "go to object".
    search: bool,
    _task: Task<()>,
}

/// What a model tells its views, on top of notifying them of every change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SchemaModelEvent {
    /// A load of a list finished, failed or was cancelled.
    Finished(Container),
}

/// What is known of one saved connection's database. See the [module documentation](self).
pub struct SchemaModel {
    profile: ProfileId,
    /// Where it loads from; `None` loads from the connection, while it is open.
    fixed: Option<Rc<dyn SchemaSource>>,
    page_size: u32,
    catalog: Catalog,
    index: Arc<SchemaIndex>,
    /// Whether an editor completes on the connection.
    completion: bool,
    /// Whether the search path is loaded.
    search_path: bool,
    /// The schemas whose objects completion loads in full.
    completing: HashSet<Oid>,
    loads: HashMap<LoadKey, InFlight>,
    /// The search path and columns whose last load failed: completion doesn't ask for them
    /// again until a refresh.
    failed: HashSet<LoadKey>,
    waiters: Vec<Waiter>,
    /// Schema changes waiting for the user's transaction to end.
    pending: Vec<SchemaChange>,
    next_load: u64,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SchemaModelEvent> for SchemaModel {}

/// The model of every saved connection that something has shown the schema of.
#[derive(Default)]
struct SchemaModels(HashMap<ProfileId, Entity<SchemaModel>>);

impl Global for SchemaModels {}

/// The schema model of the saved connection `profile`, made on first use.
pub fn schema_model(profile: &ProfileId, cx: &mut App) -> Entity<SchemaModel> {
    if let Some(model) = existing_schema_model(profile, cx) {
        return model;
    }
    let model = cx.new(|cx| SchemaModel::new(profile.clone(), cx));
    set_schema_model(profile, model.clone(), cx);
    model
}

/// The schema model of `profile`, if one was made.
pub fn existing_schema_model(profile: &ProfileId, cx: &App) -> Option<Entity<SchemaModel>> {
    cx.try_global::<SchemaModels>()
        .and_then(|models| models.0.get(profile))
        .cloned()
}

/// Makes `model` the schema model of `profile`, such as one that loads from a stand-in source.
pub fn set_schema_model(profile: &ProfileId, model: Entity<SchemaModel>, cx: &mut App) {
    cx.default_global::<SchemaModels>()
        .0
        .insert(profile.clone(), model);
}

/// Forgets the model of a deleted connection. Called by [`crate::init`].
pub(crate) fn init(cx: &mut App) {
    let manager = connections::manager(cx);
    cx.subscribe(&manager, |_, event: &ManagerEvent, cx| {
        if let ManagerEvent::Deleted(id) = event
            && existing_schema_model(id, cx).is_some()
        {
            cx.default_global::<SchemaModels>().0.remove(id);
        }
    })
    .detach();
}

/// A failed load described for the user.
pub(crate) fn failure_message(err: &QueryError, cx: &App) -> SharedString {
    match err {
        QueryError::Server(server) => SharedString::from(server.message.clone()),
        QueryError::ConnectionLost => crate::t!(cx, "schema-load-connection-lost"),
        other => SharedString::from(other.to_string()),
    }
}

impl SchemaModel {
    /// The model of the connection `profile`, which loads on its metadata session while it
    /// is open, a page of [`DEFAULT_PAGE_SIZE`] objects at a time for the browser.
    pub fn new(profile: ProfileId, cx: &mut Context<Self>) -> Self {
        let manager = connections::manager(cx);
        let opened = cx.subscribe(&manager, |this: &mut Self, _, event, cx| {
            if let ManagerEvent::Opened { id, .. } = event
                && *id == this.profile
            {
                this.opened(cx);
            }
        });
        // The manager notifies when the user's transaction ends.
        let transactions = cx.observe(&manager, |this: &mut Self, _, cx| this.apply_changes(cx));
        Self::build(profile, None, DEFAULT_PAGE_SIZE, vec![opened, transactions])
    }

    /// A model of `profile` that loads from `source`, as if the connection were always open,
    /// a page of `page_size` objects at a time for the browser.
    pub fn with_source(profile: ProfileId, source: Rc<dyn SchemaSource>, page_size: u32) -> Self {
        Self::build(profile, Some(source), page_size, Vec::new())
    }

    fn build(
        profile: ProfileId,
        fixed: Option<Rc<dyn SchemaSource>>,
        page_size: u32,
        subscriptions: Vec<Subscription>,
    ) -> Self {
        Self {
            profile,
            fixed,
            page_size,
            catalog: Catalog::default(),
            index: Arc::new(SchemaIndex::default()),
            completion: false,
            search_path: false,
            completing: HashSet::new(),
            loads: HashMap::new(),
            failed: HashSet::new(),
            waiters: Vec::new(),
            pending: Vec::new(),
            next_load: 0,
            _subscriptions: subscriptions,
        }
    }

    /// The saved connection the model belongs to.
    pub fn profile(&self) -> &ProfileId {
        &self.profile
    }

    /// What has been loaded.
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// What completion suggests from: the loaded part of the model.
    pub fn index(&self) -> Arc<SchemaIndex> {
        self.index.clone()
    }

    /// How many objects a page the browser asks for holds.
    pub fn page_size(&self) -> u32 {
        self.page_size
    }

    /// Whether anything is loading.
    pub fn is_loading(&self) -> bool {
        !self.loads.is_empty()
    }

    /// The lists loading right now.
    pub fn loading(&self) -> Vec<Container> {
        self.loads
            .keys()
            .filter_map(|key| match key {
                LoadKey::List(container) => Some(*container),
                _ => None,
            })
            .collect()
    }

    /// Whether an editor completes on the connection, so the model loads what completion
    /// needs.
    pub fn completes(&self) -> bool {
        self.completion
    }

    /// Where loads come from now: the stand-in source, or the open connection's introspector.
    pub fn source(&self, cx: &App) -> Option<Rc<dyn SchemaSource>> {
        if let Some(source) = &self.fixed {
            return Some(source.clone());
        }
        let connection = connections::manager(cx)
            .read(cx)
            .connection(&self.profile)?;
        Some(Rc::new(connection.introspector()))
    }

    /// Loads what completion needs from now on: the search path, every schema, and the
    /// objects of the schemas on the search path.
    pub fn enable_completion(&mut self, cx: &mut Context<Self>) {
        if !self.completion {
            self.completion = true;
            self.continue_completion(cx);
            cx.notify();
        }
    }

    /// Loads a list's first page, unless it is loaded or loading: as a folder is expanded.
    pub fn load(&mut self, container: Container, cx: &mut Context<Self>) {
        if matches!(
            self.catalog.state(container),
            LoadState::NotLoaded | LoadState::Failed(_)
        ) {
            self.start(container, true, true, cx);
            cx.notify();
        }
    }

    /// Loads a list's next page, if it has one and nothing is loading.
    pub fn load_more(&mut self, container: Container, cx: &mut Context<Self>) {
        if self.start(container, false, true, cx) {
            cx.notify();
        }
    }

    /// Loads the lists `containers` again, and the loaded columns of the relations in them.
    /// Each list keeps what it shows until its new first page arrives. The user's session
    /// forgets the types it looked up.
    pub fn refresh(&mut self, containers: &[Container], cx: &mut Context<Self>) {
        self.forget_types(cx);
        let mut columns = Vec::new();
        for &container in containers {
            self.start(container, true, true, cx);
            if let Container::Folder(schema, kind) = container {
                columns.extend(
                    self.catalog
                        .objects(schema, kind)
                        .iter()
                        .map(|object| object.id().oid)
                        .filter(|&oid| self.index.has_columns(oid)),
                );
            }
        }
        for oid in columns {
            self.load_columns(oid, cx);
        }
        self.continue_completion(cx);
        cx.notify();
    }

    /// Loads everything loaded so far again: the search path, the schemas, every list asked
    /// for, and the loaded columns. Until the new pages arrive, the old ones stay in use. The
    /// user's session forgets the types it looked up.
    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        self.forget_types(cx);
        self.failed.clear();
        if self.completion
            && let Some(source) = self.source(cx)
        {
            self.run_search_path(&source, cx);
        }
        let mut containers: Vec<Container> = self.catalog.folders().collect();
        containers.sort_by_key(|container| match container {
            Container::Databases | Container::Root => (0, 0, 0),
            Container::Folder(schema, kind) => (1, schema.0, kind_order(*kind)),
        });
        if self.completion || self.catalog.state(Container::Root) != &LoadState::NotLoaded {
            containers.insert(0, Container::Root);
        }
        if self.catalog.state(Container::Databases) != &LoadState::NotLoaded {
            containers.insert(0, Container::Databases);
        }
        let columns = self.index.loaded_columns();
        for container in containers {
            self.start(container, true, false, cx);
        }
        for oid in columns {
            self.load_columns(oid, cx);
        }
        self.continue_completion(cx);
        cx.notify();
    }

    /// Makes the open connection's user session forget the types it looked up on the metadata
    /// session, so its next query looks them up again and sees enum labels another session
    /// added or renamed: an enum keeps its OID when its labels change (ADR 0021). Runs
    /// nothing on the server.
    fn forget_types(&self, cx: &App) {
        if self.fixed.is_some() {
            return;
        }
        if let Some(connection) = connections::manager(cx).read(cx).connection(&self.profile) {
            connection.forget_types();
        }
    }

    /// Cancels the load of `container` if only the browser wants it, as a folder collapses.
    /// Returns whether it did.
    pub fn cancel(&mut self, container: Container, cx: &mut Context<Self>) -> bool {
        self.cancel_if(container, |load| load.browsing, cx)
    }

    /// Cancels the load of `container` if [`SchemaModel::load_everything`] started it and only
    /// the browser wants it, as "go to object" closes. A load that replaced it, like a
    /// refresh's, keeps running. Returns whether it cancelled.
    pub fn cancel_search(&mut self, container: Container, cx: &mut Context<Self>) -> bool {
        self.cancel_if(container, |load| load.browsing && load.search, cx)
    }

    fn cancel_if(
        &mut self,
        container: Container,
        cancelable: impl Fn(&InFlight) -> bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = LoadKey::List(container);
        if !self.loads.get(&key).is_some_and(cancelable) {
            return false;
        }
        if let Some(load) = self.loads.remove(&key) {
            (load.cancel)();
        }
        self.catalog.cancel(container);
        cx.emit(SchemaModelEvent::Finished(container));
        cx.notify();
        true
    }

    /// Cancels every load only the browser wants, as the browser closes.
    pub fn cancel_browsing(&mut self, cx: &mut Context<Self>) {
        let browsing: Vec<Container> = self
            .loads
            .iter()
            .filter(|(_, load)| load.browsing)
            .filter_map(|(key, _)| match key {
                LoadKey::List(container) => Some(*container),
                _ => None,
            })
            .collect();
        for container in browsing {
            self.cancel(container, cx);
        }
    }

    /// Starts the next pages that load every object of the user's schemas, for "go to
    /// object", and returns the lists they load. Call again as they finish, until it returns
    /// nothing.
    pub fn load_everything(&mut self, cx: &mut Context<Self>) -> Vec<Container> {
        let Some(source) = self.source(cx) else {
            return Vec::new();
        };
        let requests = self.catalog.load_everything(self.page_size);
        let containers = requests.iter().map(|request| request.container).collect();
        for request in requests {
            self.run_list(&source, request, true, true, cx);
        }
        cx.notify();
        containers
    }

    /// Loads what completion needs to suggest the objects of `schemas` and the columns of
    /// `relations`, as far as the connection allows. The receiver completes once nothing it
    /// needs is loading; `None` when nothing needs to load.
    pub fn request(
        &mut self,
        schemas: &[Oid],
        relations: &[Oid],
        cx: &mut Context<Self>,
    ) -> Option<oneshot::Receiver<()>> {
        self.completion = true;
        self.completing.extend(schemas.iter().copied());
        self.continue_completion(cx);
        for &relation in relations {
            let key = LoadKey::Columns(relation);
            if !self.index.has_columns(relation)
                && !self.failed.contains(&key)
                && !self.loads.contains_key(&key)
            {
                self.load_columns(relation, cx);
            }
        }
        let needs: Vec<Need> = std::iter::once(Need::Base)
            .chain(schemas.iter().map(|&oid| Need::Schema(oid)))
            .chain(relations.iter().map(|&oid| Need::Columns(oid)))
            .collect();
        if needs.iter().all(|&need| self.satisfied(need)) {
            return None;
        }
        let (done, receiver) = oneshot::channel();
        self.waiters.push(Waiter { needs, done });
        cx.notify();
        Some(receiver)
    }

    /// Notes schema changes the user's session made. The parts they touched load again once
    /// the transaction they ran in has ended; at once if they committed already.
    pub fn schema_changed(&mut self, changes: Vec<SchemaChange>, cx: &mut Context<Self>) {
        self.pending.extend(changes);
        self.apply_changes(cx);
    }

    /// Whether schema changes wait for the user's transaction to end.
    pub fn has_pending_changes(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Whether the user's session has no open transaction, so what it changed is visible on
    /// the metadata session. `None` when the connection is closed.
    fn committed(&self, cx: &App) -> Option<bool> {
        if self.fixed.is_some() {
            return Some(true);
        }
        let connection = connections::manager(cx)
            .read(cx)
            .connection(&self.profile)?;
        Some(!connection.user().transaction().is_open())
    }

    /// Loads the parts the pending changes touched, if their transaction has ended.
    fn apply_changes(&mut self, cx: &mut Context<Self>) {
        if self.pending.is_empty() {
            return;
        }
        match self.committed(cx) {
            Some(true) => {}
            Some(false) => return,
            // Closed: an open transaction rolled back, and opening it again loads everything.
            None => {
                self.pending.clear();
                return;
            }
        }
        let changes = std::mem::take(&mut self.pending);
        let mut lists: Vec<Container> = Vec::new();
        let mut columns: Vec<Oid> = Vec::new();
        for change in changes {
            match change {
                SchemaChange::Schemas => lists.push(Container::Root),
                SchemaChange::Everything => {
                    self.refresh_all(cx);
                    return;
                }
                SchemaChange::Objects {
                    kinds,
                    names,
                    columns: relations,
                } => {
                    let mut schemas: Vec<(Oid, Option<&str>)> = Vec::new();
                    if names.is_empty() {
                        schemas.extend(self.catalog.schemas().iter().map(|s| (s.id.oid, None)));
                    }
                    for name in &names {
                        match &name.schema {
                            Some(schema) => match self.catalog.schema_named(schema) {
                                Some(schema) => schemas.push((schema.id.oid, Some(&name.name))),
                                // A schema the model doesn't know yet.
                                None => lists.push(Container::Root),
                            },
                            None => schemas.extend(
                                self.searched()
                                    .into_iter()
                                    .map(|oid| (oid, Some(name.name.as_str()))),
                            ),
                        }
                    }
                    for (schema, name) in schemas {
                        for &kind in &kinds {
                            let folder = Container::Folder(schema, kind);
                            if self.catalog.state(folder) != &LoadState::NotLoaded {
                                lists.push(folder);
                            }
                        }
                        let Some(name) = name.filter(|_| relations) else {
                            continue;
                        };
                        for kind in RELATION_KINDS {
                            columns.extend(
                                self.catalog
                                    .objects(schema, kind)
                                    .iter()
                                    .filter(|object| object.id().name == name)
                                    .map(|object| object.id().oid)
                                    .filter(|&oid| self.index.has_columns(oid)),
                            );
                        }
                    }
                }
            }
        }
        let mut seen = HashSet::new();
        lists.retain(|container| seen.insert(*container));
        for container in lists {
            self.start(container, true, false, cx);
        }
        for oid in columns {
            self.load_columns(oid, cx);
        }
        self.continue_completion(cx);
        cx.notify();
    }

    /// The schemas an unqualified name may be in: those PostgreSQL searches, or every schema
    /// while the search path isn't loaded.
    fn searched(&self) -> Vec<Oid> {
        if self.search_path {
            self.index.searched_schemas()
        } else {
            self.catalog.schemas().iter().map(|s| s.id.oid).collect()
        }
    }

    /// The connection opened (again): what was loaded loads again, and pending changes are
    /// part of that.
    fn opened(&mut self, cx: &mut Context<Self>) {
        self.pending.clear();
        if self.search_path || self.catalog.state(Container::Root) != &LoadState::NotLoaded {
            self.refresh_all(cx);
        } else {
            self.continue_completion(cx);
            cx.notify();
        }
    }

    /// Whether completion wants every page of `container`.
    fn wanted(&self, container: Container) -> bool {
        self.completion
            && match container {
                Container::Databases => false,
                Container::Root => true,
                Container::Folder(schema, kind) => {
                    self.completing.contains(&schema) && COMPLETION_KINDS.contains(&kind)
                }
            }
    }

    /// Starts loading a list's first page, or its next one. `browsing` says the browser asks
    /// for it. False if nothing started: the connection is closed, or there is no next page.
    fn start(
        &mut self,
        container: Container,
        first: bool,
        browsing: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(source) = self.source(cx) else {
            return false;
        };
        let limit = if self.wanted(container) {
            MAX_PAGE_SIZE
        } else {
            self.page_size
        };
        let request = if first {
            Some(self.catalog.start_first(container, limit))
        } else {
            self.catalog.start_next(container, limit)
        };
        let Some(request) = request else {
            return false;
        };
        self.run_list(&source, request, browsing, false, cx);
        true
    }

    /// Runs `request`, in place of a load of the same list still running. `search` says
    /// [`SchemaModel::load_everything`] asks for it.
    fn run_list(
        &mut self,
        source: &Rc<dyn SchemaSource>,
        request: LoadRequest,
        browsing: bool,
        search: bool,
        cx: &mut Context<Self>,
    ) {
        let LoadRequest { container, page } = request;
        let key = LoadKey::List(container);
        if let Some(old) = self.loads.remove(&key) {
            (old.cancel)();
        }
        let load = match container {
            Container::Databases => source.databases().map(Loaded::Databases),
            Container::Root => source.schemas(page).map(Loaded::Schemas),
            Container::Folder(schema, kind) => {
                source.objects(schema, kind, page).map(Loaded::Objects)
            }
        };
        let id = self.next_id();
        let result = load.result;
        let task = cx.spawn(async move |this, cx| {
            let result = result.await;
            this.update(cx, |this, cx| this.list_finished(container, id, result, cx))
                .ok();
        });
        let browsing = browsing && !self.wanted(container);
        self.loads.insert(
            key,
            InFlight {
                id,
                cancel: load.cancel,
                browsing,
                search,
                _task: task,
            },
        );
    }

    fn next_id(&mut self) -> u64 {
        self.next_load += 1;
        self.next_load
    }

    /// Whether `key`'s load `id` is the one running; if so, forgets it.
    fn take_load(&mut self, key: LoadKey, id: u64) -> bool {
        if self.loads.get(&key).is_none_or(|load| load.id != id) {
            return false;
        }
        self.loads.remove(&key);
        true
    }

    fn list_finished(
        &mut self,
        container: Container,
        id: u64,
        result: Result<Loaded, QueryError>,
        cx: &mut Context<Self>,
    ) {
        if !self.take_load(LoadKey::List(container), id) {
            return;
        }
        match result {
            Err(QueryError::Canceled) => {
                self.catalog.cancel(container);
            }
            result => {
                if let Err(err) = &result {
                    tracing::warn!(%err, "cannot load part of the schema");
                }
                let result = result.map_err(|err| failure_message(&err, cx).to_string());
                self.catalog.finish(container, result);
                self.index_list(container);
            }
        }
        self.continue_completion(cx);
        self.settle();
        cx.emit(SchemaModelEvent::Finished(container));
        cx.notify();
    }

    /// Brings what completion knows in step with a list that loaded.
    fn index_list(&mut self, container: Container) {
        match container {
            // Completion suggests nothing from other databases.
            Container::Databases => {}
            Container::Root => {
                if self.catalog.is_complete(Container::Root) {
                    Arc::make_mut(&mut self.index).set_schemas(self.catalog.schemas());
                    let schemas: HashSet<Oid> =
                        self.catalog.schemas().iter().map(|s| s.id.oid).collect();
                    self.completing.retain(|oid| schemas.contains(oid));
                    self.add_searched();
                }
            }
            Container::Folder(schema, kind) => {
                if COMPLETION_KINDS.contains(&kind) {
                    self.index_objects(schema);
                }
            }
        }
    }

    /// Hands the objects of `schema` to completion once all of its lists are loaded.
    fn index_objects(&mut self, schema: Oid) {
        let complete = COMPLETION_KINDS
            .iter()
            .all(|&kind| self.catalog.is_complete(Container::Folder(schema, kind)));
        if !complete {
            return;
        }
        let objects = |kind| self.catalog.objects(schema, kind).iter();
        let tables: Vec<_> = objects(SchemaObjectKind::Table)
            .filter_map(|object| match object {
                SchemaObject::Table(table) => Some(table.clone()),
                _ => None,
            })
            .collect();
        let views: Vec<_> = objects(SchemaObjectKind::View)
            .filter_map(|object| match object {
                SchemaObject::View(view) => Some(view.clone()),
                _ => None,
            })
            .collect();
        let matviews: Vec<_> = objects(SchemaObjectKind::MaterializedView)
            .filter_map(|object| match object {
                SchemaObject::MaterializedView(view) => Some(view.clone()),
                _ => None,
            })
            .collect();
        let functions: Vec<_> = objects(SchemaObjectKind::Function)
            .filter_map(|object| match object {
                SchemaObject::Function(function) => Some(function.clone()),
                _ => None,
            })
            .collect();
        let objects = SchemaObjects::new(&tables, &views, &matviews, &functions);
        Arc::make_mut(&mut self.index).set_objects(schema, objects);
    }

    /// Completion loads the objects of the schemas PostgreSQL searches, once the search path
    /// and the schemas are known.
    fn add_searched(&mut self) {
        if self.completion && self.search_path && self.catalog.is_complete(Container::Root) {
            let searched = self.index.searched_schemas();
            self.completing.extend(searched);
        }
    }

    /// Starts what completion needs and isn't loaded or loading: the search path, the next
    /// page of schemas, and the next page of each list of the schemas it completes. Lists that
    /// failed wait for a refresh.
    fn continue_completion(&mut self, cx: &mut Context<Self>) {
        if !self.completion {
            return;
        }
        let Some(source) = self.source(cx) else {
            return;
        };
        if !self.search_path
            && !self.loads.contains_key(&LoadKey::SearchPath)
            && !self.failed.contains(&LoadKey::SearchPath)
        {
            self.run_search_path(&source, cx);
        }
        self.add_searched();
        let mut schemas: Vec<Oid> = self.completing.iter().copied().collect();
        schemas.sort_unstable_by_key(|oid| oid.0);
        let lists =
            std::iter::once(Container::Root).chain(schemas.into_iter().flat_map(|schema| {
                COMPLETION_KINDS
                    .into_iter()
                    .map(move |kind| Container::Folder(schema, kind))
            }));
        for container in lists.collect::<Vec<_>>() {
            if let Container::Folder(schema, _) = container
                && self.catalog.schema(schema).is_none()
            {
                continue;
            }
            match self.catalog.state(container) {
                LoadState::NotLoaded => {
                    self.start(container, true, false, cx);
                }
                LoadState::Loaded if self.catalog.has_more(container) => {
                    self.start(container, false, false, cx);
                }
                LoadState::Loaded | LoadState::Loading | LoadState::Failed(_) => {}
            }
        }
    }

    fn run_search_path(&mut self, source: &Rc<dyn SchemaSource>, cx: &mut Context<Self>) {
        let key = LoadKey::SearchPath;
        if let Some(old) = self.loads.remove(&key) {
            (old.cancel)();
        }
        let load = source.search_path();
        let id = self.next_id();
        let result = load.result;
        let task = cx.spawn(async move |this, cx| {
            let result = result.await;
            this.update(cx, |this, cx| {
                if !this.take_load(key, id) {
                    return;
                }
                match result {
                    Ok(path) => {
                        Arc::make_mut(&mut this.index).set_search_path(path);
                        this.search_path = true;
                        this.failed.remove(&key);
                    }
                    Err(QueryError::Canceled) => {}
                    Err(err) => {
                        tracing::warn!(%err, "cannot load the search path");
                        this.failed.insert(key);
                    }
                }
                this.continue_completion(cx);
                this.settle();
                cx.notify();
            })
            .ok();
        });
        self.loads.insert(
            key,
            InFlight {
                id,
                cancel: load.cancel,
                browsing: false,
                search: false,
                _task: task,
            },
        );
    }

    /// Loads the columns of `relation`, in place of a load of them still running.
    fn load_columns(&mut self, relation: Oid, cx: &mut Context<Self>) {
        let Some(source) = self.source(cx) else {
            return;
        };
        let key = LoadKey::Columns(relation);
        if let Some(old) = self.loads.remove(&key) {
            (old.cancel)();
        }
        let load = source.columns(relation);
        let id = self.next_id();
        let result = load.result;
        let task = cx.spawn(async move |this, cx| {
            let result = result.await;
            this.update(cx, |this, cx| {
                if !this.take_load(key, id) {
                    return;
                }
                match result {
                    Ok(columns) => {
                        Arc::make_mut(&mut this.index).set_columns(relation, &columns);
                        this.failed.remove(&key);
                    }
                    Err(QueryError::Canceled) => {}
                    Err(err) => {
                        tracing::warn!(%err, "cannot load the columns of a relation");
                        this.failed.insert(key);
                    }
                }
                this.settle();
                cx.notify();
            })
            .ok();
        });
        self.loads.insert(
            key,
            InFlight {
                id,
                cancel: load.cancel,
                browsing: false,
                search: false,
                _task: task,
            },
        );
    }

    /// Whether nothing `need` waits for is loading.
    fn satisfied(&self, need: Need) -> bool {
        match need {
            Need::Base => {
                !self.loads.contains_key(&LoadKey::SearchPath)
                    && !self.loads.contains_key(&LoadKey::List(Container::Root))
            }
            Need::Schema(schema) => COMPLETION_KINDS.iter().all(|&kind| {
                !self
                    .loads
                    .contains_key(&LoadKey::List(Container::Folder(schema, kind)))
            }),
            Need::Columns(relation) => !self.loads.contains_key(&LoadKey::Columns(relation)),
        }
    }

    /// Tells the completions that have nothing left to wait for.
    fn settle(&mut self) {
        let waiters = std::mem::take(&mut self.waiters);
        for waiter in waiters {
            if waiter.needs.iter().all(|&need| self.satisfied(need)) {
                waiter.done.send(()).ok();
            } else {
                self.waiters.push(waiter);
            }
        }
    }

    /// Sets what completion knows, as if it had loaded it. For tests that don't need a
    /// server.
    #[cfg(test)]
    pub(crate) fn set_index(&mut self, index: SchemaIndex, cx: &mut Context<Self>) {
        self.index = Arc::new(index);
        self.search_path = true;
        cx.notify();
    }
}

/// The order of a kind's folder under a schema.
fn kind_order(kind: SchemaObjectKind) -> u32 {
    KINDS
        .iter()
        .position(|&k| k == kind)
        .map_or(u32::MAX, |at| at as u32)
}

#[cfg(test)]
mod tests;
