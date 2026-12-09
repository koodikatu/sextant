//! PostgreSQL connectivity, introspection and query execution.
//!
//! All PostgreSQL-specific code lives in this crate (see ADR 0001 and ADR 0002). Everything
//! runs on the crate's own [`Runtime`]; the UI starts work there and gets [`Operation`]s back,
//! which it awaits on its own executor and can cancel.
//!
//! ```no_run
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! use sextant_pg::{ConnectParams, Runtime};
//!
//! let runtime = Runtime::new()?;
//! let connection = runtime
//!     .connect(ConnectParams::new("localhost", 5432, "shop", "app"))
//!     .await?;
//! let running = connection.user().query_text("SELECT pg_sleep(60)");
//! running.cancel(); // sends a PostgreSQL cancel request
//! assert!(running.await.is_err());
//! # Ok(())
//! # }
//! ```

pub mod connect;
mod error;
mod execute;
pub mod introspect;
mod operation;
mod runtime;
mod session;
pub mod sql;
pub mod tls;
pub mod value;

#[cfg(feature = "test-support")]
pub mod test_support;

pub use connect::{ConfigError, ConnectParams};
pub use error::{ConnectError, LostReason, Notice, QueryError, ServerError};
pub use execute::{Completion, Event, Execution, Failure, Outcome};
pub use introspect::Introspector;
pub use operation::{CancelHandle, Operation};
pub use runtime::Runtime;
pub use session::{Connection, Health, Session, SessionKind, TextRow};
pub use tls::{Encryption, TlsError, Verification};
pub use value::{Decoder, Format, RowDecoder, resolve_time_zone};
