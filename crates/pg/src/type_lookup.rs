//! Types the driver doesn't know, looked up on the metadata session.
//!
//! To prepare a statement, `tokio-postgres` needs the type of every parameter and result
//! column. It knows the built-in types. For any other type (enums, domains, composites,
//! extension types, and arrays and ranges of them) its `prepare` runs queries on `pg_catalog` on
//! the same connection: inside the user's transaction, under the user's session settings, and in
//! the server's logs and statistics as if the user had run them.
//!
//! The query engine prepares with the patched driver's `Client::prepare_with_type_lookup`
//! instead, which hands those OIDs to [`TypeSource::look_up`]: one catalog query on the
//! connection's metadata session for every type they need, and a cache per session, so nothing
//! but the user's own SQL runs on the user's session (development rules §6). The types it builds
//! are the ones the driver's own lookup builds, so values decode exactly as before. See ADR 0021.
//!
//! An enum keeps its OID when `ALTER TYPE ... ADD VALUE` or `RENAME VALUE` changes its labels,
//! so the cache is forgotten after a statement of the session's own that can change types
//! ([`changes_types`]), and again when the transaction it ran in ends: until then, the metadata
//! session still sees the labels as they were. Changes made by other sessions are picked up when
//! the user refreshes the schema, which makes the session forget its cache
//! ([`Connection::forget_types`](crate::Connection::forget_types)).

use std::collections::{HashMap, HashSet};
use std::pin::pin;
use std::sync::{Mutex, OnceLock, PoisonError};

use sextant_core::schema::SchemaObjectKind;
use sextant_core::transaction::TransactionState;
use tokio_postgres::Client;
use tokio_postgres::types::{Field, Kind, Oid, Type};

use crate::operation::Control;
use crate::session::WeakSession;
use crate::sql::changes::{SchemaChange, schema_change};

/// Every type reachable from the types in `$1` (array elements, domains' base types, range
/// subtypes, the fields of composites), with what the driver needs to describe each.
///
/// Operators are qualified, so nothing a database's `search_path` puts first can run.
pub(crate) const TYPES_QUERY: &str = "\
WITH RECURSIVE wanted(oid) AS (
    SELECT pg_catalog.unnest($1::pg_catalog.oid[])
  UNION
    SELECT d.oid
    FROM wanted w
    JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) w.oid
    LEFT JOIN pg_catalog.pg_range r ON r.rngtypid OPERATOR(pg_catalog.=) t.oid
    CROSS JOIN LATERAL (
        SELECT t.typelem
        UNION ALL SELECT t.typbasetype
        UNION ALL SELECT r.rngsubtype
        UNION ALL SELECT a.atttypid
            FROM pg_catalog.pg_attribute a
            WHERE a.attrelid OPERATOR(pg_catalog.=) t.typrelid
                AND a.attnum OPERATOR(pg_catalog.>) 0
                AND NOT a.attisdropped
    ) AS d(oid)
    WHERE d.oid OPERATOR(pg_catalog.<>) 0
)
SELECT t.oid, t.typname, n.nspname, t.typtype, t.typelem, r.rngsubtype, t.typbasetype,
    t.typrelid,
    ARRAY(
        SELECT e.enumlabel
        FROM pg_catalog.pg_enum e
        WHERE e.enumtypid OPERATOR(pg_catalog.=) t.oid
        ORDER BY e.enumsortorder
    ),
    ARRAY(
        SELECT a.attname
        FROM pg_catalog.pg_attribute a
        WHERE a.attrelid OPERATOR(pg_catalog.=) t.typrelid
            AND a.attnum OPERATOR(pg_catalog.>) 0
            AND NOT a.attisdropped
        ORDER BY a.attnum
    ),
    ARRAY(
        SELECT a.atttypid
        FROM pg_catalog.pg_attribute a
        WHERE a.attrelid OPERATOR(pg_catalog.=) t.typrelid
            AND a.attnum OPERATOR(pg_catalog.>) 0
            AND NOT a.attisdropped
        ORDER BY a.attnum
    )
FROM wanted w
JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) w.oid
JOIN pg_catalog.pg_namespace n ON n.oid OPERATOR(pg_catalog.=) t.typnamespace
LEFT JOIN pg_catalog.pg_range r ON r.rngtypid OPERATOR(pg_catalog.=) t.oid";

/// One type as the catalog describes it: a row of [`TYPES_QUERY`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CatalogType {
    pub(crate) oid: Oid,
    pub(crate) name: String,
    pub(crate) schema: String,
    /// `pg_type.typtype`: `b` base, `c` composite, `d` domain, `e` enum, `m` multirange,
    /// `p` pseudo, `r` range.
    pub(crate) typtype: u8,
    /// `pg_type.typelem`: the element type of an array, else 0.
    pub(crate) element: Oid,
    /// The subtype of a range.
    pub(crate) range_subtype: Option<Oid>,
    /// `pg_type.typbasetype`: the base type of a domain, else 0.
    pub(crate) base: Oid,
    /// `pg_type.typrelid`: the relation of a composite, else 0.
    pub(crate) relation: Oid,
    /// An enum's labels, in their sort order.
    pub(crate) labels: Vec<String>,
    /// A composite's fields, in order: name and type.
    pub(crate) fields: Vec<(String, Oid)>,
}

/// Reads the catalog's description of the types in `oids` and every type they are made of.
pub(crate) async fn fetch(
    client: &Client,
    oids: &[Oid],
) -> Result<Vec<CatalogType>, tokio_postgres::Error> {
    let rows = client.query(TYPES_QUERY, &[&oids]).await?;
    rows.iter()
        .map(|row| {
            let typtype: i8 = row.try_get(3)?;
            let field_names: Vec<String> = row.try_get(9)?;
            let field_types: Vec<Oid> = row.try_get(10)?;
            Ok(CatalogType {
                oid: row.try_get(0)?,
                name: row.try_get(1)?,
                schema: row.try_get(2)?,
                typtype: u8::from_ne_bytes(typtype.to_ne_bytes()),
                element: row.try_get(4)?,
                range_subtype: row.try_get(5)?,
                base: row.try_get(6)?,
                relation: row.try_get(7)?,
                labels: row.try_get(8)?,
                fields: field_names.into_iter().zip(field_types).collect(),
            })
        })
        .collect()
}

/// The driver's description of each type in `oids` that `catalog` describes completely,
/// exactly as the driver's own lookup describes it. Built-in types are the driver's own. A type
/// that needs a type `catalog` lacks, or that is made of itself, is left out.
pub(crate) fn build(oids: &[Oid], catalog: &[CatalogType]) -> Vec<Type> {
    let mut builder = Builder {
        catalog: catalog.iter().map(|row| (row.oid, row)).collect(),
        built: HashMap::new(),
        building: HashSet::new(),
    };
    oids.iter()
        .filter_map(|oid| builder.type_of(*oid))
        .collect()
}

struct Builder<'a> {
    catalog: HashMap<Oid, &'a CatalogType>,
    built: HashMap<Oid, Type>,
    /// The types being built, to stop at a type made of itself.
    building: HashSet<Oid>,
}

impl Builder<'_> {
    fn type_of(&mut self, oid: Oid) -> Option<Type> {
        if let Some(built_in) = Type::from_oid(oid) {
            return Some(built_in);
        }
        if let Some(built) = self.built.get(&oid) {
            return Some(built.clone());
        }
        let row = *self.catalog.get(&oid)?;
        if !self.building.insert(oid) {
            return None;
        }
        let kind = self.kind(row);
        self.building.remove(&oid);
        let ty = Type::new(row.name.clone(), oid, kind?, row.schema.clone());
        self.built.insert(oid, ty.clone());
        Some(ty)
    }

    /// The kind of `row`, decided in the order the driver decides it.
    fn kind(&mut self, row: &CatalogType) -> Option<Kind> {
        Some(if row.typtype == b'e' {
            Kind::Enum(row.labels.clone())
        } else if row.typtype == b'p' {
            Kind::Pseudo
        } else if row.base != 0 {
            Kind::Domain(self.type_of(row.base)?)
        } else if row.element != 0 {
            Kind::Array(self.type_of(row.element)?)
        } else if row.relation != 0 {
            let fields = row
                .fields
                .iter()
                .map(|(name, oid)| Some(Field::new(name.clone(), self.type_of(*oid)?)))
                .collect::<Option<Vec<_>>>()?;
            Kind::Composite(fields)
        } else if let Some(subtype) = row.range_subtype {
            Kind::Range(self.type_of(subtype)?)
        } else {
            Kind::Simple
        })
    }
}

/// Where a session looks up the types of its statements: the connection's metadata session, and
/// what it found there before.
///
/// The metadata session is not kept open by it: dropping the [`Connection`](crate::Connection)
/// closes the metadata session even while a clone of the user's session lives on.
#[derive(Default)]
pub(crate) struct TypeSource {
    metadata: OnceLock<WeakSession>,
    cache: Mutex<Cache>,
}

#[derive(Default)]
struct Cache {
    /// Types found before, by OID. A type keeps its OID as long as it exists. Nothing that
    /// decides how its values decode can change without a new type, but an enum's labels can:
    /// see [`TypeSource::types_changed`] and [`TypeSource::forget`].
    types: HashMap<Oid, Type>,
    /// How many times the types were forgotten: a lookup that started before they were last
    /// forgotten may have seen labels as they were, so what it found isn't remembered.
    generation: u64,
    /// Whether the session changed types in a transaction that may not have ended yet: the
    /// metadata session sees the changes only once it commits.
    changed_in_transaction: bool,
}

impl Cache {
    fn forget(&mut self) {
        self.types.clear();
        self.generation = self.generation.wrapping_add(1);
    }
}

/// Whether `sql`, one statement, can change a type the session may have cached: `CREATE`,
/// `ALTER` or `DROP` of a type or a domain, and statements that can change anything, such as
/// `CREATE EXTENSION` or `DROP ... CASCADE` (see [`schema_change`]).
pub(crate) fn changes_types(sql: &str) -> bool {
    match schema_change(sql) {
        Some(SchemaChange::Everything) => true,
        Some(SchemaChange::Objects { kinds, .. }) => kinds.contains(&SchemaObjectKind::Type),
        Some(SchemaChange::Schemas) | None => false,
    }
}

impl TypeSource {
    /// Looks types up on `metadata` from now on. Only the first call counts.
    pub(crate) fn set_metadata(&self, metadata: WeakSession) {
        let _ = self.metadata.set(metadata);
    }

    /// The types in `oids` that the cache or the metadata session knows. Never runs anything on
    /// the session that asks.
    ///
    /// Types the metadata session can't see are left out, and the driver reads them as types it
    /// doesn't know, whose values arrive as text: a type created in the user's uncommitted
    /// transaction, or every type while the metadata session is lost or closed, or the lookup
    /// fails. A
    /// lookup still waiting for its turn on the metadata session when `control` is canceled is
    /// canceled too.
    pub(crate) async fn look_up(&self, control: &Control, oids: Vec<Oid>) -> Vec<Type> {
        let mut found = Vec::with_capacity(oids.len());
        let mut missing = Vec::new();
        let generation = {
            let cache = self.lock();
            for oid in oids {
                match cache.types.get(&oid) {
                    Some(ty) => found.push(ty.clone()),
                    None => missing.push(oid),
                }
            }
            cache.generation
        };
        if missing.is_empty() {
            return found;
        }
        let Some(metadata) = self.metadata.get().and_then(WeakSession::upgrade) else {
            return found;
        };
        let wanted = missing.clone();
        let mut lookup =
            pin!(metadata.run(move |client| async move { fetch(&client, &wanted).await }));
        let catalog = tokio::select! {
            biased;
            () = control.canceled() => {
                lookup.cancel();
                return found;
            }
            catalog = &mut lookup => catalog,
        };
        match catalog {
            Ok(catalog) => {
                let types = build(&missing, &catalog);
                self.store(generation, &types);
                found.extend(types);
            }
            Err(_) => {
                tracing::warn!("could not look up result types; their values arrive as text");
            }
        }
        found
    }

    /// Remembers `types`, found by a lookup that started at `generation` of the cache, unless
    /// the types were forgotten since: the lookup may have read them as they were before.
    fn store(&self, generation: u64, types: &[Type]) {
        let mut cache = self.lock();
        if cache.generation == generation {
            for ty in types {
                cache.types.insert(ty.oid(), ty.clone());
            }
        }
    }

    /// Forgets every type found before, as the user refreshes the schema: another session may
    /// have added or renamed an enum's labels, which keeps its OID. The next statement that
    /// needs a type looks it up again, and a lookup still running isn't remembered. Runs
    /// nothing on any session.
    pub(crate) fn forget(&self) {
        self.lock().forget();
    }

    /// Forgets every type found before, after the session ran a statement that can change
    /// types ([`changes_types`]), such as `ALTER TYPE ... ADD VALUE`: the next statement that
    /// needs one looks it up again. They are forgotten once more when the session's transaction
    /// ends ([`TypeSource::transaction_is`]), since the metadata session only sees the change
    /// once it commits.
    pub(crate) fn types_changed(&self) {
        let mut cache = self.lock();
        cache.forget();
        cache.changed_in_transaction = true;
    }

    /// Whether [`TypeSource::transaction_is`] has something to do: the session changed types
    /// since it was last idle.
    pub(crate) fn waits_for_transaction_end(&self) -> bool {
        self.lock().changed_in_transaction
    }

    /// Tells the source the session's transaction state after an operation or a statement.
    /// Once no transaction is open after the session changed types, the types found while the
    /// change was invisible to the metadata session are forgotten.
    pub(crate) fn transaction_is(&self, state: TransactionState) {
        let mut cache = self.lock();
        if cache.changed_in_transaction && !state.is_open() {
            cache.forget();
            cache.changed_in_transaction = false;
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Cache> {
        // Every state of the cache is consistent: nothing to repair after a panic.
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many times the types were forgotten.
    #[cfg(test)]
    pub(crate) fn generation(&self) -> u64 {
        self.lock().generation
    }

    /// Puts `ty` in the cache, as if a lookup had found it.
    #[cfg(test)]
    pub(crate) fn remember(&self, ty: Type) {
        self.lock().types.insert(ty.oid(), ty);
    }
}

#[cfg(test)]
mod tests;
