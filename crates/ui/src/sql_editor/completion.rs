//! Schema-aware autocompletion in the SQL editor.
//!
//! Each saved connection has one [`SchemaCache`]: the part of its schema model that completion
//! has loaded, as a [`SchemaIndex`]. It loads on the connection's metadata session, never the
//! user's: first the search path, the schemas, and the tables, views and functions of the
//! schemas on the search path; then, when a suggestion needs them, the columns of a table and the
//! objects of another schema. What it loaded stays when the connection closes, so completion
//! keeps working offline, until [`RefreshCompletions`] loads it again.
//!
//! [`SqlCompletions`] is the editor's completion provider (gpui-kit's popup shows the
//! suggestions, ADR 0015). Each keystroke analyzes the text and ranks the suggestions on a
//! background thread, from the cached model, so typing never waits. When the suggestions need
//! something the cache hasn't loaded, they come once it has.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use futures_channel::oneshot;
use gpui_kit::base::input::{CompletionProvider, Rope, RopeExt as _};
use gpui_kit::{
    App, AppContext as _, AsyncApp, Context, Entity, Global, SharedString, Subscription, Task,
    WeakEntity, Window,
};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    TextEdit,
};
use sextant_core::connection::ProfileId;
use sextant_core::schema::{Column, MAX_PAGE_SIZE, Oid, Page, PageRequest};
use sextant_pg::complete::{self, Completions, SchemaIndex, SchemaObjects, SuggestionKind};
use sextant_pg::{CancelHandle, Introspector, Operation, QueryError};

use crate::connections::{self, ManagerEvent};

/// The most suggestions the popup lists.
pub const LIMIT: usize = 100;

/// How many times one request waits for the cache to load something before it shows what it
/// has: the objects of a schema, then the columns of its tables.
const MAX_WAITS: usize = 3;

/// Where a cache stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CacheStatus {
    /// Nothing loaded: the connection hasn't been open since the cache was made.
    Empty,
    /// Loading the search path, the schemas and their objects.
    Loading,
    /// Loaded; columns and other schemas load when needed.
    Ready,
    /// The last load failed. It is tried again when the connection opens, or on a refresh.
    Failed,
}

/// Something the cache loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum LoadKey {
    /// The search path, the schemas, and the objects of the searched schemas.
    Base,
    /// The objects of one schema.
    Schema(Oid),
    /// The columns of one relation.
    Columns(Oid),
}

/// Someone waiting for loads to finish.
struct Waiter {
    keys: HashSet<LoadKey>,
    done: oneshot::Sender<()>,
}

/// The cancel handles of the loads running for a cache, so that a refresh stops them with a
/// real cancel request.
#[derive(Default)]
struct Inflight(Mutex<Vec<CancelHandle>>);

impl Inflight {
    fn track<T, E>(&self, operation: &Operation<T, E>) {
        let mut handles = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        handles.push(operation.cancel_handle());
    }

    fn cancel_all(&self) {
        let handles = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        for handle in handles {
            handle.cancel();
        }
    }
}

/// What completion knows of one saved connection's database.
pub struct SchemaCache {
    profile: ProfileId,
    index: Arc<SchemaIndex>,
    status: CacheStatus,
    /// Counts loads of the whole model. A load that finishes after a newer one started is
    /// dropped.
    generation: u64,
    loads: HashMap<LoadKey, Task<()>>,
    /// What failed to load in this generation: not tried again until a refresh.
    failed: HashSet<LoadKey>,
    waiters: Vec<Waiter>,
    inflight: Arc<Inflight>,
    _manager: Subscription,
}

/// The cache of every saved connection that an editor has completed for.
#[derive(Default)]
struct SchemaCaches(HashMap<ProfileId, Entity<SchemaCache>>);

impl Global for SchemaCaches {}

/// The completion cache of the saved connection `profile`, made on first use.
pub fn schema_cache(profile: &ProfileId, cx: &mut App) -> Entity<SchemaCache> {
    if let Some(cache) = cx
        .try_global::<SchemaCaches>()
        .and_then(|caches| caches.0.get(profile))
    {
        return cache.clone();
    }
    let cache = cx.new(|cx| SchemaCache::new(profile.clone(), cx));
    cx.default_global::<SchemaCaches>()
        .0
        .insert(profile.clone(), cache.clone());
    cache
}

/// Forgets the cache of a deleted connection. Called by the editor module's `init`.
pub(super) fn init(cx: &mut App) {
    let manager = connections::manager(cx);
    cx.subscribe(&manager, |_, event: &ManagerEvent, cx| {
        if let ManagerEvent::Deleted(id) = event
            && let Some(caches) = cx.try_global::<SchemaCaches>()
            && caches.0.contains_key(id)
        {
            cx.default_global::<SchemaCaches>().0.remove(id);
        }
    })
    .detach();
}

impl SchemaCache {
    fn new(profile: ProfileId, cx: &mut Context<Self>) -> Self {
        let manager = connections::manager(cx);
        // Load as soon as the connection opens, if nothing is loaded yet.
        let subscription = cx.subscribe(&manager, |this: &mut Self, _, event, cx| {
            if let ManagerEvent::Opened { id, .. } = event
                && *id == this.profile
                && matches!(this.status, CacheStatus::Empty | CacheStatus::Failed)
            {
                this.load(cx);
            }
        });
        let mut cache = Self {
            profile,
            index: Arc::new(SchemaIndex::default()),
            status: CacheStatus::Empty,
            generation: 0,
            loads: HashMap::new(),
            failed: HashSet::new(),
            waiters: Vec::new(),
            inflight: Arc::default(),
            _manager: subscription,
        };
        cache.load(cx);
        cache
    }

    /// The saved connection the cache belongs to.
    pub fn profile(&self) -> &ProfileId {
        &self.profile
    }

    /// What has been loaded so far.
    pub fn index(&self) -> Arc<SchemaIndex> {
        self.index.clone()
    }

    /// Where the cache stands.
    pub fn status(&self) -> &CacheStatus {
        &self.status
    }

    /// Whether anything is loading.
    pub fn is_loading(&self) -> bool {
        !self.loads.is_empty()
    }

    /// Loads everything again: cancels the loads that are running and starts over. Until the
    /// new model has loaded, completion keeps using the old one. The new model loads the same
    /// schemas and columns as the old one, where they still exist, so that what worked before
    /// still works offline.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.inflight.cancel_all();
        self.loads.clear();
        self.failed.clear();
        // Dropping the senders tells the waiters to complete with what there is.
        self.waiters.clear();
        self.load(cx);
    }

    /// Starts loading the model, if the connection is open.
    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = connections::manager(cx).read(cx).connection(&self.profile) else {
            return;
        };
        let introspector = connection.introspector();
        self.generation += 1;
        let generation = self.generation;
        self.status = CacheStatus::Loading;
        let inflight = self.inflight.clone();
        let loaded = Loaded {
            schemas: self.index.loaded_schemas(),
            columns: self.index.loaded_columns(),
        };
        let task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let result = load_base(&introspector, &loaded, &inflight).await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(index) => {
                        this.index = Arc::new(index);
                        this.status = CacheStatus::Ready;
                    }
                    Err(err) => {
                        tracing::warn!(%err, "cannot load the schema for completion");
                        this.status = CacheStatus::Failed;
                    }
                }
                this.finished(LoadKey::Base, cx);
            })
            .ok();
        });
        self.loads.insert(LoadKey::Base, task);
        cx.notify();
    }

    /// Starts loading the objects of `schemas` and the columns of `relations` that aren't
    /// loaded or loading. The receiver completes once they have all finished, or right away if
    /// none of them can load (the connection is closed, or they failed before); it fails if a
    /// refresh starts over in the meantime.
    fn request(
        &mut self,
        schemas: &[Oid],
        relations: &[Oid],
        cx: &mut Context<Self>,
    ) -> Option<oneshot::Receiver<()>> {
        let wanted = schemas
            .iter()
            .map(|&oid| LoadKey::Schema(oid))
            .chain(relations.iter().map(|&oid| LoadKey::Columns(oid)));
        let mut keys = HashSet::new();
        if self.loads.contains_key(&LoadKey::Base) {
            keys.insert(LoadKey::Base);
        }
        for key in wanted {
            if self.failed.contains(&key) {
                continue;
            }
            if self.loads.contains_key(&key) || self.start(key, cx) {
                keys.insert(key);
            }
        }
        if keys.is_empty() {
            return None;
        }
        let (done, receiver) = oneshot::channel();
        self.waiters.push(Waiter { keys, done });
        Some(receiver)
    }

    /// Starts loading `key`; false if the connection isn't open.
    fn start(&mut self, key: LoadKey, cx: &mut Context<Self>) -> bool {
        let Some(connection) = connections::manager(cx).read(cx).connection(&self.profile) else {
            return false;
        };
        let introspector = connection.introspector();
        let inflight = self.inflight.clone();
        let generation = self.generation;
        let task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let loaded = match key {
                LoadKey::Schema(oid) => load_objects(&introspector, oid, &inflight)
                    .await
                    .map(Part::Objects),
                LoadKey::Columns(oid) => load_columns(&introspector, oid, &inflight)
                    .await
                    .map(Part::Columns),
                LoadKey::Base => return,
            };
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match loaded {
                    Ok(loaded) => {
                        let index = Arc::make_mut(&mut this.index);
                        match (key, loaded) {
                            (LoadKey::Schema(oid), Part::Objects(objects)) => {
                                index.set_objects(oid, objects);
                            }
                            (LoadKey::Columns(oid), Part::Columns(columns)) => {
                                index.set_columns(oid, &columns);
                            }
                            _ => {}
                        }
                    }
                    Err(err) => {
                        tracing::warn!(%err, "cannot load part of the schema for completion");
                        this.failed.insert(key);
                    }
                }
                this.finished(key, cx);
            })
            .ok();
        });
        self.loads.insert(key, task);
        true
    }

    /// Notes that `key` finished, and tells the waiters that have nothing left to wait for.
    fn finished(&mut self, key: LoadKey, cx: &mut Context<Self>) {
        self.loads.remove(&key);
        let mut waiting = Vec::with_capacity(self.waiters.len());
        for mut waiter in self.waiters.drain(..) {
            waiter.keys.remove(&key);
            if waiter.keys.is_empty() {
                waiter.done.send(()).ok();
            } else {
                waiting.push(waiter);
            }
        }
        self.waiters = waiting;
        cx.notify();
    }

    /// Sets what the cache knows, as if it had loaded it. For tests that don't need a server.
    #[cfg(test)]
    pub(crate) fn set_index(&mut self, index: SchemaIndex, cx: &mut Context<Self>) {
        self.index = Arc::new(index);
        self.status = CacheStatus::Ready;
        cx.notify();
    }
}

/// What a partial load brings.
enum Part {
    Objects(SchemaObjects),
    Columns(Vec<Column>),
}

/// What the model had loaded before a refresh, to load again.
struct Loaded {
    schemas: Vec<Oid>,
    columns: Vec<Oid>,
}

/// Every page of a paged load, in pages as large as allowed.
async fn all_pages<T>(
    inflight: &Inflight,
    load: impl Fn(PageRequest) -> Operation<Page<T>, QueryError>,
) -> Result<Vec<T>, QueryError> {
    let mut items = Vec::new();
    let mut request = Some(PageRequest::first(MAX_PAGE_SIZE));
    while let Some(current) = request {
        let operation = load(current);
        inflight.track(&operation);
        let page = operation.await?;
        request = page.next_request(MAX_PAGE_SIZE);
        items.extend(page.items);
    }
    Ok(items)
}

/// The tables, views, materialized views and functions of one schema.
async fn load_objects(
    introspector: &Introspector,
    schema: Oid,
    inflight: &Inflight,
) -> Result<SchemaObjects, QueryError> {
    let tables = all_pages(inflight, |page| introspector.tables(schema, page)).await?;
    let views = all_pages(inflight, |page| introspector.views(schema, page)).await?;
    let matviews = all_pages(inflight, |page| {
        introspector.materialized_views(schema, page)
    })
    .await?;
    let functions = all_pages(inflight, |page| introspector.functions(schema, page)).await?;
    Ok(SchemaObjects::new(&tables, &views, &matviews, &functions))
}

/// The columns of one relation.
async fn load_columns(
    introspector: &Introspector,
    relation: Oid,
    inflight: &Inflight,
) -> Result<Vec<Column>, QueryError> {
    let operation = introspector.columns(relation);
    inflight.track(&operation);
    operation.await
}

/// The search path, the schemas, and the objects of the schemas PostgreSQL searches; then, of
/// what `before` had loaded, what still exists.
async fn load_base(
    introspector: &Introspector,
    before: &Loaded,
    inflight: &Inflight,
) -> Result<SchemaIndex, QueryError> {
    let operation = introspector.search_path();
    inflight.track(&operation);
    let mut index = SchemaIndex::new(operation.await?);
    let schemas = all_pages(inflight, |page| introspector.schemas(page)).await?;
    index.set_schemas(&schemas);
    let mut wanted = index.searched_schemas();
    for &oid in &before.schemas {
        if !wanted.contains(&oid) && schemas.iter().any(|schema| schema.id.oid == oid) {
            wanted.push(oid);
        }
    }
    for oid in wanted {
        let objects = load_objects(introspector, oid, inflight).await?;
        index.set_objects(oid, objects);
    }
    for &oid in &before.columns {
        if index.has_relation(oid) {
            let columns = load_columns(introspector, oid, inflight).await?;
            index.set_columns(oid, &columns);
        }
    }
    Ok(index)
}

/// The editor's completion provider: suggestions from the cache of the editor's connection.
pub struct SqlCompletions {
    connection: Rc<RefCell<Option<ProfileId>>>,
}

impl SqlCompletions {
    /// A provider for the editor whose connection `connection` holds.
    pub fn new(connection: Rc<RefCell<Option<ProfileId>>>) -> Self {
        Self { connection }
    }
}

/// The names the popup gives each kind of suggestion, in the user's language.
#[derive(Clone)]
struct KindNames(HashMap<SuggestionKind, SharedString>);

impl KindNames {
    fn new(cx: &App) -> Self {
        use SuggestionKind::*;
        let kinds = [
            Keyword,
            Schema,
            Table,
            ForeignTable,
            View,
            MaterializedView,
            Cte,
            Alias,
            Column,
            Function,
            Aggregate,
            WindowFunction,
            Procedure,
        ];
        Self(
            kinds
                .into_iter()
                .map(|kind| (kind, kind_name(kind, cx)))
                .collect(),
        )
    }

    fn get(&self, kind: SuggestionKind) -> &str {
        self.0.get(&kind).map_or("", SharedString::as_ref)
    }
}

/// The name of a kind of suggestion.
pub fn kind_name(kind: SuggestionKind, cx: &App) -> SharedString {
    match kind {
        SuggestionKind::Keyword => crate::t!(cx, "completion-kind-keyword"),
        SuggestionKind::Schema => crate::t!(cx, "completion-kind-schema"),
        SuggestionKind::Table => crate::t!(cx, "completion-kind-table"),
        SuggestionKind::ForeignTable => crate::t!(cx, "completion-kind-foreign-table"),
        SuggestionKind::View => crate::t!(cx, "completion-kind-view"),
        SuggestionKind::MaterializedView => crate::t!(cx, "completion-kind-materialized-view"),
        SuggestionKind::Cte => crate::t!(cx, "completion-kind-cte"),
        SuggestionKind::Alias => crate::t!(cx, "completion-kind-alias"),
        SuggestionKind::Column => crate::t!(cx, "completion-kind-column"),
        SuggestionKind::Function => crate::t!(cx, "completion-kind-function"),
        SuggestionKind::Aggregate => crate::t!(cx, "completion-kind-aggregate"),
        SuggestionKind::WindowFunction => crate::t!(cx, "completion-kind-window-function"),
        SuggestionKind::Procedure => crate::t!(cx, "completion-kind-procedure"),
    }
}

/// The popup's items for `completions`, computed on `text`.
fn items(completions: &Completions, text: &Rope, names: &KindNames) -> Vec<CompletionItem> {
    let range = lsp_types::Range {
        start: text.offset_to_position(completions.replace.start),
        end: text.offset_to_position(completions.replace.end),
    };
    completions
        .suggestions
        .iter()
        .map(|suggestion| {
            let detail = [
                Some(names.get(suggestion.kind)),
                suggestion.detail.as_deref(),
                suggestion.source.as_deref(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            let matched: Vec<[usize; 2]> = suggestion
                .matched
                .iter()
                .map(|range| [range.start, range.end])
                .collect();
            CompletionItem {
                label: suggestion.label.clone(),
                kind: Some(item_kind(suggestion.kind)),
                detail: Some(detail),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                    range,
                    new_text: suggestion.insert.clone(),
                })),
                data: serde_json::to_value(matched).ok(),
                ..CompletionItem::default()
            }
        })
        .collect()
}

fn item_kind(kind: SuggestionKind) -> CompletionItemKind {
    match kind {
        SuggestionKind::Keyword => CompletionItemKind::KEYWORD,
        SuggestionKind::Schema => CompletionItemKind::MODULE,
        SuggestionKind::Table
        | SuggestionKind::ForeignTable
        | SuggestionKind::View
        | SuggestionKind::MaterializedView
        | SuggestionKind::Cte => CompletionItemKind::STRUCT,
        SuggestionKind::Alias => CompletionItemKind::VARIABLE,
        SuggestionKind::Column => CompletionItemKind::FIELD,
        SuggestionKind::Function
        | SuggestionKind::Aggregate
        | SuggestionKind::WindowFunction
        | SuggestionKind::Procedure => CompletionItemKind::FUNCTION,
    }
}

/// The bytes of an item's label that match what was typed, as [`items`] stores them.
pub fn matched_ranges(_query: &str, item: &CompletionItem) -> Vec<Range<usize>> {
    item.data
        .as_ref()
        .and_then(|data| serde_json::from_value::<Vec<[usize; 2]>>(data.clone()).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|[start, end]| start..end)
        .collect()
}

impl CompletionProvider for SqlCompletions {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _trigger: CompletionContext,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<CompletionResponse>> {
        let profile = self.connection.borrow().clone();
        let cache = profile.map(|profile| schema_cache(&profile, cx));
        let rope = text.clone();
        let names = KindNames::new(cx);
        cx.spawn(async move |cx: &mut AsyncApp| {
            let source = Arc::new(rope.to_string());
            let mut completions = None;
            for _ in 0..MAX_WAITS {
                let index = match &cache {
                    Some(cache) => cache.read_with(cx, |cache, _| cache.index()),
                    None => Arc::new(SchemaIndex::default()),
                };
                let text = source.clone();
                let found = cx
                    .background_spawn(
                        async move { complete::complete(&index, &text, offset, LIMIT) },
                    )
                    .await;
                let Some(found) = found else {
                    return Ok(CompletionResponse::Array(Vec::new()));
                };
                // Wait for what the suggestions need and the cache can load, then complete
                // again.
                let wait = match &cache {
                    Some(cache) => cache.update(cx, |cache, cx| {
                        cache.request(&found.missing_schemas, &found.missing_columns, cx)
                    }),
                    None => None,
                };
                completions = Some(found);
                match wait {
                    Some(loaded) => {
                        if loaded.await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
            let items = completions
                .map(|found| items(&found, &rope, &names))
                .unwrap_or_default();
            Ok(CompletionResponse::Array(items))
        })
    }

    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        new_text
            .chars()
            .last()
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '"' | '$'))
    }
}

#[cfg(test)]
mod tests;
