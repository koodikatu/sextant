//! What the editor knows about the script it runs: which statement runs, for how long, how many
//! rows came back, and how the script ended.
//!
//! [`RunModel`] is plain state, fed with the query engine's [`Event`]s, so it is tested without
//! a window or a server. [`ScriptEvents`] is where the events come from: the engine's
//! [`Execution`], or a scripted source in tests. [`Observed`] lets the results panel read the
//! events while the editor sees each one pass.

use std::future::Future;
use std::ops::Range;
use std::pin::Pin;
use std::time::{Duration, Instant};

use gpui_kit::{App, SharedString};
use sextant_core::query::TextPosition;
use sextant_pg::sql::Script;
use sextant_pg::{Completion, Event, Execution, Failure, Outcome, QueryError, ServerError};

use crate::t;

/// The events of a running script, read one at a time, and a way to cancel it.
///
/// [`Execution`] is the real source. The trait lets tests feed events they make up, without a
/// server.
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

/// Sees each event of a script as it passes.
pub type Observer = Box<dyn FnMut(&Event)>;

/// Reads the events left after a reader stopped early, showing each to the observer.
type Drain = Box<dyn FnOnce(Box<dyn ScriptEvents>, Observer)>;

/// A script's events with an observer that sees each one before it is passed on. Whoever reads
/// them, the results panel or the editor itself, the editor's [`RunModel`] follows along.
///
/// If the reader drops it before the last event, the rest is read and only observed, so the
/// observer still learns how the script ended.
pub struct Observed {
    inner: Option<Box<dyn ScriptEvents>>,
    observer: Option<Observer>,
    /// Reads what is left after the reader dropped the events.
    drain: Option<Drain>,
    ended: bool,
}

impl Observed {
    /// `events`, shown to `observer` as they are read. `drain` gets what is left if the reader
    /// stops early; it should read the rest, showing each event to the observer it is given.
    pub fn new(
        events: Box<dyn ScriptEvents>,
        observer: impl FnMut(&Event) + 'static,
        drain: impl FnOnce(Box<dyn ScriptEvents>, Observer) + 'static,
    ) -> Self {
        Self {
            inner: Some(events),
            observer: Some(Box::new(observer)),
            drain: Some(Box::new(drain)),
            ended: false,
        }
    }
}

impl ScriptEvents for Observed {
    fn next(&mut self) -> Pin<Box<dyn Future<Output = Option<Event>> + '_>> {
        Box::pin(async move {
            let event = match self.inner.as_mut() {
                Some(inner) => inner.next().await,
                None => None,
            };
            match &event {
                Some(event) => {
                    self.ended = matches!(event, Event::Ended(_));
                    if let Some(observer) = self.observer.as_mut() {
                        observer(event);
                    }
                }
                None => self.ended = true,
            }
            event
        })
    }

    fn canceler(&self) -> Box<dyn Fn()> {
        match &self.inner {
            Some(inner) => inner.canceler(),
            None => Box::new(|| {}),
        }
    }
}

impl Drop for Observed {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        if let (Some(inner), Some(observer), Some(drain)) =
            (self.inner.take(), self.observer.take(), self.drain.take())
        {
            drain(inner, observer);
        }
    }
}

/// Reads `events` to the end, showing each to `observer`.
pub async fn read_to_end(mut events: Box<dyn ScriptEvents>, mut observer: Observer) {
    while let Some(event) = events.next().await {
        observer(&event);
    }
}

/// Where a run is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Started, but no statement runs yet: the session is busy with something else.
    Waiting,
    /// A statement runs.
    Running {
        /// The statement's index in the script.
        statement: usize,
    },
    /// The script ended.
    Ended(Outcome),
}

/// A statement that failed, with where its error is in the editor's text as it was when the
/// script started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatementError {
    /// The statement's index in the script.
    pub statement: usize,
    /// How many statements the script had.
    pub of: usize,
    /// The statement's range in the text.
    pub range: Range<usize>,
    /// Why it failed.
    pub error: QueryError,
    /// Where the server located the error, if it did.
    pub position: Option<TextPosition>,
}

impl StatementError {
    /// The server's error, if the server reported one.
    pub fn server(&self) -> Option<&ServerError> {
        match &self.error {
            QueryError::Server(server) => Some(server),
            _ => None,
        }
    }
}

/// One run of a script: what has happened so far.
#[derive(Clone, Debug)]
pub struct RunModel {
    /// Where each statement is in the editor's text, as it was when the run started.
    statements: Vec<Range<usize>>,
    started: Instant,
    ended: Option<Instant>,
    /// The wall-clock time the run ended, already formatted for the status line.
    ended_at: Option<SharedString>,
    phase: Phase,
    /// Rows returned so far by the running statement.
    rows: u64,
    /// The statement that finished last, and how.
    last: Option<(usize, Completion)>,
    /// Whether the last statement that finished returned rows (columns came), rather than only a
    /// row count.
    last_returned_rows: bool,
    returns_rows: bool,
    error: Option<StatementError>,
    cancel_requested: bool,
}

impl RunModel {
    /// A run of `script`, started at `now`.
    pub fn new(script: &Script, now: Instant) -> Self {
        Self {
            statements: script
                .statements()
                .iter()
                .map(|statement| statement.range.clone())
                .collect(),
            started: now,
            ended: None,
            ended_at: None,
            phase: Phase::Waiting,
            rows: 0,
            last: None,
            last_returned_rows: false,
            returns_rows: false,
            error: None,
            cancel_requested: false,
        }
    }

    /// Takes in what just happened. `now` is the time it happened; `clock` gives the wall-clock
    /// time, for the status line, and is called once, when the script ends.
    pub fn apply(&mut self, event: &Event, now: Instant, clock: impl FnOnce() -> SharedString) {
        match event {
            Event::Started { statement } => {
                self.phase = Phase::Running {
                    statement: *statement,
                };
                self.rows = 0;
                self.returns_rows = false;
            }
            Event::Columns { .. } => self.returns_rows = true,
            Event::Rows { rows, .. } => self.rows += rows.len() as u64,
            Event::Notice { .. } => {}
            Event::Finished { statement, result } => match result {
                Ok(done) => {
                    self.last = Some((*statement, *done));
                    self.last_returned_rows = self.returns_rows;
                }
                Err(failure) => self.fail(*statement, failure),
            },
            Event::Ended(outcome) => {
                self.phase = Phase::Ended(outcome.clone());
                self.ended = Some(now);
                self.ended_at = Some(clock());
            }
        }
    }

    fn fail(&mut self, statement: usize, failure: &Failure) {
        if failure.error == QueryError::Canceled {
            return;
        }
        self.error = Some(StatementError {
            statement,
            of: self.statements.len(),
            range: self.statements.get(statement).cloned().unwrap_or_default(),
            error: failure.error.clone(),
            position: failure.position,
        });
    }

    /// Records that the user asked to cancel the run.
    pub fn request_cancel(&mut self) {
        if !self.is_ended() {
            self.cancel_requested = true;
        }
    }

    /// Where the run is.
    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// Whether the script has ended.
    pub fn is_ended(&self) -> bool {
        matches!(self.phase, Phase::Ended(_))
    }

    /// The statements' ranges in the editor's text, as it was when the run started.
    pub fn statements(&self) -> &[Range<usize>] {
        &self.statements
    }

    /// The statement that failed, if one did.
    pub fn error(&self) -> Option<&StatementError> {
        self.error.as_ref()
    }

    /// How long the run took, or has taken until `now` while it runs.
    pub fn elapsed(&self, now: Instant) -> Duration {
        self.ended
            .unwrap_or(now)
            .saturating_duration_since(self.started)
    }

    /// The run's state in words, for the status line.
    pub fn status(&self, now: Instant, cx: &App) -> SharedString {
        let total = self.statements.len();
        let elapsed = duration_text(self.elapsed(now), cx);
        let at = self.ended_at.clone().unwrap_or_default();
        match &self.phase {
            _ if self.cancel_requested && !self.is_ended() => {
                t!(cx, "run-status-canceling", elapsed = elapsed.to_string())
            }
            Phase::Waiting => t!(cx, "run-status-waiting", elapsed = elapsed.to_string()),
            Phase::Running { statement } => t!(
                cx,
                "run-status-running",
                statement = statement + 1,
                total = total,
                rows = self.rows,
                elapsed = elapsed.to_string()
            ),
            Phase::Ended(Outcome::Completed) => self.completed(total, elapsed, at, cx),
            Phase::Ended(Outcome::Failed { statement }) => t!(
                cx,
                "run-status-failed",
                statement = statement + 1,
                total = total,
                elapsed = elapsed.to_string(),
                at = at.to_string()
            ),
            Phase::Ended(Outcome::Canceled) => t!(
                cx,
                "run-status-canceled",
                elapsed = elapsed.to_string(),
                at = at.to_string()
            ),
            Phase::Ended(Outcome::Interrupted(error)) => t!(
                cx,
                "run-status-interrupted",
                reason = error_message(error, cx).to_string(),
                at = at.to_string()
            ),
        }
    }

    fn completed(
        &self,
        total: usize,
        elapsed: SharedString,
        at: SharedString,
        cx: &App,
    ) -> SharedString {
        let elapsed = elapsed.to_string();
        let at = at.to_string();
        match self.last {
            None => t!(cx, "run-status-nothing", at = at),
            Some(_) if total > 1 => t!(
                cx,
                "run-status-script-done",
                total = total,
                elapsed = elapsed,
                at = at
            ),
            Some((_, done)) if self.last_returned_rows => t!(
                cx,
                "run-status-rows",
                rows = done.rows,
                elapsed = elapsed,
                at = at
            ),
            Some((_, done)) => t!(
                cx,
                "run-status-affected",
                rows = done.rows_affected,
                elapsed = elapsed,
                at = at
            ),
        }
    }
}

/// A duration as the status line shows it: milliseconds under a second, then seconds with
/// tenths, then minutes and seconds.
pub fn duration_text(duration: Duration, cx: &App) -> SharedString {
    let millis = duration.as_millis();
    if millis < 1000 {
        let millis = u64::try_from(millis).unwrap_or(u64::MAX);
        return t!(cx, "run-duration-ms", ms = millis);
    }
    let tenths = millis / 100;
    if tenths < 600 {
        let seconds = format!("{}.{}", tenths / 10, tenths % 10);
        return t!(cx, "run-duration-s", seconds = seconds);
    }
    let seconds = u64::try_from(millis / 1000).unwrap_or(u64::MAX);
    t!(
        cx,
        "run-duration-min",
        minutes = seconds / 60,
        seconds = seconds % 60
    )
}

/// What went wrong, in words. A server error is its message; the rest are described.
pub fn error_message(error: &QueryError, cx: &App) -> SharedString {
    match error {
        QueryError::Server(server) => server.message.clone().into(),
        QueryError::Canceled => t!(cx, "run-error-canceled"),
        QueryError::ConnectionLost => t!(cx, "run-error-connection-lost"),
        QueryError::RuntimeStopped => t!(cx, "run-error-runtime-stopped"),
        QueryError::Protocol(detail) => {
            t!(cx, "run-error-protocol", detail = detail.as_str())
        }
        _ => t!(cx, "run-error-other"),
    }
}

#[cfg(test)]
mod tests;
