//! The Tokio runtime that all PostgreSQL work runs on (ADR 0002).

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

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
    handle: RuntimeHandle,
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
            handle: RuntimeHandle::new(runtime.handle().clone()),
            runtime: Some(runtime),
        })
    }

    /// Opens a connection: the user's session and the metadata session.
    ///
    /// Cancelling the operation abandons the attempt.
    pub fn connect(&self, params: ConnectParams) -> Operation<Connection, ConnectError> {
        session::connect(&self.handle, params)
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // Before anything is torn down: work that fails from here on failed because the
        // runtime stopped, whatever error the shutdown made it see.
        self.handle.stop();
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

/// Where PostgreSQL work runs: the runtime's Tokio handle, and whether the runtime is stopping.
///
/// Dropping a Tokio runtime drops its tasks in no particular order. When a connection's task goes
/// first, an operation still running on that connection wakes up to a closed connection and
/// fails with an error that blames the server. Everything that reports why work ended checks
/// [`RuntimeHandle::is_stopped`] first, so a stopped runtime is always reported as one.
#[derive(Clone, Debug)]
pub(crate) struct RuntimeHandle {
    tokio: tokio::runtime::Handle,
    stopped: Arc<AtomicBool>,
}

impl RuntimeHandle {
    pub(crate) fn new(tokio: tokio::runtime::Handle) -> Self {
        Self {
            tokio,
            stopped: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The Tokio handle to spawn work on.
    pub(crate) fn tokio(&self) -> &tokio::runtime::Handle {
        &self.tokio
    }

    /// Whether the runtime has started to stop. Once true, it stays true.
    pub(crate) fn is_stopped(&self) -> bool {
        // Pairs with the store in `stop`, which happens before the runtime drops any task.
        self.stopped.load(Ordering::Acquire)
    }

    /// Marks the runtime as stopping. Called before the Tokio runtime shuts down.
    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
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

    #[test]
    fn dropping_the_runtime_marks_it_stopped() {
        let runtime = Runtime::new().unwrap();
        let handle = runtime.handle.clone();
        assert!(!handle.is_stopped());
        drop(runtime);
        assert!(handle.is_stopped());
    }
}
