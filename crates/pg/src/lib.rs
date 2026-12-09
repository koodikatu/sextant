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
//!
//! Scripts run with [`Session::execute`], which streams what each statement returns as
//! [`Event`]s:
//!
//! ```no_run
//! # async fn example(connection: sextant_pg::Connection) {
//! use sextant_pg::Event;
//! use sextant_pg::sql::Script;
//!
//! let mut execution = connection.user().execute(Script::new("SELECT 1; SELECT 2"));
//! while let Some(event) = execution.next().await {
//!     if let Event::Rows { statement, rows } = event {
//!         println!("statement {statement}: {} more rows", rows.len());
//!     }
//! }
//! # }
//! ```

pub mod complete;
pub mod connect;
pub mod ddl;
pub mod edit;
mod error;
mod execute;
pub mod introspect;
pub mod lexer;
mod operation;
mod runtime;
mod session;
mod socket;
pub mod sql;
pub mod tls;
mod type_lookup;
pub mod value;
mod wire;

#[cfg(feature = "test-support")]
pub mod test_support;

pub use connect::{ChannelBinding, ConfigError, ConnectParams};
pub use error::{ConnectError, ConnectProblem, LostReason, Notice, QueryError, ServerError};
pub use execute::{Completion, Event, ExecuteOptions, Execution, Failure, Outcome};
pub use introspect::Introspector;
pub use operation::{CancelHandle, Operation};
pub use runtime::Runtime;
pub use session::{Connection, Health, Session, SessionKind, TextRow, TransactionWatch};
pub use tls::{ChannelBindingProblem, Encryption, TlsError, Verification};
pub use value::{Decoder, Format, RowDecoder, resolve_time_zone};
