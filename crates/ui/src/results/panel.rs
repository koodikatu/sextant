//! The results panel entity: reads a script's events, keeps a tab per result, and maps the
//! grid commands onto the active result.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::base::input::Copy as InputCopy;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::table::{DataTable, TableEvent, TableState};
use gpui_kit::component::{
    ActiveTheme as _, FocusableExt as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::{
    App, AppContext as _, AsyncApp, ClipboardItem, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, Role, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    TestSupportExt as _, Window, div, font, prelude::FluentBuilder as _,
};
use sextant_core::query::Column;
use sextant_core::results::CopyFormat;
use sextant_core::value::TimeZone;
use sextant_pg::sql::safety::{only_reads, source_table};
use sextant_pg::sql::{Script, StatementKind};
use sextant_pg::{Completion, Event, Failure, Outcome, QueryError, Session};

use super::export::{
    self, ExportChoices, ExportDialog, ExportEnd, ExportFailure, ExportForm, ExportRequest,
    ExportRows, ExportSource, Progress, Rerun, ResultInfo, file_stem_for_table,
};
use super::grid::ResultGrid;
use super::selection::{Cell, Motion};
use super::set::{FetchState, ResultSet};
use super::source::ScriptEvents;
use super::{
    CancelQuery, CopyAsCsv, CopyAsJson, CopyAsSqlValues, CopyWithHeaders, FetchMore, FilterRows,
    FitColumn, KEY_CONTEXT, MoveDown, MoveLeft, MovePageDown, MovePageUp, MoveRight, MoveToBottom,
    MoveToRowEnd, MoveToRowStart, MoveToTop, MoveUp, NarrowColumn, NextResult, OpenCellViewer,
    PreviousResult, SelectAll, SelectDown, SelectLeft, SelectPageDown, SelectPageUp, SelectRight,
    SelectRows, SelectToBottom, SelectToRowEnd, SelectToRowStart, SelectToTop, SelectUp,
    SortByColumn, WidenColumn, viewer,
};
use crate::settings;
use crate::theme::{ActiveTokens as _, scale};

/// How many rows a result holds before fetching pauses, and how many more each "fetch more"
/// adds, unless set otherwise with [`ResultsPanel::set_fetch_limit`].
pub const DEFAULT_FETCH_LIMIT: usize = 100_000;

/// One result's tab.
struct ResultTab {
    table: Entity<TableState<ResultGrid>>,
    /// The sorting or filtering running in the background, if any.
    ordering: Option<Task<()>>,
    _subscriptions: [Subscription; 3],
}

impl ResultTab {
    fn statement(&self, cx: &App) -> usize {
        self.table.read(cx).delegate().set().statement()
    }
}

/// The script being shown.
struct Run {
    time_zone: TimeZone,
    cancel: Box<dyn Fn()>,
    /// The script's events while the panel doesn't read them, because a result reached the
    /// fetch limit.
    parked: Option<Box<dyn ScriptEvents>>,
    /// The statement running now.
    current: Option<usize>,
    /// The last statement that finished, and how.
    last: Option<(usize, Result<Completion, Failure>)>,
    canceling: bool,
    outcome: Option<Outcome>,
    notices: usize,
}

/// An export that runs.
struct ExportRun {
    /// Tells its end apart from an earlier export's.
    id: u64,
    path: PathBuf,
    /// How many rows it writes, when that is known: the rows shown.
    total: Option<u64>,
    progress: Rc<Progress>,
    _task: Task<()>,
}

/// The results panel: one tab per result of the script it shows.
pub struct ResultsPanel {
    focus_handle: FocusHandle,
    tabs: Vec<ResultTab>,
    active: usize,
    run: Option<Run>,
    fetch_limit: usize,
    char_width: Pixels,
    filter: Entity<InputState>,
    reader: Option<Task<()>>,
    /// The script shown, and how to run its statements again, for exports of all rows.
    rerun: Option<(Script, Rerun)>,
    export: Option<ExportRun>,
    export_choices: ExportChoices,
    last_export: Option<(PathBuf, ExportEnd)>,
    next_export: u64,
    _filter_events: Subscription,
}

impl ResultsPanel {
    /// An empty panel.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::t!(cx, "results-filter-placeholder"))
        });
        let filter_events = cx.subscribe_in(&filter, window, Self::on_filter_event);
        let mono = font(cx.theme().mono_font_family.clone());
        let text_system = window.text_system();
        let char_width = text_system
            .em_advance(text_system.resolve_font(&mono), scale::TEXT_MONO)
            .ok()
            .filter(|width| *width > Pixels::ZERO)
            .unwrap_or(scale::SIZE_GRID_CHAR);
        ResultsPanel {
            focus_handle: cx.focus_handle(),
            tabs: Vec::new(),
            active: 0,
            run: None,
            fetch_limit: DEFAULT_FETCH_LIMIT,
            char_width,
            filter,
            reader: None,
            rerun: None,
            export: None,
            export_choices: ExportChoices::default(),
            last_export: None,
            next_export: 0,
            _filter_events: filter_events,
        }
    }

    /// How many rows a result holds before fetching pauses.
    pub fn fetch_limit(&self) -> usize {
        self.fetch_limit
    }

    /// Sets how many rows a result holds before fetching pauses, for the next script.
    pub fn set_fetch_limit(&mut self, limit: usize) {
        self.fetch_limit = limit.max(1);
    }

    /// Runs `script` on `session` and shows its results as they arrive, in place of what was
    /// shown. Rows come in batches of the result fetch size setting in effect now.
    pub fn run(
        &mut self,
        session: &Session,
        script: Script,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let execution = session.execute(with_fetch_size(script.clone(), cx));
        self.show(execution, session.time_zone(), window, cx);
        let session = session.clone();
        let rerun: Rerun = Rc::new(move |script, cx| {
            let events: Box<dyn ScriptEvents> =
                Box::new(session.execute(with_fetch_size(script, cx)));
            Some(events)
        });
        self.set_rerun(script, rerun);
    }

    /// Lets an export of the results shown run their statement again, to export all its rows:
    /// `script` is the script shown, and `rerun` runs one of its statements where it ran. A
    /// new script shown forgets it.
    pub fn set_rerun(&mut self, script: Script, rerun: Rerun) {
        self.rerun = Some((script, rerun));
    }

    /// Shows the results of a script as they arrive, in place of what was shown. A script
    /// still running is canceled. Timestamps with time zone are shown in `time_zone`, the
    /// session's.
    pub fn show(
        &mut self,
        events: impl ScriptEvents,
        time_zone: TimeZone,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stop(cx);
        self.tabs.clear();
        self.active = 0;
        self.rerun = None;
        self.run = Some(Run {
            time_zone,
            cancel: events.canceler(),
            parked: None,
            current: None,
            last: None,
            canceling: false,
            outcome: None,
            notices: 0,
        });
        self.filter
            .update(cx, |filter, cx| filter.set_value("", window, cx));
        self.read(Box::new(events), window, cx);
        cx.notify();
    }

    /// Stops showing the current script: cancels it if it runs, and stops reading it.
    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(run) = &mut self.run
            && run.outcome.is_none()
        {
            (run.cancel)();
            run.canceling = true;
        }
        // Dropping the reader and the parked events leaves the canceled script to end on its
        // own; its remaining events are dropped.
        self.reader = None;
        if let Some(run) = &mut self.run {
            run.parked = None;
        }
        cx.notify();
    }

    fn read(
        &mut self,
        mut events: Box<dyn ScriptEvents>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reader = Some(cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = events.next().await {
                match this.update_in(cx, |this, window, cx| this.apply(event, window, cx)) {
                    Ok(true) => {}
                    Ok(false) => {
                        // A result reached the fetch limit: stop reading, which makes the
                        // server wait, until more rows are fetched or the script is canceled.
                        let _ = this.update(cx, |this, cx| {
                            if let Some(run) = &mut this.run {
                                run.parked = Some(events);
                            }
                            cx.notify();
                        });
                        return;
                    }
                    Err(_) => return,
                }
            }
        }));
    }

    /// Applies one event. Returns whether to go on reading.
    fn apply(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mut paused = false;
        match event {
            Event::Started { statement } => {
                if let Some(run) = &mut self.run {
                    run.current = Some(statement);
                }
            }
            Event::Columns { statement, columns } => {
                self.add_result(statement, columns, window, cx)
            }
            Event::Rows { statement, rows } => {
                if let Some(index) = self.tab_index(statement, cx) {
                    paused = self.tabs[index].table.update(cx, |table, cx| {
                        let grid = table.delegate_mut();
                        grid.set_mut().push(rows);
                        if grid.measure_widths() {
                            table.refresh(cx);
                        }
                        cx.notify();
                        table.delegate().set().is_paused()
                    });
                    self.schedule_order(index, cx);
                }
            }
            Event::Notice { .. } => {
                if let Some(run) = &mut self.run {
                    run.notices += 1;
                }
            }
            Event::Finished { statement, result } => {
                if let Some(index) = self.tab_index(statement, cx) {
                    let fetch = match &result {
                        Ok(done) => FetchState::Complete {
                            duration: done.duration,
                        },
                        Err(failure) if failure.error == QueryError::Canceled => {
                            FetchState::Canceled
                        }
                        Err(_) => FetchState::Failed,
                    };
                    self.tabs[index].table.update(cx, |table, cx| {
                        let grid = table.delegate_mut();
                        grid.set_mut().finish(fetch);
                        if grid.measure_widths() {
                            table.refresh(cx);
                        }
                        cx.notify();
                    });
                }
                if let Some(run) = &mut self.run {
                    run.current = None;
                    run.last = Some((statement, result));
                }
            }
            Event::Ended(outcome) => {
                if let Some(run) = &mut self.run {
                    run.outcome = Some(outcome);
                    run.current = None;
                }
            }
        }
        cx.notify();
        let canceling = self.run.as_ref().is_some_and(|run| run.canceling);
        !paused || canceling
    }

    fn add_result(
        &mut self,
        statement: usize,
        columns: Arc<[Column]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = &self.run else {
            return;
        };
        let set = ResultSet::new(statement, columns, self.fetch_limit);
        let grid = ResultGrid::new(
            set,
            self.char_width,
            run.time_zone.clone(),
            self.focus_handle.clone(),
        );
        let table = cx.new(|cx| {
            TableState::new(grid, window, cx)
                .row_selectable(false)
                .col_selectable(false)
                .cell_selectable(false)
                .col_movable(false)
                .col_resizable(true)
                .sortable(true)
                .loop_selection(false)
        });
        let widths = cx.subscribe(&table, |_, table, event: &TableEvent, cx| {
            if let TableEvent::ColumnWidthsChanged(widths) = event {
                table.update(cx, |table, _| table.delegate_mut().set_table_widths(widths));
            }
        });
        // A click on a header sorts inside the table; the sorting runs from here.
        let sorts = cx.observe(&table, move |this, _, cx| {
            if let Some(index) = this.tab_index(statement, cx) {
                this.schedule_order(index, cx);
            }
        });
        // The panel handles the grid's keys, so focus never stays on the table itself.
        let table_focus = table.focus_handle(cx);
        let focus = cx.on_focus(&table_focus, window, |this, window, cx| {
            this.focus_handle.focus(window, cx);
        });
        self.tabs.push(ResultTab {
            table,
            ordering: None,
            _subscriptions: [widths, sorts, focus],
        });
    }

    fn tab_index(&self, statement: usize, cx: &App) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.statement(cx) == statement)
    }

    /// Starts sorting or filtering the result at `index` in the background, if its shown order
    /// is out of date and nothing runs for it yet.
    fn schedule_order(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        if tab.ordering.is_some() {
            return;
        }
        let Some((job, time_zone)) = tab.table.update(cx, |table, _| {
            let grid = table.delegate_mut();
            let time_zone = grid.display().time_zone().clone();
            grid.set_mut().order_job().map(|job| (job, time_zone))
        }) else {
            return;
        };
        let table = tab.table.clone();
        let statement = tab.statement(cx);
        tab.ordering = Some(cx.spawn(async move |this, cx| {
            let done = cx
                .background_spawn(async move { job.run(&time_zone) })
                .await;
            table.update(cx, |table, cx| {
                table.delegate_mut().set_mut().finish_order(done);
                cx.notify();
            });
            let _ = this.update(cx, |this, cx| {
                if let Some(index) = this.tab_index(statement, cx) {
                    this.tabs[index].ordering = None;
                    this.schedule_order(index, cx);
                }
                cx.notify();
            });
        }));
    }

    /// The tab shown now.
    fn active_tab(&self) -> Option<&ResultTab> {
        self.tabs.get(self.active)
    }

    /// How many results the script returned so far.
    pub fn result_count(&self) -> usize {
        self.tabs.len()
    }

    /// The index of the result shown, if any.
    pub fn active_result(&self) -> Option<usize> {
        (self.active < self.tabs.len()).then_some(self.active)
    }

    /// Reads the grid of the result shown.
    pub fn read_active<R>(&self, cx: &App, f: impl FnOnce(&ResultGrid) -> R) -> Option<R> {
        self.active_tab()
            .map(|tab| f(tab.table.read(cx).delegate()))
    }

    /// The table of the result at `index`, for tests and for the views that embed it.
    pub fn table(&self, index: usize) -> Option<&Entity<TableState<ResultGrid>>> {
        self.tabs.get(index).map(|tab| &tab.table)
    }

    /// Whether a script is running: started and not yet ended.
    pub fn is_running(&self) -> bool {
        self.run.as_ref().is_some_and(|run| run.outcome.is_none())
    }

    /// Whether reading is paused because a result reached the fetch limit.
    pub fn is_paused(&self) -> bool {
        self.run.as_ref().is_some_and(|run| run.parked.is_some())
    }

    /// How the script ended, once it has.
    pub fn outcome(&self) -> Option<&Outcome> {
        self.run.as_ref()?.outcome.as_ref()
    }

    /// How many notices the script raised.
    pub fn notices(&self) -> usize {
        self.run.as_ref().map_or(0, |run| run.notices)
    }

    /// Cancels the running script. The rows fetched so far stay. Returns whether there was
    /// anything to cancel.
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(run) = &mut self.run else {
            return false;
        };
        if run.outcome.is_some() || run.canceling {
            return false;
        }
        (run.cancel)();
        run.canceling = true;
        // Read on to the end, so the canceled statements report how they ended.
        if let Some(parked) = run.parked.take() {
            self.read(parked, window, cx);
        }
        cx.notify();
        true
    }

    /// Fetches more rows of the result that stopped at the fetch limit: as many again as the
    /// limit. Returns whether fetching resumed.
    pub fn fetch_more(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(run) = &mut self.run else {
            return false;
        };
        let Some(parked) = run.parked.take() else {
            return false;
        };
        let more = self.fetch_limit;
        let index = run
            .current
            .and_then(|statement| self.tab_index(statement, cx));
        let resumed = index.is_none_or(|index| {
            self.tabs[index].table.update(cx, |table, cx| {
                let resumed = table.delegate_mut().set_mut().fetch_more(more);
                cx.notify();
                resumed
            })
        });
        if let Some(index) = index {
            self.schedule_order(index, cx);
        }
        if resumed {
            self.read(parked, window, cx);
        } else if let Some(run) = &mut self.run {
            run.parked = Some(parked);
        }
        cx.notify();
        resumed
    }

    /// Shows the result at `index`.
    pub fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.active = index;
        let filter = self
            .read_active(cx, |grid| {
                grid.set().filter().unwrap_or_default().to_owned()
            })
            .unwrap_or_default();
        self.filter
            .update(cx, |input, cx| input.set_value(filter, window, cx));
        cx.notify();
    }

    fn cycle_result(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.tabs.len();
        if count > 1 {
            let next = if forward {
                (self.active + 1) % count
            } else {
                (self.active + count - 1) % count
            };
            self.activate(next, window, cx);
        }
    }

    /// Moves the cursor of the result shown, extending the selection with `extend`, and
    /// scrolls it into view.
    pub fn move_cursor(&mut self, motion: Motion, extend: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        tab.table.update(cx, |table, cx| {
            let page = table.visible_range().rows().len().saturating_sub(1).max(1);
            let motion = match motion {
                Motion::PageUp(_) => Motion::PageUp(page),
                Motion::PageDown(_) => Motion::PageDown(page),
                motion => motion,
            };
            let set = table.delegate_mut().set_mut();
            let (rows, columns) = (set.shown(), set.columns().len());
            let before = set.selection().cursor();
            set.selection_mut().apply(motion, extend, rows, columns);
            let after = set.selection().cursor();
            reveal(table, before, after, cx);
        });
    }

    fn update_selection(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut super::Selection)) {
        if let Some(tab) = self.active_tab() {
            tab.table.update(cx, |table, cx| {
                f(table.delegate_mut().set_mut().selection_mut());
                cx.notify();
            });
        }
    }

    /// Copies the selection of the result shown to the clipboard, in `format`. Large
    /// selections are formatted in the background.
    pub fn copy(&mut self, format: CopyFormat, cx: &mut Context<Self>) {
        let Some((job, time_zone)) = self
            .read_active(cx, |grid| {
                grid.set()
                    .copy_job(format)
                    .map(|job| (job, grid.display().time_zone().clone()))
            })
            .flatten()
        else {
            return;
        };
        cx.spawn(async move |_, cx| {
            let text = cx
                .background_spawn(async move { job.run(&time_zone) })
                .await;
            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
        })
        .detach();
    }

    /// Opens the cell viewer on the value under the cursor.
    pub fn open_cell_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((column, value, time_zone)) = self
            .read_active(cx, |grid| {
                let set = grid.set();
                let cursor = set
                    .selection()
                    .clamped(set.shown(), set.columns().len())
                    .cursor();
                let column = set.columns().get(cursor.column)?.clone();
                let value = set.value(cursor)?.clone();
                Some((column, value, grid.display().time_zone().clone()))
            })
            .flatten()
        else {
            return;
        };
        viewer::open(&column, &value, &time_zone, window, cx);
    }

    /// What the export dialog needs to know about the result shown.
    pub fn export_info(&self, cx: &App) -> Option<ResultInfo> {
        let set = self.active_tab()?.table.read(cx).delegate().set();
        let sql = self.statement_sql(set.statement());
        Some(ResultInfo {
            shown: set.shown(),
            filtered: set.filter().is_some(),
            complete: matches!(set.fetch_state(), FetchState::Complete { .. }),
            open: set.fetch_state().is_open(),
            can_rerun: sql.is_some_and(only_reads),
            table: sql.and_then(source_table),
        })
    }

    /// The SQL of the statement at `statement` in the script shown, if it can run on its own.
    fn statement_sql(&self, statement: usize) -> Option<&str> {
        let (script, _) = self.rerun.as_ref()?;
        let found = script.statements().get(statement)?;
        (found.kind == StatementKind::Sql).then(|| script.sql(found))
    }

    /// Opens the export dialog for the result shown. When there is no result, or an export
    /// runs, a notification says so instead.
    pub fn open_export(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ExportDialog>> {
        let refusal = if self.export.is_some() {
            Some(crate::t!(cx, "results-export-busy"))
        } else if self.active_tab().is_none() {
            Some(crate::t!(cx, "results-export-nothing"))
        } else {
            None
        };
        if let Some(message) = refusal {
            window.push_notification(
                Notification::new()
                    .with_type(NotificationType::Info)
                    .message(message),
                cx,
            );
            return None;
        }
        let info = self.export_info(cx)?;
        let stem = match info.table.as_deref() {
            Some(table) => file_stem_for_table(table),
            None => crate::t!(cx, "results-export-file-name").to_string(),
        };
        let home = std::env::home_dir();
        let form = ExportForm::new(info, &self.export_choices, &stem, home.as_deref());
        Some(export::open_dialog(cx.weak_entity(), form, window, cx))
    }

    /// The export choices the next export dialog starts from.
    pub fn export_choices(&self) -> &ExportChoices {
        &self.export_choices
    }

    /// Remembers the choices of an export, for the next export dialog.
    pub fn remember_export_choices(&mut self, choices: ExportChoices) {
        self.export_choices = choices;
    }

    /// Starts exporting the result shown, as `request` says, and returns whether it started:
    /// not while another export runs or when no result is shown. To export all rows, the
    /// statement runs again, once the script shown is canceled if it still runs, so the session
    /// is free for it; it doesn't start when its connection is closed, or when the statement
    /// may change data.
    pub fn start_export(
        &mut self,
        request: ExportRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.export.is_some() {
            return false;
        }
        let Some((statement, time_zone, shown)) = self.read_active(cx, |grid| {
            (
                grid.set().statement(),
                grid.display().time_zone().clone(),
                grid.set().shown_rows(),
            )
        }) else {
            return false;
        };
        let (source, total) = match request.rows {
            ExportRows::Fetched => {
                let (rows, positions) = shown;
                let total = positions.len() as u64;
                (ExportSource::Fetched { rows, positions }, Some(total))
            }
            ExportRows::All => {
                let Some(sql) = self
                    .statement_sql(statement)
                    .filter(|sql| only_reads(sql))
                    .map(str::to_owned)
                else {
                    return false;
                };
                let Some(rerun) = self.rerun.as_ref().map(|(_, rerun)| rerun.clone()) else {
                    return false;
                };
                if self.is_running() {
                    self.cancel(window, cx);
                }
                let Some(events) = rerun(Script::new(sql), cx) else {
                    window.push_notification(
                        Notification::new()
                            .with_type(NotificationType::Error)
                            .message(crate::t!(
                                cx,
                                "results-export-failed",
                                reason = error_text(&QueryError::ConnectionLost, cx).to_string()
                            )),
                        cx,
                    );
                    return false;
                };
                (ExportSource::Query(events), None)
            }
        };
        self.next_export += 1;
        let id = self.next_export;
        let progress = Rc::new(Progress::default());
        let path = request.path.clone();
        let format = request.format;
        let task = cx.spawn_in(window, {
            let progress = progress.clone();
            let path = path.clone();
            async move |this, cx| {
                // Only a file the export created is removed when it fails: never one that
                // was there and could not be opened.
                let created = Arc::new(AtomicBool::new(false));
                let open = {
                    let (path, created) = (path.clone(), created.clone());
                    move || {
                        let file = File::create(&path)?;
                        created.store(true, Ordering::Relaxed);
                        Ok(BufWriter::new(file))
                    }
                };
                let weak = this.clone();
                let notify = move |cx: &mut AsyncApp| {
                    weak.update(cx, |_, cx| cx.notify()).ok();
                };
                let end =
                    export::run(source, format, time_zone, open, &progress, &notify, cx).await;
                if !matches!(end, ExportEnd::Done { .. }) && created.load(Ordering::Relaxed) {
                    // A partial file is of no use.
                    let path = path.clone();
                    cx.background_spawn(async move {
                        if let Err(error) = std::fs::remove_file(&path) {
                            tracing::warn!(%error, "could not remove a canceled export's file");
                        }
                    })
                    .await;
                }
                this.update_in(cx, |this, window, cx| {
                    this.finish_export(id, end, window, cx)
                })
                .ok();
            }
        });
        self.export = Some(ExportRun {
            id,
            path,
            total,
            progress,
            _task: task,
        });
        cx.notify();
        true
    }

    fn finish_export(
        &mut self,
        id: u64,
        end: ExportEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.export.take_if(|run| run.id == id) else {
            return;
        };
        let file = run
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let note = match &end {
            ExportEnd::Done { rows } => {
                let folder = run.path.clone();
                Notification::new()
                    .with_type(NotificationType::Success)
                    .message(crate::t!(
                        cx,
                        "results-export-done",
                        rows = *rows,
                        file = file
                    ))
                    .action(move |_, _, cx| {
                        let folder = folder.clone();
                        Button::new("results-export-show")
                            .label(crate::t!(cx, "results-export-show-in-folder"))
                            .on_click(move |_, _, cx| cx.reveal_path(&folder))
                    })
            }
            ExportEnd::Canceled => Notification::new()
                .with_type(NotificationType::Info)
                .message(crate::t!(cx, "results-export-canceled")),
            ExportEnd::Failed(failure) => Notification::new()
                .with_type(NotificationType::Error)
                .message(crate::t!(
                    cx,
                    "results-export-failed",
                    reason = export_failure_text(failure, cx).to_string()
                )),
        };
        window.push_notification(note, cx);
        self.last_export = Some((run.path, end));
        cx.notify();
    }

    /// Cancels the running export. The partly written file is removed. Returns whether there
    /// was one to cancel.
    pub fn cancel_export(&mut self, cx: &mut Context<Self>) -> bool {
        match &self.export {
            Some(run) if !run.progress.is_canceled() => {
                run.progress.cancel();
                cx.notify();
                true
            }
            _ => false,
        }
    }

    /// Whether an export runs.
    pub fn is_exporting(&self) -> bool {
        self.export.is_some()
    }

    /// The file of the last export that ended, and how it ended.
    pub fn last_export(&self) -> Option<(&Path, &ExportEnd)> {
        self.last_export
            .as_ref()
            .map(|(path, end)| (path.as_path(), end))
    }

    /// The running export's progress in words, for the header.
    pub fn export_status(&self, cx: &App) -> Option<SharedString> {
        let run = self.export.as_ref()?;
        let rows = run.progress.written();
        Some(if run.progress.is_canceled() {
            crate::t!(cx, "results-export-canceling")
        } else {
            match run.total {
                Some(total) => {
                    crate::t!(cx, "results-export-progress-of", rows = rows, total = total)
                }
                None => crate::t!(cx, "results-export-progress", rows = rows),
            }
        })
    }

    /// Cycles the sort of the cursor's column: ascending, descending, unsorted.
    pub fn sort_by_cursor_column(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        tab.table.update(cx, |table, cx| {
            let set = table.delegate_mut().set_mut();
            let column = set.selection().cursor().column;
            if column < set.columns().len() {
                set.cycle_sort(column);
                table.refresh(cx);
                cx.notify();
            }
        });
        self.schedule_order(self.active, cx);
    }

    /// Shows only the rows of the result shown that contain `text`.
    pub fn set_filter(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        tab.table.update(cx, |table, cx| {
            table.delegate_mut().set_mut().set_filter(text);
            cx.notify();
        });
        self.schedule_order(self.active, cx);
    }

    fn on_filter_event(
        &mut self,
        filter: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let text = filter.read(cx).value();
                self.set_filter(&text, cx);
            }
            InputEvent::PressEnter { .. } => self.focus_handle.focus(window, cx),
            InputEvent::Focus | InputEvent::Blur => {}
        }
    }

    fn resize_cursor_column(
        &mut self,
        delta: Option<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        tab.table.update(cx, |table, cx| {
            let column = table.delegate().set().selection().cursor().column;
            match delta {
                Some(delta) => {
                    table.delegate_mut().resize_column(column, delta);
                    table.refresh(cx);
                }
                None => {
                    table.fit_col(column + 1, window, cx);
                }
            }
            cx.notify();
        });
    }

    /// The fetch state of the result shown, in words, for the status line.
    pub fn status(&self, cx: &App) -> SharedString {
        let Some(run) = &self.run else {
            return SharedString::default();
        };
        if let Some(text) = self.read_active(cx, |grid| result_status(grid.set(), cx)) {
            return text;
        }
        match (&run.outcome, &run.last) {
            (None, _) => crate::t!(cx, "results-status-running"),
            (Some(Outcome::Canceled), _) => crate::t!(cx, "results-status-canceled"),
            (Some(Outcome::Interrupted(error)), _) => {
                crate::t!(
                    cx,
                    "results-status-interrupted",
                    reason = error_text(error, cx).to_string()
                )
            }
            (Some(_), Some((_, Ok(done)))) => crate::t!(
                cx,
                "results-status-statement-done",
                rows = done.rows_affected,
                duration = duration_text(done.duration, cx).to_string()
            ),
            (Some(_), _) => crate::t!(cx, "results-status-done"),
        }
    }

    /// The error that ended the script, in words, if it failed.
    pub fn error(&self, cx: &App) -> Option<SharedString> {
        let run = self.run.as_ref()?;
        match (&run.outcome, &run.last) {
            (Some(Outcome::Failed { statement }), Some((_, Err(failure)))) => Some(crate::t!(
                cx,
                "results-error-statement",
                statement = statement + 1,
                message = error_text(&failure.error, cx).to_string()
            )),
            _ => None,
        }
    }
}

/// `script`, fetching rows in batches of the result fetch size setting (`results.fetch_size`).
pub fn with_fetch_size(script: Script, cx: &App) -> Script {
    let rows = usize::try_from(settings::get(cx).fetch_size).unwrap_or(usize::MAX);
    script.with_batch_rows(rows)
}

/// Scrolls the table so the cursor, which moved from `before` to `after`, is in view.
fn reveal(
    table: &mut TableState<ResultGrid>,
    before: Cell,
    after: Cell,
    cx: &mut Context<TableState<ResultGrid>>,
) {
    let strategy = if after.row > before.row {
        ScrollStrategy::Bottom
    } else {
        ScrollStrategy::Top
    };
    table
        .vertical_scroll_handle
        .scroll_to_item(after.row, strategy);
    table.scroll_to_col(after.column + 1, cx);
    cx.notify();
}

/// The status of one result: how many rows, and how far fetching got.
fn result_status(set: &ResultSet, cx: &App) -> SharedString {
    let rows = set.fetched();
    let fetch = match set.fetch_state() {
        FetchState::Streaming => crate::t!(cx, "results-status-streaming", rows = rows),
        FetchState::Paused => crate::t!(cx, "results-status-paused", rows = rows),
        FetchState::Complete { duration } => crate::t!(
            cx,
            "results-status-complete",
            rows = rows,
            duration = duration_text(duration, cx).to_string()
        ),
        FetchState::Canceled => crate::t!(cx, "results-status-canceled-after", rows = rows),
        FetchState::Failed => crate::t!(cx, "results-status-failed-after", rows = rows),
    };
    if set.is_ordering() {
        crate::t!(
            cx,
            "results-status-with-note",
            status = fetch.to_string(),
            note = crate::t!(cx, "results-status-sorting").to_string()
        )
    } else if set.filter().is_some() {
        crate::t!(
            cx,
            "results-status-with-note",
            status = fetch.to_string(),
            note = crate::t!(cx, "results-status-matching", shown = set.shown()).to_string()
        )
    } else {
        fetch
    }
}

/// A duration in words: milliseconds below a second, seconds with one decimal above.
fn duration_text(duration: Duration, cx: &App) -> SharedString {
    let millis = duration.as_millis();
    if millis < 1000 {
        crate::t!(cx, "results-duration-ms", ms = millis as u64)
    } else {
        let tenths = millis / 100;
        crate::t!(
            cx,
            "results-duration-s",
            seconds = format!("{}.{}", tenths / 10, tenths % 10)
        )
    }
}

/// Why an export failed, in words.
fn export_failure_text(failure: &ExportFailure, cx: &App) -> SharedString {
    match failure {
        ExportFailure::Write(reason) => reason.clone().into(),
        ExportFailure::Query(error) => error_text(error, cx),
        ExportFailure::NoResult => crate::t!(cx, "results-export-no-result"),
    }
}

/// A query error in words. The server's own message is shown as it is.
fn error_text(error: &QueryError, cx: &App) -> SharedString {
    match error {
        QueryError::Server(server) => server.message.clone().into(),
        QueryError::Canceled => crate::t!(cx, "results-error-canceled"),
        QueryError::ConnectionLost => crate::t!(cx, "results-error-connection-lost"),
        QueryError::RuntimeStopped => crate::t!(cx, "results-error-runtime-stopped"),
        _ => crate::t!(cx, "results-error-protocol"),
    }
}

impl Focusable for ResultsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ResultsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let status = self.status(cx);
        let error = self.error(cx);
        let running = self.is_running();
        let paused = self.is_paused();
        let has_results = !self.tabs.is_empty();
        let export_status = self.export_status(cx);

        let header = h_flex()
            .flex_none()
            .h(scale::SIZE_PANE_HEADER)
            .px(scale::SPACE_MD)
            .gap(scale::SPACE_MD)
            .border_b(scale::SIZE_BORDER)
            .border_color(tokens.border_subtle)
            .text_color(tokens.text_muted)
            .child(crate::t!(cx, "results-title"))
            .when(self.tabs.len() > 1, |header| {
                let tabs = (0..self.tabs.len()).map(|index| {
                    Tab::new().label(crate::t!(cx, "results-tab", number = index + 1))
                });
                header.child(
                    TabBar::new("results-tabs")
                        .small()
                        .children(tabs)
                        .selected_index(self.active)
                        .on_click(cx.listener(|this, index: &usize, window, cx| {
                            this.activate(*index, window, cx);
                        })),
                )
            })
            .child(
                div()
                    .id("results-status")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(status.clone())
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(status),
            )
            .when_some(export_status, |header, export_status| {
                header
                    .child(
                        div()
                            .id("results-export-status")
                            .test_support()
                            .role(Role::Status)
                            .aria_label(export_status.clone())
                            .flex_none()
                            .whitespace_nowrap()
                            .child(export_status),
                    )
                    .child(
                        Button::new("results-export-stop")
                            .label(crate::t!(cx, "results-export-stop"))
                            .small()
                            .ghost()
                            .tab_stop(false)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cancel_export(cx);
                            })),
                    )
            })
            .when(paused, |header| {
                header.child(
                    Button::new("results-fetch-more")
                        .label(crate::t!(cx, "results-fetch-more"))
                        .small()
                        .tab_stop(false)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.fetch_more(window, cx);
                        })),
                )
            })
            .when(running, |header| {
                header.child(
                    Button::new("results-cancel")
                        .label(crate::t!(cx, "results-cancel"))
                        .small()
                        .ghost()
                        .tab_stop(false)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.cancel(window, cx);
                        })),
                )
            })
            .when(has_results, |header| {
                header.child(
                    div()
                        .w(scale::SIZE_RESULTS_FILTER)
                        .child(Input::new(&self.filter).small().cleanable(true)),
                )
            });

        let body = match self.active_tab() {
            Some(tab) => DataTable::new(&tab.table)
                .stripe(true)
                .bordered(false)
                .focus_ring(false)
                .accessibility_label(crate::t!(cx, "results-title"))
                .into_any_element(),
            None => div()
                .p(scale::SPACE_MD)
                .text_color(tokens.text_muted)
                .when(self.run.is_none(), |this| {
                    this.child(crate::t!(cx, "results-empty"))
                })
                .into_any_element(),
        };

        v_flex()
            .id("results-panel")
            .size_full()
            .child(header)
            .when_some(error, |panel, error| {
                panel.child(
                    div()
                        .id("results-error")
                        .test_support()
                        .role(Role::Alert)
                        .aria_label(error.clone())
                        .px(scale::SPACE_MD)
                        .py(scale::SPACE_XS)
                        .bg(tokens.status_danger_soft)
                        .text_color(tokens.text_primary)
                        .child(error),
                )
            })
            .child(
                div()
                    .id("results-grid")
                    .test_support()
                    .key_context(KEY_CONTEXT)
                    .track_focus(&self.focus_handle)
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .on_action(cx.listener(|this, _: &MoveUp, _, cx| {
                        this.move_cursor(Motion::Up, false, cx)
                    }))
                    .on_action(cx.listener(|this, _: &MoveDown, _, cx| {
                        this.move_cursor(Motion::Down, false, cx)
                    }))
                    .on_action(cx.listener(|this, _: &MoveLeft, _, cx| {
                        this.move_cursor(Motion::Left, false, cx)
                    }))
                    .on_action(cx.listener(|this, _: &MoveRight, _, cx| {
                        this.move_cursor(Motion::Right, false, cx)
                    }))
                    .on_action(cx.listener(|this, _: &MovePageUp, _, cx| {
                        this.move_cursor(Motion::PageUp(0), false, cx)
                    }))
                    .on_action(cx.listener(|this, _: &MovePageDown, _, cx| {
                        this.move_cursor(Motion::PageDown(0), false, cx)
                    }))
                    .on_action(cx.listener(|this, _: &MoveToRowStart, _, cx| {
                        this.move_cursor(Motion::RowStart, false, cx)
                    }))
                    .on_action(cx.listener(|this, _: &MoveToRowEnd, _, cx| {
                        this.move_cursor(Motion::RowEnd, false, cx)
                    }))
                    .on_action(cx.listener(|this, _: &MoveToTop, _, cx| {
                        this.move_cursor(Motion::Top, false, cx)
                    }))
                    .on_action(cx.listener(|this, _: &MoveToBottom, _, cx| {
                        this.move_cursor(Motion::Bottom, false, cx)
                    }))
                    .on_action(cx.listener(|this, _: &SelectUp, _, cx| {
                        this.move_cursor(Motion::Up, true, cx)
                    }))
                    .on_action(cx.listener(|this, _: &SelectDown, _, cx| {
                        this.move_cursor(Motion::Down, true, cx)
                    }))
                    .on_action(cx.listener(|this, _: &SelectLeft, _, cx| {
                        this.move_cursor(Motion::Left, true, cx)
                    }))
                    .on_action(cx.listener(|this, _: &SelectRight, _, cx| {
                        this.move_cursor(Motion::Right, true, cx)
                    }))
                    .on_action(cx.listener(|this, _: &SelectPageUp, _, cx| {
                        this.move_cursor(Motion::PageUp(0), true, cx)
                    }))
                    .on_action(cx.listener(|this, _: &SelectPageDown, _, cx| {
                        this.move_cursor(Motion::PageDown(0), true, cx)
                    }))
                    .on_action(cx.listener(|this, _: &SelectToRowStart, _, cx| {
                        this.move_cursor(Motion::RowStart, true, cx)
                    }))
                    .on_action(cx.listener(|this, _: &SelectToRowEnd, _, cx| {
                        this.move_cursor(Motion::RowEnd, true, cx)
                    }))
                    .on_action(cx.listener(|this, _: &SelectToTop, _, cx| {
                        this.move_cursor(Motion::Top, true, cx)
                    }))
                    .on_action(cx.listener(|this, _: &SelectToBottom, _, cx| {
                        this.move_cursor(Motion::Bottom, true, cx)
                    }))
                    .on_action(cx.listener(|this, _: &SelectRows, _, cx| {
                        this.update_selection(cx, |s| s.select_rows())
                    }))
                    .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                        this.update_selection(cx, |s| s.select_all())
                    }))
                    .on_action(
                        cx.listener(|this, _: &InputCopy, _, cx| this.copy(CopyFormat::Tsv, cx)),
                    )
                    .on_action(cx.listener(|this, _: &CopyWithHeaders, _, cx| {
                        this.copy(CopyFormat::TsvWithHeader, cx)
                    }))
                    .on_action(
                        cx.listener(|this, _: &CopyAsCsv, _, cx| this.copy(CopyFormat::Csv, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &CopyAsJson, _, cx| this.copy(CopyFormat::Json, cx)),
                    )
                    .on_action(cx.listener(|this, _: &CopyAsSqlValues, _, cx| {
                        this.copy(CopyFormat::SqlValues, cx)
                    }))
                    .on_action(cx.listener(|this, _: &OpenCellViewer, window, cx| {
                        this.open_cell_viewer(window, cx)
                    }))
                    .on_action(
                        cx.listener(|this, _: &SortByColumn, _, cx| this.sort_by_cursor_column(cx)),
                    )
                    .on_action(cx.listener(|this, _: &FilterRows, window, cx| {
                        if !this.tabs.is_empty() {
                            let focus = this.filter.focus_handle(cx);
                            focus.focus(window, cx);
                        }
                    }))
                    .on_action(cx.listener(|this, _: &WidenColumn, window, cx| {
                        this.resize_cursor_column(Some(scale::SIZE_GRID_COLUMN_STEP), window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &NarrowColumn, window, cx| {
                        this.resize_cursor_column(Some(-scale::SIZE_GRID_COLUMN_STEP), window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &FitColumn, window, cx| {
                        this.resize_cursor_column(None, window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &NextResult, window, cx| {
                        this.cycle_result(true, window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &PreviousResult, window, cx| {
                        this.cycle_result(false, window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &FetchMore, window, cx| {
                        this.fetch_more(window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &CancelQuery, window, cx| {
                        if !this.cancel(window, cx) && !this.cancel_export(cx) {
                            cx.propagate();
                        }
                    }))
                    .child(body),
            )
    }
}
