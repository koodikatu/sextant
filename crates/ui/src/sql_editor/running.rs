//! Running the editor's statements on its connection: the statement at the cursor, the
//! selection or the whole script, with progress, cancel, and errors that point at the problem.
//!
//! The editor builds a [`Script`] from its text (the statement splitter decides where
//! statements are), starts it through a [`ScriptExecutor`], and follows the engine's events in
//! a [`RunModel`] for its status line. The events go on to the workspace's results panel, which
//! shows the rows; the editor only watches them pass ([`Observed`]). While the panel holds the
//! events, cancel goes through the panel, which may have stopped reading at its fetch limit.
//!
//! Error positions are offsets into the text as it was when the run started. The editor marks
//! every statement of the run with a tracked range when it starts, so a later error still lands
//! on the right place after the user typed elsewhere in the meantime.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::base::input::{
    RangeDecoration, RangeDecorationCollection, RangeDecorationStyle, Rope, TextDecoration,
    TextDecorationCollection,
};
use gpui_kit::{
    App, Context, Focusable as _, HighlightStyle, SharedString, Task, UnderlineStyle, WeakEntity,
    Window,
};
use jiff::tz::TimeZone;
use sextant_core::connection::ProfileId;
use sextant_pg::sql::Script;
use sextant_pg::sql::changes::{SchemaChange, schema_change};
use sextant_pg::{Event, QueryError};

use super::SqlEditor;
use super::run::{Observed, RunModel, ScriptEvents, StatementError, read_to_end};
use crate::connections::{SessionState, manager};
use crate::queries::{StatementOutcome, record_statement};
use crate::results::ResultsPanel;
use crate::results::editing::{EditBackend, ManagerBackend};
use crate::results::export::Rerun;
use crate::safety::Stopped;
use crate::schema_model::existing_schema_model;
use crate::t;
use crate::theme::{ActiveTokens as _, scale};
use crate::workspace::ReplaceResults;

/// How long the statements of a run stay highlighted after it starts.
pub const FLASH_DURATION: Duration = Duration::from_millis(600);
/// How often the elapsed time of a running script is redrawn.
pub const TICK_INTERVAL: Duration = Duration::from_millis(100);

/// Whether an editor's connection can run a script now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Readiness {
    /// The connection is open.
    Open,
    /// The connection is being opened.
    Connecting,
    /// The connection is not open, or waits for the user's password.
    Closed,
    /// Opening the connection failed, or it was lost. The text says why.
    Failed(SharedString),
    /// The saved connection no longer exists.
    Missing,
}

/// A script that started, and the session's time zone, which the results show timestamps in.
pub struct Started {
    /// The script's events.
    pub events: Box<dyn ScriptEvents>,
    /// The session's time zone.
    pub time_zone: TimeZone,
    /// Where changes to the results go, to edit them in place; `None` keeps them read-only.
    pub edits: Option<Rc<dyn EditBackend>>,
}

/// Where an editor's scripts run. The app runs them on the user session of the editor's
/// connection ([`ManagerExecutor`]); tests use a scripted one.
pub trait ScriptExecutor: 'static {
    /// Whether `connection` can run a script now.
    fn readiness(&self, connection: &ProfileId, cx: &App) -> Readiness;

    /// Starts opening `connection`, asking for its password in `window` if needed.
    fn connect(&self, connection: &ProfileId, window: &mut Window, cx: &mut App);

    /// Starts `script` on `connection`, which is open. `None` if it isn't.
    fn execute(&self, connection: &ProfileId, script: Script, cx: &mut App) -> Option<Started>;
}

/// Runs scripts on the user session of connections the connection manager opened.
pub struct ManagerExecutor;

impl ScriptExecutor for ManagerExecutor {
    fn readiness(&self, connection: &ProfileId, cx: &App) -> Readiness {
        let manager = manager(cx);
        let manager = manager.read(cx);
        let Some(profile) = manager.profile(connection) else {
            return Readiness::Missing;
        };
        match manager.state(connection) {
            Some(SessionState::Open(_)) => Readiness::Open,
            Some(SessionState::Connecting) => Readiness::Connecting,
            Some(SessionState::Failed(failure)) => Readiness::Failed(failure.title(profile, cx)),
            Some(SessionState::Lost(_)) => {
                Readiness::Failed(t!(cx, "run-connection-lost", name = profile.name.as_str()))
            }
            None => Readiness::Closed,
        }
    }

    fn connect(&self, connection: &ProfileId, window: &mut Window, cx: &mut App) {
        let origin = Some(window.window_handle());
        manager(cx).update(cx, |manager, cx| {
            manager.open(connection.clone(), None, origin, cx).detach();
        });
    }

    /// Runs with the connection's auto-commit setting: with it off, the first statement opens
    /// a transaction that waits for a commit.
    fn execute(&self, connection: &ProfileId, script: Script, cx: &mut App) -> Option<Started> {
        let manager = manager(cx);
        let options = manager.read(cx).execute_options(connection);
        let edits = ManagerBackend::shared(connection.clone());
        let connection = manager.read(cx).connection(connection)?;
        let session = connection.user();
        let script = crate::results::with_fetch_size(script, cx);
        Some(Started {
            events: Box::new(session.execute_with(script, options)),
            time_zone: session.time_zone(),
            edits: Some(edits),
        })
    }
}

/// Something the editor tells the user about running, in place of the run's status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunNotice {
    /// The editor has no connection to run on.
    NoConnection,
    /// The cursor is not on a statement.
    NoStatement,
    /// The selection or the script has no statement, only comments or white space.
    NothingToRun,
    /// A script is still running in this editor.
    AlreadyRunning,
    /// The editor's saved connection was deleted.
    ConnectionMissing,
    /// The connection could not be opened. The text says why.
    ConnectFailed(SharedString),
    /// The safety checks stopped the script: the user declined to run its destructive
    /// statements, or the read-only connection refused it.
    Stopped(Stopped),
    /// The script would replace results whose row changes were not applied, and the user
    /// chose to keep them, or to review them first.
    ChangesKept,
}

impl RunNotice {
    /// The notice in words.
    pub fn message(&self, cx: &App) -> SharedString {
        match self {
            Self::NoConnection => t!(cx, "run-notice-no-connection"),
            Self::NoStatement => t!(cx, "run-notice-no-statement"),
            Self::NothingToRun => t!(cx, "run-notice-nothing-to-run"),
            Self::AlreadyRunning => t!(cx, "run-notice-already-running"),
            Self::ConnectionMissing => t!(cx, "run-notice-connection-missing"),
            Self::ConnectFailed(reason) => reason.clone(),
            Self::Stopped(Stopped::Declined) => t!(cx, "run-notice-declined"),
            Self::Stopped(Stopped::Refused) => t!(cx, "run-notice-refused"),
            Self::ChangesKept => t!(cx, "run-notice-changes-kept"),
        }
    }
}

/// The run going on in an editor, or the last one.
pub(super) struct ActiveRun {
    /// Tells the run's events apart from those of an earlier run.
    id: u64,
    pub(super) model: RunModel,
    /// Cancels the script.
    cancel: Box<dyn Fn()>,
    /// The results panel that reads the script's events, and whether it still holds them.
    shown_in: Option<(WeakEntity<ResultsPanel>, Rc<Cell<bool>>)>,
    /// The editor's text when the run started.
    text: Rope,
    /// The connection it runs on.
    connection: ProfileId,
    /// What each statement changes in the schema, if it is DDL; taken once it succeeds.
    schema_changes: Vec<Option<SchemaChange>>,
    /// What the statements that succeeded changed in the schema, told to the schema model
    /// when the script ends.
    changed: Vec<SchemaChange>,
    /// What the query history learns about the run.
    history: RunHistory,
    /// Redraws the elapsed time while the script runs.
    _ticker: Option<Task<()>>,
    /// Reads the events when the editor is not in a workspace, so no results panel does.
    _reader: Option<Task<()>>,
}

/// An editor that closes while its script runs cancels the script: nothing would show its
/// results, and it would hold the session.
impl Drop for ActiveRun {
    fn drop(&mut self) {
        if !self.model.is_ended() {
            (self.cancel)();
        }
    }
}

/// What the query history needs to know about a run's statements as they go.
struct RunHistory {
    /// The connection the script runs on.
    connection: ProfileId,
    /// Each statement's text.
    sql: Vec<String>,
    /// When the running statement started, by the executor's clock and the wall clock.
    started: Option<(Instant, SystemTime)>,
    /// Whether the running statement returns rows (columns came), rather than only a count.
    returns_rows: bool,
}

impl RunHistory {
    /// Follows `event`; when a statement finished, records it. `now` is when it happened.
    fn follow(&mut self, event: &Event, now: Instant, cx: &mut App) {
        match event {
            Event::Started { .. } => {
                self.started = Some((now, SystemTime::now()));
                self.returns_rows = false;
            }
            Event::Columns { .. } => self.returns_rows = true,
            Event::Finished { statement, result } => {
                let (began, executed_at) = self
                    .started
                    .take()
                    .unwrap_or_else(|| (now, SystemTime::now()));
                let (duration, outcome) = match result {
                    Ok(done) => (
                        done.duration,
                        StatementOutcome::Succeeded {
                            rows: if self.returns_rows {
                                done.rows
                            } else {
                                done.rows_affected
                            },
                        },
                    ),
                    Err(failure) => (
                        now.saturating_duration_since(began),
                        match &failure.error {
                            QueryError::Canceled => StatementOutcome::Canceled,
                            error => StatementOutcome::Failed {
                                error: super::run::error_message(error, cx).to_string(),
                            },
                        },
                    ),
                };
                if let Some(sql) = self.sql.get(*statement) {
                    record_statement(&self.connection, sql, executed_at, duration, outcome, cx);
                }
            }
            Event::Rows { .. } | Event::Notice { .. } | Event::Ended(_) => {}
        }
    }
}

/// A script waiting for its connection to open.
pub(super) struct PendingRun {
    connection: ProfileId,
    script: Script,
}

/// The error of the last run, as the editor shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShownError {
    /// The failed statement and its error.
    pub error: StatementError,
    /// Whether the error's place is marked in the editor. It isn't when the statement was
    /// edited or deleted since the run started.
    pub marked: bool,
}

/// The decorations the editor draws for runs, created the first time they are needed.
#[derive(Default)]
pub(super) struct RunDecorations {
    /// The statements of the run that just started, highlighted briefly.
    flash: Option<RangeDecorationCollection>,
    /// The statements of the current run, invisibly, so their ranges follow edits.
    anchors: Option<TextDecorationCollection>,
    /// A frame around the failed statement.
    failed_statement: Option<RangeDecorationCollection>,
    /// A wavy underline where the server located the error.
    error_mark: Option<TextDecorationCollection>,
    /// Ends the flash.
    flash_timer: Option<Task<()>>,
}

/// The state of runs in one editor.
#[derive(Default)]
pub(super) struct Runs {
    pub(super) active: Option<ActiveRun>,
    pub(super) pending: Option<PendingRun>,
    pub(super) notice: Option<RunNotice>,
    pub(super) error: Option<ShownError>,
    pub(super) decorations: RunDecorations,
    next_id: u64,
}

impl SqlEditor {
    /// Runs the selected text, or the statement at the cursor when nothing is selected.
    pub fn run_statement(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let (selection, cursor) = {
            let state = self.editor.read(cx);
            (state.selected_range(), state.cursor())
        };
        let script = if selection.is_empty() {
            match Script::statement_at(text, cursor) {
                Some(script) => script,
                None => return self.notify_run(RunNotice::NoStatement, cx),
            }
        } else {
            Script::selection(text, selection)
        };
        self.start(script, window, cx);
    }

    /// Runs every statement of the script, from the first to the last.
    pub fn run_script(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let script = Script::new(self.text(cx));
        self.start(script, window, cx);
    }

    /// Cancels the running script, or the run waiting for its connection. Returns whether there
    /// was one to cancel.
    pub fn cancel_run(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.runs.pending.take().is_some() {
            cx.notify();
            return true;
        }
        match &mut self.runs.active {
            Some(run) if !run.model.is_ended() => {
                // While the results panel holds the events, it cancels: it may have stopped
                // reading at its fetch limit, and reads on to the end once canceled.
                let panel = run
                    .shown_in
                    .as_ref()
                    .filter(|(_, held)| held.get())
                    .and_then(|(panel, _)| panel.upgrade());
                let canceled = panel
                    .is_some_and(|panel| panel.update(cx, |panel, cx| panel.cancel(window, cx)));
                if !canceled {
                    (run.cancel)();
                }
                run.model.request_cancel();
                cx.notify();
                true
            }
            _ => false,
        }
    }

    /// Whether a script runs, or waits for its connection to open.
    pub fn is_running(&self) -> bool {
        self.runs.pending.is_some()
            || self
                .runs
                .active
                .as_ref()
                .is_some_and(|run| !run.model.is_ended())
    }

    /// Whether a run waits for `connection` to open.
    pub fn is_waiting_for(&self, connection: &ProfileId) -> bool {
        self.runs
            .pending
            .as_ref()
            .is_some_and(|pending| &pending.connection == connection)
    }

    /// The last run, or the one going on.
    pub fn last_run(&self) -> Option<&RunModel> {
        self.runs.active.as_ref().map(|run| &run.model)
    }

    /// What the editor tells the user about the last attempt to run, if anything.
    pub fn run_notice(&self) -> Option<&RunNotice> {
        self.runs.notice.as_ref()
    }

    /// The error of the last run, while it is shown.
    pub fn run_error(&self) -> Option<&ShownError> {
        self.runs.error.as_ref()
    }

    /// The run's state in words, for the status line: the notice if there is one, else the
    /// last run's status, else nothing.
    pub fn run_status(&self, cx: &App) -> SharedString {
        if let Some(notice) = &self.runs.notice {
            return notice.message(cx);
        }
        if let Some(pending) = &self.runs.pending {
            let name = manager(cx)
                .read(cx)
                .profile(&pending.connection)
                .map(|profile| profile.name.clone())
                .unwrap_or_default();
            return t!(cx, "run-status-connecting", name = name);
        }
        match &self.runs.active {
            Some(run) => run.model.status(cx.background_executor().now(), cx),
            None => SharedString::default(),
        }
    }

    /// The ranges the run that started last highlights, while they are highlighted.
    pub fn flashed_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.runs
            .decorations
            .flash
            .as_ref()
            .map(|flash| flash.get_ranges(cx))
            .unwrap_or_default()
    }

    /// Where the error of the last run is marked in the editor's text now: the failed
    /// statement, and the place the server located the error in it, if it did.
    pub fn error_marks(&self, cx: &App) -> (Option<Range<usize>>, Option<Range<usize>>) {
        let decorations = &self.runs.decorations;
        let first = |ranges: Vec<Range<usize>>| ranges.into_iter().next();
        (
            decorations
                .failed_statement
                .as_ref()
                .and_then(|marks| first(marks.get_ranges(cx))),
            decorations
                .error_mark
                .as_ref()
                .and_then(|marks| first(marks.get_ranges(cx))),
        )
    }

    /// Hides the error of the last run, and its marks in the text.
    pub fn dismiss_error(&mut self, cx: &mut Context<Self>) -> bool {
        let shown = self.runs.error.take().is_some();
        self.clear_error_marks(cx);
        cx.notify();
        shown
    }

    /// Moves the cursor to the error of the last run, or to its statement when the server gave
    /// no position, and focuses the editor. Returns whether there was a place to go to.
    pub fn go_to_error(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (statement, at) = self.error_marks(cx);
        let Some(offset) = at.or(statement).map(|range| range.start) else {
            return false;
        };
        self.editor.update(cx, |state, cx| {
            state.set_selected_range(offset..offset, cx);
            state.focus(window, cx);
        });
        true
    }

    fn notify_run(&mut self, notice: RunNotice, cx: &mut Context<Self>) {
        self.runs.notice = Some(notice);
        cx.notify();
    }

    /// Runs `script` on the editor's connection, opening the connection first if needed.
    fn start(&mut self, script: Script, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_running() {
            return self.notify_run(RunNotice::AlreadyRunning, cx);
        }
        let Some(connection) = self.connection.clone() else {
            return self.notify_run(RunNotice::NoConnection, cx);
        };
        if script.statements().is_empty() {
            return self.notify_run(RunNotice::NothingToRun, cx);
        }
        self.runs.notice = None;
        self.dismiss_error(cx);
        self.flash(&script, cx);
        match self.executor.readiness(&connection, cx) {
            Readiness::Open => self.execute(connection, script, window, cx),
            Readiness::Connecting => self.runs.pending = Some(PendingRun { connection, script }),
            Readiness::Closed | Readiness::Failed(_) => {
                self.executor.connect(&connection, window, cx);
                self.runs.pending = Some(PendingRun { connection, script });
            }
            Readiness::Missing => self.runs.notice = Some(RunNotice::ConnectionMissing),
        }
        cx.notify();
    }

    /// Starts the run waiting for its connection, once the connection is open. Called when the
    /// connections change.
    pub(super) fn resume_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = &self.runs.pending else {
            return;
        };
        match self.executor.readiness(&pending.connection, cx) {
            Readiness::Open => {
                if let Some(PendingRun { connection, script }) = self.runs.pending.take() {
                    self.execute(connection, script, window, cx);
                }
            }
            Readiness::Failed(reason) => {
                self.runs.pending = None;
                self.notify_run(RunNotice::ConnectFailed(reason), cx);
            }
            Readiness::Missing => {
                self.runs.pending = None;
                self.notify_run(RunNotice::ConnectionMissing, cx);
            }
            // Still opening, or waiting for the password: the user can cancel the wait.
            Readiness::Connecting | Readiness::Closed => {}
        }
    }

    /// Runs `script` on `connection`, which is open, once the results it replaces may go and
    /// the safety checks let it. Results with row changes that were not applied are replaced
    /// only if the user agrees ([`Workspace::ask_before_replacing_results`]). When the script
    /// doesn't run, the status line says why.
    ///
    /// [`Workspace::ask_before_replacing_results`]: crate::workspace::Workspace::ask_before_replacing_results
    fn execute(
        &mut self,
        connection: ProfileId,
        script: Script,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A confirmation takes the focus: give it back to the editor once it is answered.
        let had_focus = self.editor.focus_handle(cx).contains_focused(window, cx);
        let Some(workspace) = self.workspace.as_ref().and_then(WeakEntity::upgrade) else {
            // No results panel to replace.
            return self.check_and_launch(connection, script, had_focus, window, cx);
        };
        let editor = cx.weak_entity();
        workspace.update(cx, |workspace, cx| {
            workspace.ask_before_replacing_results(window, cx, move |answer, window, cx| {
                editor
                    .update(cx, |this, cx| match answer {
                        ReplaceResults::Replace => {
                            this.check_and_launch(connection, script, had_focus, window, cx)
                        }
                        ReplaceResults::Review => {
                            // The review has the focus now.
                            this.notify_run(RunNotice::ChangesKept, cx);
                        }
                        ReplaceResults::Keep => {
                            this.notify_run(RunNotice::ChangesKept, cx);
                            if had_focus {
                                this.editor.update(cx, |state, cx| state.focus(window, cx));
                            }
                        }
                    })
                    .ok();
            });
        });
    }

    /// Runs `script` on `connection` once the safety checks let it ([`super::guard_script`]).
    /// When they stop it, the status line says why. With `had_focus`, the editor gets the
    /// focus back after a confirmation.
    fn check_and_launch(
        &mut self,
        connection: ProfileId,
        script: Script,
        had_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = cx.weak_entity();
        let declined = editor.clone();
        let checked = script.clone();
        super::guard_script(
            &connection.clone(),
            &checked,
            window,
            cx,
            // The checks may let it run at once, while this editor is being updated: launch it
            // right after.
            move |window, cx| {
                window.defer(cx, move |window, cx| {
                    editor
                        .update(cx, |this, cx| {
                            this.launch(connection, script, window, cx);
                            if had_focus {
                                this.editor.update(cx, |state, cx| state.focus(window, cx));
                            }
                        })
                        .ok();
                });
            },
            move |stopped, window, cx| {
                window.defer(cx, move |window, cx| {
                    declined
                        .update(cx, |this, cx| {
                            this.notify_run(RunNotice::Stopped(stopped), cx);
                            if had_focus {
                                this.editor.update(cx, |state, cx| state.focus(window, cx));
                            }
                        })
                        .ok();
                });
            },
        );
    }

    fn launch(
        &mut self,
        connection: ProfileId,
        script: Script,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_running() {
            return self.notify_run(RunNotice::AlreadyRunning, cx);
        }
        let Some(started) = self.executor.execute(&connection, script.clone(), cx) else {
            return self.notify_run(RunNotice::NothingToRun, cx);
        };
        let history = RunHistory {
            sql: script
                .statements()
                .iter()
                .map(|statement| script.sql(statement).to_owned())
                .collect(),
            connection: connection.clone(),
            started: None,
            returns_rows: false,
        };
        self.runs.next_id += 1;
        let id = self.runs.next_id;
        let now = cx.background_executor().now();
        self.anchor(&script, cx);
        let cancel = started.events.canceler();
        let editor = cx.weak_entity();
        let mut async_window = window.to_async(cx);
        let observer = move |event: &Event| {
            editor
                .update_in(&mut async_window, |this, window, cx| {
                    this.on_event(id, event, window, cx)
                })
                .ok();
        };
        let foreground = cx.foreground_executor().clone();
        let events = Observed::new(started.events, observer, move |rest, observer| {
            foreground.spawn(read_to_end(rest, observer)).detach();
        });
        let held = events.held();
        let workspace = self.workspace.as_ref().and_then(WeakEntity::upgrade);
        let (shown_in, reader) = match workspace {
            Some(workspace) => {
                let panel = workspace.update(cx, |workspace, cx| {
                    workspace.show_results(events, started.time_zone, started.edits, window, cx)
                });
                // An export of all rows runs its statement again, on the same connection.
                let executor = self.executor.clone();
                let on = connection.clone();
                let rerun: Rerun = Rc::new(move |script, cx| {
                    executor
                        .execute(&on, script, cx)
                        .map(|started| started.events)
                });
                if let Some(shown) = panel.upgrade() {
                    shown.update(cx, |panel, _| panel.set_rerun(script.clone(), rerun));
                }
                (Some((panel, held)), None)
            }
            // Not in a workspace: the editor reads the events itself.
            None => {
                let events: Box<dyn ScriptEvents> = Box::new(events);
                let reader = cx
                    .foreground_executor()
                    .spawn(read_to_end(events, Box::new(|_| {})));
                (None, Some(reader))
            }
        };
        let ticker = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK_INTERVAL).await;
                let running = this.update(cx, |this, cx| {
                    cx.notify();
                    this.runs
                        .active
                        .as_ref()
                        .is_some_and(|run| run.id == id && !run.model.is_ended())
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        });
        let schema_changes = script
            .statements()
            .iter()
            .map(|statement| schema_change(script.sql(statement)))
            .collect();
        self.runs.active = Some(ActiveRun {
            id,
            model: RunModel::new(&script, now),
            cancel,
            shown_in,
            text: self.editor.read(cx).text().clone(),
            connection,
            schema_changes,
            changed: Vec::new(),
            history,
            _ticker: Some(ticker),
            _reader: reader,
        });
        tracing::debug!(statements = script.statements().len(), "running a script");
        cx.notify();
    }

    fn on_event(&mut self, id: u64, event: &Event, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let Some(run) = self.runs.active.as_mut().filter(|run| run.id == id) else {
            return;
        };
        run.model.apply(event, now, clock);
        if let Event::Finished {
            statement,
            result: Ok(_),
        } = event
            && let Some(change) = run
                .schema_changes
                .get_mut(*statement)
                .and_then(Option::take)
        {
            run.changed.push(change);
        }
        run.history.follow(event, now, cx);
        if matches!(event, Event::Ended(_)) {
            run._ticker = None;
            // The schema model loads what the DDL changed: once committed, so the metadata
            // session sees it.
            let changed = std::mem::take(&mut run.changed);
            if !changed.is_empty()
                && let Some(model) = existing_schema_model(&run.connection, cx)
            {
                model.update(cx, |model, cx| model.schema_changed(changed, cx));
            }
        }
        let failed = matches!(event, Event::Finished { result: Err(_), .. })
            .then(|| run.model.error().cloned())
            .flatten();
        if let Some(error) = failed {
            self.show_error(error, window, cx);
        }
        cx.notify();
    }

    /// Shows a statement's error: marks it in the text if its place is known, and moves the
    /// cursor there if the text hasn't changed since the run started.
    fn show_error(&mut self, error: StatementError, _: &mut Window, cx: &mut Context<Self>) {
        let unchanged = self
            .runs
            .active
            .as_ref()
            .is_some_and(|run| *self.editor.read(cx).text() == run.text);
        let statement = self.anchored(error.statement, cx);
        let at = match (&statement, error.position) {
            (Some(statement), Some(position)) => {
                let original = error.range.start;
                let within = position.offset.saturating_sub(original);
                Some(statement.start + within)
            }
            _ => None,
        };
        let marked = statement.is_some();
        if let Some(statement) = statement {
            self.mark_error(statement, at, cx);
        }
        if unchanged && let Some(offset) = at.or(Some(error.range.start)) {
            self.editor.update(cx, |state, cx| {
                state.set_selected_range(offset..offset, cx);
            });
        }
        self.runs.error = Some(ShownError { error, marked });
    }

    /// Marks the failed statement with a frame, and the error's place with a wavy underline.
    fn mark_error(&mut self, statement: Range<usize>, at: Option<usize>, cx: &mut Context<Self>) {
        let tokens = *cx.tokens();
        let text = self.editor.read(cx).text().to_string();
        let frame = RangeDecoration::new(statement.clone())
            .with_style(RangeDecorationStyle::Frame)
            .with_color(tokens.status_danger.into());
        let underline = at.map(|offset| {
            let range = error_token(&text, offset, &statement);
            TextDecoration::new(
                range,
                HighlightStyle {
                    underline: Some(UnderlineStyle {
                        thickness: scale::SIZE_BORDER,
                        color: Some(tokens.status_danger.into()),
                        wavy: true,
                    }),
                    background_color: Some(tokens.status_danger_soft.into()),
                    ..HighlightStyle::default()
                },
            )
        });
        let decorations = &mut self.runs.decorations;
        set_ranges(
            &self.editor,
            &mut decorations.failed_statement,
            vec![frame],
            cx,
        );
        set_text(
            &self.editor,
            &mut decorations.error_mark,
            underline.into_iter().collect(),
            cx,
        );
    }

    fn clear_error_marks(&mut self, cx: &mut Context<Self>) {
        let decorations = &mut self.runs.decorations;
        if let Some(marks) = &decorations.failed_statement {
            marks.clear(cx);
        }
        if let Some(marks) = &decorations.error_mark {
            marks.clear(cx);
        }
    }

    /// Highlights the statements of a run that starts, briefly.
    fn flash(&mut self, script: &Script, cx: &mut Context<Self>) {
        let color = cx.tokens().accent_soft;
        let ranges = script
            .statements()
            .iter()
            .map(|statement| {
                RangeDecoration::new(statement.range.clone())
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(color.into())
            })
            .collect();
        set_ranges(&self.editor, &mut self.runs.decorations.flash, ranges, cx);
        self.runs.decorations.flash_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FLASH_DURATION).await;
            this.update(cx, |this, cx| {
                if let Some(flash) = &this.runs.decorations.flash {
                    flash.clear(cx);
                }
            })
            .ok();
        }));
    }

    /// Marks the statements of a run that starts with invisible decorations, which follow the
    /// edits made while it runs.
    fn anchor(&mut self, script: &Script, cx: &mut Context<Self>) {
        let anchors = script
            .statements()
            .iter()
            .map(|statement| {
                TextDecoration::new(statement.range.clone(), HighlightStyle::default())
            })
            .collect();
        set_text(
            &self.editor,
            &mut self.runs.decorations.anchors,
            anchors,
            cx,
        );
    }

    /// Where statement `index` of the current run is in the text now, if it still has the
    /// length it had when the run started: then its text is the same, and an error position
    /// in it maps exactly.
    fn anchored(&self, index: usize, cx: &App) -> Option<Range<usize>> {
        let run = self.runs.active.as_ref()?;
        let original = run.model.statements();
        let ranges = self.runs.decorations.anchors.as_ref()?.get_ranges(cx);
        if ranges.len() != original.len() {
            // A statement was deleted: the ranges no longer line up with the statements.
            return None;
        }
        let (now, then) = (ranges.get(index)?, original.get(index)?);
        (now.len() == then.len()).then(|| now.clone())
    }
}

/// Replaces the ranges of a range decoration collection, creating it on first use.
fn set_ranges(
    editor: &gpui_kit::Entity<gpui_kit::base::input::EditorState>,
    collection: &mut Option<RangeDecorationCollection>,
    decorations: Vec<RangeDecoration>,
    cx: &mut App,
) {
    match collection {
        Some(collection) => collection.set(decorations, cx),
        None => {
            *collection = Some(editor.update(cx, |state, cx| {
                state.create_range_decorations_collection(decorations, cx)
            }));
        }
    }
}

/// Replaces the ranges of a text decoration collection, creating it on first use.
fn set_text(
    editor: &gpui_kit::Entity<gpui_kit::base::input::EditorState>,
    collection: &mut Option<TextDecorationCollection>,
    decorations: Vec<TextDecoration>,
    cx: &mut App,
) {
    match collection {
        Some(collection) => collection.set(decorations, cx),
        None => {
            *collection = Some(editor.update(cx, |state, cx| {
                state.create_decorations_collection(decorations, cx)
            }));
        }
    }
}

/// The part of `text` to underline for an error at `offset` in `statement`: the word there, or
/// the character there, or, at the end of the statement ("syntax error at end of input"), the
/// character before it.
pub fn error_token(text: &str, offset: usize, statement: &Range<usize>) -> Range<usize> {
    let end = statement.end.min(text.len());
    let start = statement.start.min(end);
    let mut offset = offset.clamp(start, end);
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    match text[offset..end].chars().next() {
        Some(c) if is_word(c) => {
            let length = text[offset..end]
                .find(|c: char| !is_word(c))
                .unwrap_or(end - offset);
            offset..offset + length
        }
        Some(c) => offset..offset + c.len_utf8(),
        None => match text[start..offset].chars().next_back() {
            Some(c) => offset - c.len_utf8()..offset,
            None => offset..offset,
        },
    }
}

/// The time of day now, for "at 14:03:12" in the status line.
fn clock() -> SharedString {
    jiff::ZonedDateTime::now()
        .strftime("%H:%M:%S")
        .to_string()
        .into()
}

#[cfg(test)]
mod tests;
