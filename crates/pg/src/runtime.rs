//! The Tokio runtime that all PostgreSQL work runs on (ADR 0002).

use std::io;

use crate::connect::ConnectParams;
use crate::error::ConnectError;
use crate::operation::Operation;
use crate::session::{self, Connection};

/// Worker threads for PostgreSQL I/O. The work is network-bound, so a few threads serve many
/// connections.
const WORKER_THREADS: usize = 2;

/// The runtime that runs every connection, query and cancel request, off the UI thread.
///
/// Create one when the app starts and keep it until the app quits. Its methods return
/// [`Operation`]s, which any executor can await: the UI never runs Tokio itself. Dropping the
/// runtime stops its threads without waiting; operations still running end with a
/// "runtime stopped" error.
pub struct Runtime {
    runtime: Option<tokio::runtime::Runtime>,
}

impl Runtime {
    /// Starts the runtime's worker threads.
    pub fn new() -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(WORKER_THREADS)
            .thread_name("sextant-pg")
            .enable_all()
            .build()?;
        Ok(Self {
            runtime: Some(runtime),
        })
    }

    /// Opens a connection: the user's session and the metadata session.
    ///
    /// Cancelling the operation abandons the attempt.
    pub fn connect(&self, params: ConnectParams) -> Operation<Connection, ConnectError> {
        session::connect(self.handle(), params)
    }

    fn handle(&self) -> &tokio::runtime::Handle {
        match &self.runtime {
            Some(runtime) => runtime.handle(),
            // Only `drop` takes the runtime out.
            None => unreachable_runtime(),
        }
    }
}

#[expect(
    clippy::panic,
    reason = "the runtime is only taken out in `drop`, after which no method can be called"
)]
fn unreachable_runtime() -> ! {
    panic!("the PostgreSQL runtime is gone")
}

impl Drop for Runtime {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            // Never block: the runtime may be dropped on the UI thread or inside async code.
            runtime.shutdown_background();
        }
    }
}

impl std::fmt::Debug for Runtime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runtime").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn can_be_dropped_inside_async_code() {
        let outer = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        outer.block_on(async {
            let runtime = Runtime::new().unwrap();
            drop(runtime);
        });
    }
}
