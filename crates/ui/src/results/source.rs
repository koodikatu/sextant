//! Where a results panel reads a script's events from.

use std::future::Future;
use std::pin::Pin;

use sextant_pg::{Event, Execution};

/// The events of a running script, read one at a time, and a way to cancel it.
///
/// [`Execution`] is the real source. The trait lets the panel's tests feed it events they
/// make up, without a server.
pub trait ScriptEvents: 'static {
    /// The next event; `None` after the last.
    fn next(&mut self) -> Pin<Box<dyn Future<Output = Option<Event>> + '_>>;

    /// A function that cancels the script, usable while [`ScriptEvents::next`] is awaited
    /// elsewhere.
    fn canceler(&self) -> Box<dyn Fn()>;
}

impl ScriptEvents for Execution {
    fn next(&mut self) -> Pin<Box<dyn Future<Output = Option<Event>> + '_>> {
        Box::pin(Execution::next(self))
    }

    fn canceler(&self) -> Box<dyn Fn()> {
        let handle = self.cancel_handle();
        Box::new(move || handle.cancel())
    }
}
