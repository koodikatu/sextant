//! PostgreSQL connectivity, introspection and query execution.
//!
//! All PostgreSQL-specific code lives in this crate (see ADR 0001 and ADR 0002).

pub mod connect;

#[cfg(feature = "test-support")]
pub mod test_support;
