//! A stand-in schema source for tests: it serves a catalog held in memory, counts the loads
//! asked of it, and lets tests hold, release, fail and watch loads being cancelled.

// Test support: a poisoned lock or a missing entry should fail the test loudly.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use sextant_core::schema::{
    Column, Constraint, Database, Index, ObjectId, Oid, Page, PageCursor, PageRequest, Schema,
    SchemaObject, SchemaObjectKind,
};
use sextant_pg::QueryError;
use sextant_pg::ddl::{Ddl, DdlObject, Keywords};
use tokio::sync::oneshot;

use super::{Load, SchemaSource};

/// One load asked of the stand-in.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Call {
    Keywords,
    SearchPath,
    Databases,
    Schemas(PageRequest),
    Objects(Oid, SchemaObjectKind, PageRequest),
    Columns(Oid),
    Constraints(Oid),
    Indexes(Oid),
    Ddl(DdlObject),
}

impl Call {
    pub(crate) fn folder(schema: Oid, kind: SchemaObjectKind) -> impl Fn(&Call) -> bool {
        move |call| matches!(call, Call::Objects(s, k, _) if *s == schema && *k == kind)
    }
}

/// The catalog the stand-in serves.
#[derive(Default)]
pub(crate) struct Served {
    pub(crate) search_path: Vec<String>,
    pub(crate) databases: Vec<Database>,
    pub(crate) schemas: Vec<Schema>,
    pub(crate) objects: HashMap<(Oid, SchemaObjectKind), Vec<SchemaObject>>,
    pub(crate) columns: HashMap<Oid, Vec<Column>>,
    pub(crate) constraints: HashMap<Oid, Vec<Constraint>>,
    pub(crate) indexes: HashMap<Oid, Vec<Index>>,
    pub(crate) ddl: HashMap<DdlObject, Ddl>,
}

/// Which loads fail.
pub(crate) type Failing = Box<dyn Fn(&Call) -> bool + Send>;

pub(crate) struct Shared {
    pub(crate) catalog: Served,
    /// While true, loads wait for [`Fake::release`].
    pub(crate) hold: bool,
    /// Loads that fail, with this message.
    pub(crate) failing: Option<Failing>,
    pub(crate) pending: Vec<(u64, Call, oneshot::Sender<bool>)>,
    pub(crate) next: u64,
    pub(crate) calls: Vec<Call>,
    pub(crate) cancelled: Vec<Call>,
}

/// A schema source serving [`Served`].
#[derive(Clone)]
pub(crate) struct Fake(Arc<Mutex<Shared>>);

impl Fake {
    pub(crate) fn new(catalog: Served) -> Self {
        Self(Arc::new(Mutex::new(Shared {
            catalog,
            hold: false,
            failing: None,
            pending: Vec::new(),
            next: 0,
            calls: Vec::new(),
            cancelled: Vec::new(),
        })))
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Shared> {
        self.0.lock().unwrap()
    }

    pub(crate) fn hold(&self, hold: bool) {
        self.lock().hold = hold;
    }

    pub(crate) fn fail(&self, failing: impl Fn(&Call) -> bool + Send + 'static) {
        self.lock().failing = Some(Box::new(failing));
    }

    pub(crate) fn calls(&self) -> Vec<Call> {
        self.lock().calls.clone()
    }

    pub(crate) fn pending(&self) -> Vec<Call> {
        self.lock()
            .pending
            .iter()
            .map(|(_, call, _)| call.clone())
            .collect()
    }

    pub(crate) fn cancelled(&self) -> Vec<Call> {
        self.lock().cancelled.clone()
    }

    /// Lets every held load finish.
    pub(crate) fn release(&self) {
        for (_, _, done) in std::mem::take(&mut self.lock().pending) {
            done.send(true).ok();
        }
    }

    pub(crate) fn load<T: Send + 'static>(
        &self,
        call: Call,
        result: impl FnOnce(&Served) -> T,
    ) -> Load<T> {
        let mut shared = self.lock();
        shared.calls.push(call.clone());
        let fails = shared
            .failing
            .as_ref()
            .is_some_and(|failing| failing(&call));
        let result = if fails {
            Err(QueryError::Protocol("the catalog is unavailable".into()))
        } else {
            Ok(result(&shared.catalog))
        };
        if !shared.hold {
            return Load::ready(result);
        }
        let (done, wait) = oneshot::channel();
        let id = shared.next;
        shared.next += 1;
        shared.pending.push((id, call, done));
        let this = self.clone();
        Load {
            result: Box::pin(async move {
                match wait.await {
                    Ok(true) => result,
                    _ => Err(QueryError::Canceled),
                }
            }),
            cancel: Arc::new(move || {
                let mut shared = this.lock();
                if let Some(at) = shared.pending.iter().position(|(i, ..)| *i == id) {
                    let (_, call, done) = shared.pending.remove(at);
                    shared.cancelled.push(call);
                    done.send(false).ok();
                }
            }),
        }
    }
}

/// The page of `items` that `page` asks for, by name then OID, as the introspector pages.
pub(crate) fn page_of<T: Clone>(
    items: &[T],
    id: impl Fn(&T) -> &ObjectId,
    page: &PageRequest,
) -> Page<T> {
    let mut sorted: Vec<T> = items.to_vec();
    sorted.sort_by(|a, b| {
        let (a, b) = (id(a), id(b));
        (a.name.as_str(), a.oid.0).cmp(&(b.name.as_str(), b.oid.0))
    });
    let start = page.after.as_ref().map_or(0, |after| {
        sorted
            .iter()
            .take_while(|item| {
                let item = id(item);
                (item.name.as_str(), item.oid.0) <= (after.name.as_str(), after.oid.0)
            })
            .count()
    });
    let limit = page.effective_limit() as usize;
    let items: Vec<T> = sorted.into_iter().skip(start).collect();
    let more = items.len() > limit;
    let items: Vec<T> = items.into_iter().take(limit).collect();
    let next = more
        .then(|| items.last().map(|last| PageCursor::after(id(last))))
        .flatten();
    Page { items, next }
}

impl SchemaSource for Fake {
    fn keywords(&self) -> Load<Keywords> {
        self.load(Call::Keywords, |_| {
            Keywords::new(["order", "select", "user"])
        })
    }

    fn search_path(&self) -> Load<Vec<String>> {
        self.load(Call::SearchPath, |served| served.search_path.clone())
    }

    fn databases(&self) -> Load<Vec<Database>> {
        self.load(Call::Databases, |served| served.databases.clone())
    }

    fn schemas(&self, page: PageRequest) -> Load<Page<Schema>> {
        self.load(Call::Schemas(page.clone()), move |catalog| {
            page_of(&catalog.schemas, |schema| &schema.id, &page)
        })
    }

    fn objects(
        &self,
        schema: Oid,
        kind: SchemaObjectKind,
        page: PageRequest,
    ) -> Load<Page<SchemaObject>> {
        self.load(Call::Objects(schema, kind, page.clone()), move |catalog| {
            let objects = catalog.objects.get(&(schema, kind));
            page_of(
                objects.map_or(&[][..], Vec::as_slice),
                SchemaObject::id,
                &page,
            )
        })
    }

    fn columns(&self, relation: Oid) -> Load<Vec<Column>> {
        self.load(Call::Columns(relation), move |catalog| {
            catalog.columns.get(&relation).cloned().unwrap_or_default()
        })
    }

    fn constraints(&self, table: Oid) -> Load<Vec<Constraint>> {
        self.load(Call::Constraints(table), move |catalog| {
            catalog.constraints.get(&table).cloned().unwrap_or_default()
        })
    }

    fn indexes(&self, table: Oid) -> Load<Vec<Index>> {
        self.load(Call::Indexes(table), move |catalog| {
            catalog.indexes.get(&table).cloned().unwrap_or_default()
        })
    }

    fn ddl(&self, object: DdlObject) -> Load<Option<Ddl>> {
        self.load(Call::Ddl(object), move |catalog| {
            catalog.ddl.get(&object).cloned()
        })
    }
}
