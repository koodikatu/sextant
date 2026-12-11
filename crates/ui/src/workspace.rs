//! The workspace: the main window's fixed layout of a sidebar, tabs and a results panel, and
//! where keyboard focus is.
//!
//! ```text
//! ┌─────────┬──────────────────────────┐
//! │         │ tab │ tab │ tab          │
//! │ sidebar │                          │
//! │         │ editor (active tab)      │
//! │         ├──────────────────────────┤
//! │         │ results                  │
//! └─────────┴──────────────────────────┘
//! ```
//!
//! [`Workspace`] owns the layout state: which panels are shown, their sizes, the open tabs and
//! which area has focus. The sidebar, the editor and the results can each be hidden, but the
//! editor and the results never both: hiding one shows the other. While the editor is hidden,
//! its tab bar stays above the results, so they keep showing which tab they belong to. Every
//! change goes through its methods, which the actions call; `render` only draws that state.
//! Features plug their views in as tabs ([`TabItem`]).

mod area;
mod closing;
mod gap;
mod resize_mode;
mod tabs;
mod touring;

use gpui_kit::base::ObservedElement;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{
    IconName, ResizablePanelEvent, ResizableState, Sizable as _, WindowExt as _, h_flex,
    h_resizable, resizable_panel, v_flex, v_resizable,
};
use gpui_kit::{
    Action, AnyElement, AnyView, App, AppContext as _, Context, Div, ElementId, Entity, EntityId,
    FocusHandle, Focusable, Keystroke, Pixels, PromptButton, PromptLevel, Role, SharedString,
    Stateful, Subscription, Task, TestSupportExt as _, WeakEntity, Window, actions, div,
    prelude::*,
};
use jiff::tz::TimeZone;
use std::collections::HashMap;
use std::rc::Rc;

use sextant_core::APP_NAME;
use sextant_core::connection::ProfileId;
use sextant_core::transaction::TransactionState;

pub use area::Area;
pub use closing::Discarding;
pub(crate) use closing::quit_after_asking;
pub use resize_mode::{RESIZE_MODE_TIMEOUT, ResizeModeKey};
pub use tabs::TabSet;

use crate::assistants::{RestoreDeletedScript, SetUpAssistantAccess, TurnOffAssistantAccess};
use crate::commands::{self, CommandSpec};
use crate::connections::ConnectionTabEvent;
use crate::connections::{
    self, ConnectionFailure, ConnectionList, ConnectionManager, ConnectionTab, ManagerEvent,
    SessionState,
};
use crate::keymap::{OpenKeyboardShortcuts, ShortcutsView};
use crate::palette::CommandPalette;
use crate::queries::{
    ClearQueryHistory, QueryHistoryView, QuerySearch, SavedQueriesView, SearchQueries,
    ShowQueryHistory, ShowSavedQueries,
};
use crate::results::editing::{EditBackend, ManagerBackend};
use crate::results::{CancelExport, ExportResults, ResultsPanel, ScriptEvents};
use crate::schema_browser::go_to::{self, GoToObject as GoToObjectDialog, Target};
use crate::schema_browser::{GoToObject, SchemaBrowser, ShowDatabases};
use crate::settings::{self, OpenSettings, SettingsView};
use crate::sql_editor::{GoToError, NewSqlEditor, OpenSqlFile, SqlEditor};
use crate::theme::{ActiveTokens as _, scale};
use crate::tour::{
    self, Anchor, EndProductTour, NextTourStep, PreviousTourStep, ProductTour, StartProductTour,
};
use crate::transactions::{self, Attention, Closing, Commit, Rollback, ToggleAutoCommit};
use sextant_pg::sql::Script;

/// The key context of the workspace. Its bindings apply wherever focus is in the main window.
pub const KEY_CONTEXT: &str = "Workspace";

actions!(
    workspace,
    [
        /// Move focus to the sidebar, showing it if it is hidden.
        FocusSidebar,
        /// Move focus to the active tab, or to the editor area when no tab is open.
        FocusEditor,
        /// Move focus to the results panel, showing it if it is hidden.
        FocusResults,
        /// Move focus to the next visible area: sidebar, editor, results.
        FocusNextArea,
        /// Move focus to the previous visible area.
        FocusPreviousArea,
        /// Activate the tab to the right of the active one, wrapping around.
        NextTab,
        /// Activate the tab to the left of the active one, wrapping around.
        PreviousTab,
        /// Close the active tab.
        CloseTab,
        /// Show or hide the sidebar.
        ToggleSidebar,
        /// Show or hide the results panel.
        ToggleResults,
        /// Show or hide the editor area with its tabs. The results take its space.
        ToggleEditor,
        /// Make the sidebar wider by one step, showing it if it is hidden.
        MakeSidebarWider,
        /// Make the sidebar narrower by one step, showing it if it is hidden.
        MakeSidebarNarrower,
        /// Give the sidebar its default width, showing it if it is hidden.
        ResetSidebarWidth,
        /// Make the results panel taller by one step, showing it if it is hidden.
        MakeResultsTaller,
        /// Make the results panel shorter by one step, showing it if it is hidden.
        MakeResultsShorter,
        /// Give the results panel its default height, showing it if it is hidden.
        ResetResultsHeight,
        /// Resize the sidebar and the results panel with the arrow keys, until Escape or Enter.
        ResizePanels,
        /// Close the main window.
        CloseWindow,
        /// Open the form for a new connection.
        NewConnection,
        /// Open the command palette, which lists every command that applies where focus is.
        OpenCommandPalette,
    ]
);

/// Registers the workspace's commands and their default shortcuts. Called by [`crate::init`].
///
/// The resize actions are chords: the main modifier with `alt-r` ("resize"), then an arrow that
/// moves the divider, or the key that toggles the panel (`b`, `j`) to reset it, or `r` to start
/// resizing without a first step. Single keys were not an option: arrows with the main modifier,
/// `alt` or `shift` edit text, `ctrl-alt-arrow` switches workspaces on common Linux desktops,
/// `cmd-alt-=`/`-` zoom the macOS screen, and `secondary-k` is kept for the command palette.
/// After any of them, resize mode lets plain arrows go on resizing (see
/// [`Workspace::start_resize_mode`]).
pub(crate) fn init(cx: &mut App) {
    let command = |spec: CommandSpec| spec.context(KEY_CONTEXT);
    commands::register(
        cx,
        [
            command(CommandSpec::new(OpenCommandPalette, |cx| {
                crate::t!(cx, "command-open-command-palette")
            }))
            .default_keys(&["secondary-shift-p", "secondary-k"]),
            command(CommandSpec::new(FocusSidebar, |cx| {
                crate::t!(cx, "command-focus-sidebar")
            }))
            .default_keys(&["secondary-1"]),
            command(CommandSpec::new(FocusEditor, |cx| {
                crate::t!(cx, "command-focus-editor")
            }))
            .default_keys(&["secondary-2"]),
            command(CommandSpec::new(FocusResults, |cx| {
                crate::t!(cx, "command-focus-results")
            }))
            .default_keys(&["secondary-3"]),
            command(CommandSpec::new(FocusNextArea, |cx| {
                crate::t!(cx, "command-focus-next-area")
            }))
            .default_keys(&["f6"]),
            command(CommandSpec::new(FocusPreviousArea, |cx| {
                crate::t!(cx, "command-focus-previous-area")
            }))
            .default_keys(&["shift-f6"]),
            command(CommandSpec::new(NextTab, |cx| {
                crate::t!(cx, "command-next-tab")
            }))
            .default_keys(&["ctrl-tab", "ctrl-pagedown"]),
            command(CommandSpec::new(PreviousTab, |cx| {
                crate::t!(cx, "command-previous-tab")
            }))
            .default_keys(&["ctrl-shift-tab", "ctrl-pageup"]),
            command(CommandSpec::new(CloseTab, |cx| {
                crate::t!(cx, "command-close-tab")
            }))
            .default_keys(&["secondary-w"]),
            command(CommandSpec::new(ToggleSidebar, |cx| {
                crate::t!(cx, "command-toggle-sidebar")
            }))
            .default_keys(&["secondary-b"]),
            command(CommandSpec::new(ToggleResults, |cx| {
                crate::t!(cx, "command-toggle-results")
            }))
            .default_keys(&["secondary-j"]),
            // `j` toggles the results; with `shift`, the results take the whole height.
            command(CommandSpec::new(ToggleEditor, |cx| {
                crate::t!(cx, "command-toggle-editor")
            }))
            .default_keys(&["secondary-shift-j"]),
            command(CommandSpec::new(MakeSidebarWider, |cx| {
                crate::t!(cx, "command-make-sidebar-wider")
            }))
            .default_keys(&["secondary-alt-r right"]),
            command(CommandSpec::new(MakeSidebarNarrower, |cx| {
                crate::t!(cx, "command-make-sidebar-narrower")
            }))
            .default_keys(&["secondary-alt-r left"]),
            command(CommandSpec::new(ResetSidebarWidth, |cx| {
                crate::t!(cx, "command-reset-sidebar-width")
            }))
            .default_keys(&["secondary-alt-r b"]),
            command(CommandSpec::new(MakeResultsTaller, |cx| {
                crate::t!(cx, "command-make-results-taller")
            }))
            .default_keys(&["secondary-alt-r up"]),
            command(CommandSpec::new(MakeResultsShorter, |cx| {
                crate::t!(cx, "command-make-results-shorter")
            }))
            .default_keys(&["secondary-alt-r down"]),
            command(CommandSpec::new(ResetResultsHeight, |cx| {
                crate::t!(cx, "command-reset-results-height")
            }))
            .default_keys(&["secondary-alt-r j"]),
            command(CommandSpec::new(ResizePanels, |cx| {
                crate::t!(cx, "command-resize-panels")
            }))
            .default_keys(&["secondary-alt-r r"]),
            command(CommandSpec::new(CloseWindow, |cx| {
                crate::t!(cx, "command-close-window")
            }))
            .default_keys(&["secondary-shift-w"]),
            command(CommandSpec::new(NewConnection, |cx| {
                crate::t!(cx, "command-new-connection")
            }))
            .default_keys(&["secondary-shift-n"]),
        ],
    );
}

/// A change to the size of the sidebar or the results panel, made from the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelResize {
    /// Make the panel bigger by one step ([`scale::SIZE_RESIZE_STEP`]).
    Grow,
    /// Make the panel smaller by one step.
    Shrink,
    /// Give the panel its default size.
    Reset,
}

/// A view that can be opened as a tab: a SQL editor, a table's data, and so on.
pub trait TabItem: Render + Focusable {
    /// The text on the tab.
    fn tab_title(&self, cx: &App) -> SharedString;

    /// Whether the tab holds changes that closing it would lose. The tab shows a mark while it
    /// does, and closing it asks first.
    fn is_dirty(&self, _cx: &App) -> bool {
        false
    }

    /// Saves the tab's changes. The task resolves to whether they were saved; closing the tab
    /// after "Save" waits for it.
    fn save(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Task<bool>
    where
        Self: Sized,
    {
        Task::ready(true)
    }

    /// The saved connection the tab works on, if any. Its environment marks the tab, and the
    /// status bar shows it while the tab is active.
    fn connection(&self, _cx: &App) -> Option<ProfileId> {
        None
    }
}

/// Saves a tab's changes; resolves to whether they were saved.
type SaveTab = Box<dyn Fn(&mut Window, &mut App) -> Task<bool>>;

/// An open tab: its view, and how to reach what it knows without knowing its type.
struct OpenTab {
    id: EntityId,
    view: AnyView,
    title: Box<dyn Fn(&App) -> SharedString>,
    focus_handle: Box<dyn Fn(&App) -> FocusHandle>,
    dirty: Box<dyn Fn(&App) -> bool>,
    save: SaveTab,
    /// Draws the tab bar again when the tab's title or unsaved state changes.
    _observation: Subscription,
    connection: ConnectionOf,
}

/// What to do with results whose row changes were not applied, when new results would replace
/// them ([`Workspace::ask_before_replacing_results`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplaceResults {
    /// Show the new results. There were no changes, or the user chose to lose them.
    Replace,
    /// Keep the results: the user reviews the changes, whose review is open.
    Review,
    /// Keep the results and their changes.
    Keep,
}

/// Reads the saved connection a tab works on.
type ConnectionOf = Box<dyn Fn(&App) -> Option<ProfileId>>;

/// The root view of the main window: sidebar, tabs and results panel.
pub struct Workspace {
    title: SharedString,
    /// The whole window; focus falls back here only if every area is gone.
    focus_handle: FocusHandle,
    sidebar_focus: FocusHandle,
    /// The editor area itself: focused when it shows the empty state.
    editor_focus: FocusHandle,
    results_focus: FocusHandle,
    /// The results of the last script run, in the results panel.
    results: Entity<ResultsPanel>,
    sidebar_visible: bool,
    /// Whether the editor area, with its tabs, is shown. It and the results are never both
    /// hidden.
    editor_visible: bool,
    results_visible: bool,
    tabs: TabSet<OpenTab>,
    /// The split between the sidebar and the rest. Lives as long as the window, so a size the
    /// user dragged survives hiding and showing the panel.
    sidebar_split: Entity<ResizableState>,
    /// The split between the editor and the results panel.
    results_split: Entity<ResizableState>,
    /// Set while resize mode is on: the timer that ends it when no key comes. Replacing or
    /// dropping it cancels the timer.
    resize_mode: Option<Task<()>>,
    /// The command palette opened last; it is gone once the palette has closed.
    palette: Option<WeakEntity<CommandPalette>>,
    /// The settings view, while its tab is open.
    settings_view: Option<WeakEntity<SettingsView>>,
    /// The keyboard shortcuts view, while its tab is open.
    shortcuts_view: Option<WeakEntity<ShortcutsView>>,
    /// The sizes the panels start with: the ones saved in the settings.
    initial_sidebar_width: Pixels,
    initial_results_height: Pixels,
    /// The saved connections, in the sidebar.
    connection_list: Entity<ConnectionList>,
    /// The tab of each opened connection, while it is open, and the subscription to its events.
    connection_tabs: HashMap<ProfileId, (WeakEntity<ConnectionTab>, Subscription)>,
    /// "Go to object", while it is open.
    go_to: Option<WeakEntity<GoToObjectDialog>>,
    /// The SQL editor that had focus last: queries chosen in the history go there.
    last_editor: Option<WeakEntity<SqlEditor>>,
    /// "Search queries", while it is open.
    query_search: Option<WeakEntity<QuerySearch>>,
    /// The query history view, while its tab is open.
    history_view: Option<WeakEntity<QueryHistoryView>>,
    /// The saved queries view, while its tab is open.
    saved_view: Option<WeakEntity<SavedQueriesView>>,
    /// The product tour, while it runs.
    tour: Option<ProductTour>,
    _subscriptions: Vec<Subscription>,
    _resize_mode_keys: Subscription,
}

impl Workspace {
    /// A workspace with both panels shown, no tab open, and focus on the editor area.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let title = main_window_title(cx);
        window.set_window_title(&title);
        let focus_lost = cx.on_focus_lost(window, |this, window, cx| {
            // The focused element is gone (a closed tab, a hidden panel): keep focus visible by
            // moving it to the closest area that is still drawn.
            let target = window
                .focus_lost_restore_target(cx)
                .unwrap_or_else(|| this.area_focus(this.fallback_area()).clone());
            target.focus(window, cx);
        });
        // Resize mode has to see plain arrows before the focused editor's bindings do, so it
        // intercepts keystrokes instead of binding them. It consumes only the keys it handles.
        let this_window = window.window_handle();
        let workspace = cx.weak_entity();
        let resize_mode_keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != this_window {
                return;
            }
            let consumed = workspace
                .update(cx, |this, cx| {
                    this.handle_resize_mode_key(&event.keystroke, window, cx)
                })
                .unwrap_or(false);
            if consumed {
                cx.stop_propagation();
            }
        });
        // The window's close button asks before anything is lost, like `CloseWindow`.
        let closing = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            closing::should_close(&closing, window, cx)
        });
        let sidebar_split = cx.new(|_| ResizableState::default());
        let results_split = cx.new(|_| ResizableState::default());
        let manager = connections::manager(cx);
        // A size the user leaves, by dragging or from the keyboard, is saved in the settings; a
        // size changed in the settings is applied here.
        let subscriptions = vec![
            focus_lost,
            cx.subscribe(&sidebar_split, |this, _, _: &ResizablePanelEvent, cx| {
                this.save_panel_size(Area::Sidebar, cx)
            }),
            cx.subscribe(&results_split, |this, _, _: &ResizablePanelEvent, cx| {
                this.save_panel_size(Area::Results, cx)
            }),
            cx.observe_global_in::<settings::ActiveSettings>(window, |this, window, cx| {
                this.apply_panel_sizes(window, cx)
            }),
            cx.subscribe_in(&manager, window, Self::on_connection_event),
            cx.observe(&manager, |_, _, cx| cx.notify()),
        ];
        let saved = settings::get(cx);
        let this = Self {
            title,
            focus_handle: cx.focus_handle(),
            sidebar_focus: cx.focus_handle(),
            editor_focus: cx.focus_handle(),
            results_focus: cx.focus_handle(),
            results: cx.new(|cx| ResultsPanel::new(window, cx)),
            sidebar_visible: true,
            editor_visible: true,
            results_visible: true,
            tabs: TabSet::new(),
            sidebar_split,
            results_split,
            resize_mode: None,
            palette: None,
            settings_view: None,
            shortcuts_view: None,
            initial_sidebar_width: panel_pixels(saved.sidebar_width),
            initial_results_height: panel_pixels(saved.results_height),
            connection_list: cx.new(|cx| ConnectionList::new(window, cx)),
            connection_tabs: HashMap::new(),
            go_to: None,
            last_editor: None,
            query_search: None,
            history_view: None,
            saved_view: None,
            tour: None,
            _subscriptions: subscriptions,
            _resize_mode_keys: resize_mode_keys,
        };
        this.editor_focus.focus(window, cx);
        this
    }

    /// The text shown in the window's title bar.
    pub fn title(&self) -> &SharedString {
        &self.title
    }

    /// Whether the sidebar is shown.
    pub fn sidebar_visible(&self) -> bool {
        self.sidebar_visible
    }

    /// Whether the results panel is shown.
    pub fn results_visible(&self) -> bool {
        self.results_visible
    }

    /// Whether the editor area, with its tabs, is shown.
    pub fn editor_visible(&self) -> bool {
        self.editor_visible
    }

    /// Whether `area` is shown. The editor and the results never are both hidden.
    pub fn is_visible(&self, area: Area) -> bool {
        match area {
            Area::Sidebar => self.sidebar_visible,
            Area::Editor => self.editor_visible,
            Area::Results => self.results_visible,
        }
    }

    fn visibility_mut(&mut self, area: Area) -> &mut bool {
        match area {
            Area::Sidebar => &mut self.sidebar_visible,
            Area::Editor => &mut self.editor_visible,
            Area::Results => &mut self.results_visible,
        }
    }

    /// The area focus moves to when the area that has it is hidden: the editor, or the results
    /// while the editor is hidden. One of the two is always shown.
    fn fallback_area(&self) -> Area {
        if self.editor_visible {
            Area::Editor
        } else {
            Area::Results
        }
    }

    /// The number of open tabs.
    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    /// The titles of the open tabs, in order.
    pub fn tab_titles(&self, cx: &App) -> Vec<SharedString> {
        self.tabs.iter().map(|tab| (tab.title)(cx)).collect()
    }

    /// The index of the active tab, or `None` when no tab is open.
    pub fn active_tab_index(&self) -> Option<usize> {
        self.tabs.active_index()
    }

    /// The width the sidebar has, or had before it was hidden. `None` before the first layout.
    pub fn sidebar_width(&self, cx: &App) -> Option<Pixels> {
        self.sidebar_split.read(cx).sizes().first().copied()
    }

    /// The height the results panel has, or had before it was hidden. `None` before the first
    /// layout.
    pub fn results_height(&self, cx: &App) -> Option<Pixels> {
        self.results_split.read(cx).sizes().get(1).copied()
    }

    /// The results panel, which shows what a script returns.
    pub fn results(&self) -> &Entity<ResultsPanel> {
        &self.results
    }

    /// Shows the results of a script in the results panel, in place of what it showed, and
    /// shows the panel if it is hidden. Focus stays where it is, so typing goes on in the
    /// editor that ran the script. Returns the panel.
    pub fn show_results(
        &mut self,
        events: impl ScriptEvents,
        time_zone: TimeZone,
        edits: Option<Rc<dyn EditBackend>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> WeakEntity<ResultsPanel> {
        self.results_visible = true;
        self.results.update(cx, |panel, cx| {
            panel.show_editable(events, time_zone, edits, window, cx)
        });
        cx.notify();
        self.results.downgrade()
    }

    /// Calls `then` with [`ReplaceResults::Replace`] if the results panel may show new
    /// results: when no row in the results it shows has changes that were not applied.
    /// Otherwise asks first, and calls `then` with the answer: replace them and lose the
    /// changes, review the changes (which opens their review in the results panel), or keep
    /// them. Enter reviews, Escape keeps them.
    ///
    /// `then` never runs before this returns, so the caller may update what `then` updates.
    pub fn ask_before_replacing_results(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(ReplaceResults, &mut Window, &mut App) + 'static,
    ) {
        let staged = self.staged_changes(cx);
        if staged == 0 {
            window.defer(cx, move |window, cx| {
                then(ReplaceResults::Replace, window, cx)
            });
            return;
        }
        let answers = [
            PromptButton::ok(crate::t!(cx, "workspace-replace-results-review")),
            PromptButton::new(crate::t!(cx, "workspace-replace-results-discard")),
            PromptButton::cancel(crate::t!(cx, "workspace-prompt-cancel")),
        ];
        let answer = crate::prompts::ask(
            PromptLevel::Warning,
            &crate::t!(cx, "workspace-replace-results-prompt", count = staged),
            Some(&crate::t!(cx, "workspace-replace-results-detail")),
            &answers,
            window,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = match answer.await {
                Ok(0) => ReplaceResults::Review,
                Ok(1) => ReplaceResults::Replace,
                _ => ReplaceResults::Keep,
            };
            if answer == ReplaceResults::Review {
                this.update_in(cx, |this, window, cx| {
                    this.review_staged_changes(window, cx)
                })
                .ok();
            }
            cx.update(|window, cx| then(answer, window, cx)).ok();
        })
        .detach();
    }

    /// Opens the export dialog for the result shown, and shows the results panel, where the
    /// export's progress shows.
    pub fn export_results(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let opened = self
            .results
            .update(cx, |results, cx| results.open_export(window, cx));
        if opened.is_some() && !self.results_visible {
            self.results_visible = true;
            cx.notify();
        }
    }

    /// The command palette, while it is open or closing.
    pub fn command_palette(&self) -> Option<Entity<CommandPalette>> {
        self.palette.as_ref().and_then(WeakEntity::upgrade)
    }

    /// The area that contains keyboard focus, if any.
    pub fn focused_area(&self, window: &Window, cx: &App) -> Option<Area> {
        Area::ALL
            .into_iter()
            .find(|area| self.area_focus(*area).contains_focused(window, cx))
    }

    fn area_focus(&self, area: Area) -> &FocusHandle {
        match area {
            Area::Sidebar => &self.sidebar_focus,
            Area::Editor => &self.editor_focus,
            Area::Results => &self.results_focus,
        }
    }

    /// Moves focus into `area`, showing it first if it is hidden. In the editor, focus goes to
    /// the active tab. Everything that works in the editor comes here, or through
    /// [`Workspace::open_tab`], so nothing happens there out of sight.
    pub fn focus_area(&mut self, area: Area, window: &mut Window, cx: &mut Context<Self>) {
        *self.visibility_mut(area) = true;
        let target = match (area, self.tabs.active()) {
            (Area::Editor, Some(tab)) => (tab.focus_handle)(cx),
            (Area::Results, _) => self.results.focus_handle(cx),
            (Area::Sidebar, _) if self.shows_connection_list(cx) => {
                self.connection_list.focus_handle(cx)
            }
            _ => self.area_focus(area).clone(),
        };
        target.focus(window, cx);
        cx.notify();
    }

    /// Moves focus to the next (`forward`) or previous visible area.
    pub fn cycle_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let from = self.focused_area(window, cx);
        let is_visible = |area| self.is_visible(area);
        let to = if forward {
            Area::next(from, is_visible)
        } else {
            Area::previous(from, is_visible)
        };
        self.focus_area(to, window, cx);
    }

    /// Shows or hides the sidebar. Hiding it while it has focus moves focus to the editor, or
    /// to the results while the editor is hidden.
    pub fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_panel(Area::Sidebar, window, cx);
    }

    /// Shows or hides the results panel. Hiding it shows the editor if it is hidden, and moves
    /// focus there if the results had it.
    pub fn toggle_results(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_panel(Area::Results, window, cx);
    }

    /// Shows or hides the editor area with its tabs; the results take its space while it is
    /// hidden, and showing it gives them back the height they had. Hiding it shows the results
    /// if they are hidden, and moves focus there if the editor had it.
    pub fn toggle_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_panel(Area::Editor, window, cx);
    }

    fn toggle_panel(&mut self, area: Area, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.focused_area(window, cx) == Some(area);
        let shown = !self.is_visible(area);
        *self.visibility_mut(area) = shown;
        if !shown {
            // Something always stays: the editor and the results are never both hidden.
            match area {
                Area::Editor => self.results_visible = true,
                Area::Results => self.editor_visible = true,
                Area::Sidebar => {}
            }
            if had_focus {
                self.focus_area(self.fallback_area(), window, cx);
            }
        }
        cx.notify();
    }

    /// Resizes the sidebar or the results panel, within its size limits, the same way dragging
    /// its divider does: the size is kept while the panel is hidden. A hidden panel is shown
    /// at the size it had instead, so the change is never made out of sight; so are the results
    /// while the editor is hidden, by showing the editor. The editor takes what is left and
    /// cannot be resized itself.
    pub fn resize_panel(
        &mut self,
        area: Area,
        resize: PanelResize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The resizable panel's index in its split, and its default size.
        let (split, index, default) = match area {
            Area::Sidebar => (self.sidebar_split.clone(), 0, scale::SIZE_SIDEBAR),
            Area::Results => (self.results_split.clone(), 1, scale::SIZE_RESULTS),
            Area::Editor => return,
        };
        if !self.is_visible(area) {
            self.toggle_panel(area, window, cx);
            return;
        }
        if !self.has_own_size(area) {
            self.toggle_panel(Area::Editor, window, cx);
            return;
        }
        split.update(cx, |split, cx| {
            let Some(current) = split.sizes().get(index).copied() else {
                return;
            };
            let size = match resize {
                PanelResize::Grow => current + scale::SIZE_RESIZE_STEP,
                PanelResize::Shrink => current - scale::SIZE_RESIZE_STEP,
                PanelResize::Reset => default,
            };
            split.resize_panel(index, size, window, cx);
        });
        cx.notify();
    }

    /// The split that holds `area`'s panel, and the panel's index in it. `None` for the editor,
    /// which takes what the panels leave.
    fn panel_split(&self, area: Area) -> Option<(&Entity<ResizableState>, usize)> {
        match area {
            Area::Sidebar => Some((&self.sidebar_split, 0)),
            Area::Results => Some((&self.results_split, 1)),
            Area::Editor => None,
        }
    }

    /// Whether `area`'s panel shows at the size it keeps: it is shown, and for the results, so
    /// is the editor. While the editor is hidden, the results stretch over its space.
    fn has_own_size(&self, area: Area) -> bool {
        self.is_visible(area) && (area != Area::Results || self.editor_visible)
    }

    /// Saves the size `area`'s panel has now in the settings, so it opens at this size next
    /// time. A hidden panel's size isn't saved: it isn't the one the user sees.
    fn save_panel_size(&mut self, area: Area, cx: &mut Context<Self>) {
        if !self.has_own_size(area) {
            return;
        }
        let Some((split, index)) = self.panel_split(area) else {
            return;
        };
        let Some(size) = split.read(cx).sizes().get(index).copied() else {
            return;
        };
        let size = settings_size(size);
        settings::remember_layout(cx, |settings| match area {
            Area::Sidebar => settings.sidebar_width = size,
            Area::Results => settings.results_height = size,
            Area::Editor => {}
        });
    }

    /// Gives the panels the sizes in the settings, when those changed in the settings view or
    /// the file. A size another window saved doesn't change this one, and a hidden panel keeps
    /// its size until it is resized again.
    fn apply_panel_sizes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if settings::changed_by_layout(cx) {
            return;
        }
        let saved = settings::get(cx);
        for (area, size) in [
            (Area::Sidebar, saved.sidebar_width),
            (Area::Results, saved.results_height),
        ] {
            if !self.has_own_size(area) {
                continue;
            }
            let Some((split, index)) = self.panel_split(area) else {
                continue;
            };
            let Some(current) = split.read(cx).sizes().get(index).copied() else {
                continue;
            };
            if settings_size(current) != size {
                let split = split.clone();
                split.update(cx, |split, cx| {
                    split.resize_panel(index, panel_pixels(size), window, cx)
                });
                cx.notify();
            }
        }
    }

    /// Opens the settings view in a tab, or activates its tab if it is already open.
    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = match self.settings_view.as_ref().and_then(WeakEntity::upgrade) {
            Some(view) => view,
            None => {
                let view = cx.new(|cx| SettingsView::new(window, cx));
                self.settings_view = Some(view.downgrade());
                view
            }
        };
        self.open_tab(view, window, cx);
    }

    /// The settings view, while its tab is open.
    pub fn settings_view(&self) -> Option<Entity<SettingsView>> {
        self.settings_view.as_ref().and_then(WeakEntity::upgrade)
    }

    /// Opens the keyboard shortcuts view in a tab, or activates its tab if it is already open.
    pub fn open_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = match self.shortcuts_view() {
            Some(view) => view,
            None => {
                let view = cx.new(|cx| ShortcutsView::new(window, cx));
                self.shortcuts_view = Some(view.downgrade());
                view
            }
        };
        self.open_tab(view, window, cx);
    }

    /// The keyboard shortcuts view, while its tab is open.
    pub fn shortcuts_view(&self) -> Option<Entity<ShortcutsView>> {
        self.shortcuts_view.as_ref().and_then(WeakEntity::upgrade)
    }

    /// Whether resize mode is on: plain arrow keys resize the panels until `escape`, `enter`,
    /// any other key, or [`RESIZE_MODE_TIMEOUT`] without a key ends it.
    pub fn resize_mode_active(&self) -> bool {
        self.resize_mode.is_some()
    }

    /// Turns resize mode on, or keeps it on for another [`RESIZE_MODE_TIMEOUT`]. Every resize
    /// action calls it, so a chord or the command palette can start it.
    pub fn start_resize_mode(&mut self, cx: &mut Context<Self>) {
        let timeout = cx.background_executor().timer(RESIZE_MODE_TIMEOUT);
        self.resize_mode = Some(cx.spawn(async move |this, cx| {
            timeout.await;
            this.update(cx, |this, cx| this.end_resize_mode(cx)).ok();
        }));
        cx.notify();
    }

    /// Turns resize mode off. Keys behave as they did before it started.
    pub fn end_resize_mode(&mut self, cx: &mut Context<Self>) {
        if self.resize_mode.take().is_some() {
            cx.notify();
        }
    }

    /// Resizes a panel the way a resize action does: one step, then resize mode is on.
    fn resize_with_keyboard(
        &mut self,
        area: Area,
        resize: PanelResize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.resize_panel(area, resize, window, cx);
        self.start_resize_mode(cx);
    }

    /// Handles a keystroke before any binding sees it. Returns whether resize mode used it up.
    fn handle_resize_mode_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.resize_mode_active() {
            return false;
        }
        match ResizeModeKey::for_keystroke(keystroke) {
            ResizeModeKey::Resize(area, resize) => {
                self.resize_with_keyboard(area, resize, window, cx);
                true
            }
            ResizeModeKey::Finish => {
                self.end_resize_mode(cx);
                true
            }
            ResizeModeKey::Leave => {
                self.end_resize_mode(cx);
                false
            }
            ResizeModeKey::Ignore => false,
        }
    }

    /// Opens `item` in a tab right after the active one, activates it and focuses it. An item
    /// that is already open is activated instead of opened twice.
    pub fn open_tab<T: TabItem>(
        &mut self,
        item: Entity<T>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = item.entity_id();
        match self.tabs.position(|tab| tab.id == id) {
            Some(index) => {
                self.tabs.activate(index);
            }
            None => {
                let tab = Self::tab_for(item, cx);
                self.tabs.open(tab);
            }
        }
        self.focus_area(Area::Editor, window, cx);
    }

    /// Opens `item` in a tab at the end of the tab bar, without activating it and without
    /// moving focus: for something that arrives while the user works, such as a script from an
    /// AI assistant. An item that is already open stays where it is.
    pub fn open_tab_in_background<T: TabItem>(&mut self, item: Entity<T>, cx: &mut Context<Self>) {
        let id = item.entity_id();
        if self.tabs.position(|tab| tab.id == id).is_none() {
            let tab = Self::tab_for(item, cx);
            self.tabs.open_background(tab);
            cx.notify();
        }
    }

    /// The index of the tab that shows `item`, if it is open.
    pub fn tab_index<T: TabItem>(&self, item: &Entity<T>) -> Option<usize> {
        let id = item.entity_id();
        self.tabs.position(|tab| tab.id == id)
    }

    fn tab_for<T: TabItem>(item: Entity<T>, cx: &mut Context<Self>) -> OpenTab {
        let title_item = item.clone();
        let focus_item = item.clone();
        let dirty_item = item.clone();
        let save_item = item.downgrade();
        let observation = cx.observe(&item, |_, _, cx| cx.notify());
        let connection_item = item.clone();
        OpenTab {
            id: item.entity_id(),
            view: item.into(),
            title: Box::new(move |cx| title_item.read(cx).tab_title(cx)),
            focus_handle: Box::new(move |cx| focus_item.read(cx).focus_handle(cx)),
            dirty: Box::new(move |cx| dirty_item.read(cx).is_dirty(cx)),
            save: Box::new(move |window, cx| {
                save_item
                    .update(cx, |item, cx| item.save(window, cx))
                    .unwrap_or_else(|_| Task::ready(false))
            }),
            _observation: observation,
            connection: Box::new(move |cx| connection_item.read(cx).connection(cx)),
        }
    }

    /// Activates the tab at `index` and focuses it.
    pub fn activate_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.activate(index) {
            self.focus_area(Area::Editor, window, cx);
        }
    }

    /// Activates the next (`forward`) or previous tab, wrapping around, and focuses it.
    pub fn cycle_tab(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let changed = if forward {
            self.tabs.activate_next()
        } else {
            self.tabs.activate_previous()
        };
        if changed.is_some() {
            self.focus_area(Area::Editor, window, cx);
        }
    }

    /// The open tabs that show a `T`, in order.
    pub fn tabs_of<T: TabItem>(&self) -> impl Iterator<Item = Entity<T>> + '_ {
        self.tabs
            .iter()
            .filter_map(|tab| tab.view.clone().downcast::<T>().ok())
    }

    /// Whether the tab at `index` has unsaved changes.
    pub fn is_tab_dirty(&self, index: usize, cx: &App) -> bool {
        self.tabs.get(index).is_some_and(|tab| (tab.dirty)(cx))
    }

    /// The number of open tabs with unsaved changes.
    pub fn dirty_tab_count(&self, cx: &App) -> usize {
        self.tabs.iter().filter(|tab| (tab.dirty)(cx)).count()
    }

    /// Closes the tab at `index`. A tab with unsaved changes is activated first, and the user
    /// chooses to save them, close without saving, or keep the tab open.
    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        if !(tab.dirty)(cx) {
            let entity = tab.id;
            self.discard_after_transaction(entity, window, cx);
            return;
        }
        let id = tab.id;
        let title = (tab.title)(cx);
        self.activate_tab(index, window, cx);
        let save = crate::t!(cx, "workspace-prompt-save");
        let answers = [
            PromptButton::ok(save),
            PromptButton::new(crate::t!(cx, "workspace-prompt-dont-save")),
            PromptButton::cancel(crate::t!(cx, "workspace-prompt-cancel")),
        ];
        let answer = crate::prompts::ask(
            PromptLevel::Warning,
            &crate::t!(cx, "workspace-close-tab-prompt", title = title.to_string()),
            Some(&crate::t!(cx, "workspace-close-tab-detail")),
            &answers,
            window,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Ok(answer) = answer.await else {
                return;
            };
            if answer == 0 {
                let saving = this.update_in(cx, |this, window, cx| {
                    this.tabs
                        .iter()
                        .find(|tab| tab.id == id)
                        .map(|tab| (tab.save)(window, cx))
                });
                let Ok(Some(saving)) = saving else {
                    return;
                };
                if !saving.await {
                    return;
                }
            } else if answer != 1 {
                return;
            }
            this.update_in(cx, |this, window, cx| {
                this.discard_after_transaction(id, window, cx)
            })
            .ok();
        })
        .detach();
    }

    /// Closes the tab at `index` without asking, even with unsaved changes. If focus was in the
    /// editor, it moves to the tab that becomes active, or to the empty editor area when it was
    /// the last tab.
    pub fn discard_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.focused_area(window, cx) == Some(Area::Editor);
        if self.tabs.close(index).is_none() {
            return;
        }
        if had_focus {
            self.focus_area(Area::Editor, window, cx);
        }
        cx.notify();
    }

    /// Closes the active tab, if there is one.
    pub fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.tabs.active_index() {
            self.close_tab(index, window, cx);
        }
    }

    /// Discards the tab `entity`, once its connection allows: when it is the last tab of a
    /// connection whose transaction is open, a warning asks first, and confirming rolls the
    /// transaction back. Asked after unsaved changes, so cancelling either loses nothing.
    fn discard_after_transaction(
        &mut self,
        entity: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.position(|tab| tab.id == entity) else {
            return;
        };
        let connection = self.tabs.get(index).and_then(|tab| (tab.connection)(cx));
        let Some(id) = connection else {
            self.discard_tab(index, window, cx);
            return;
        };
        let shared = self
            .tabs
            .iter()
            .any(|other| other.id != entity && (other.connection)(cx).as_ref() == Some(&id));
        let open = connections::manager(cx)
            .read(cx)
            .transaction(&id)
            .is_some_and(connections::TransactionStatus::is_open);
        if shared || !open {
            self.discard_tab(index, window, cx);
            return;
        }
        let this = cx.weak_entity();
        transactions::confirm_closing(&id, Closing::LastTab, window, cx, move |window, cx| {
            this.update(cx, |this, cx| {
                // The tab may have moved while the warning was open.
                if let Some(index) = this.tabs.position(|tab| tab.id == entity) {
                    this.discard_tab(index, window, cx);
                }
            })
            .ok();
        });
    }

    /// A connection shown in a tab of this window whose transaction is open, if any.
    fn open_transaction(&self, cx: &App) -> Option<ProfileId> {
        let manager = connections::manager(cx).read(cx);
        self.tabs.iter().find_map(|tab| {
            let id = (tab.connection)(cx)?;
            manager
                .transaction(&id)
                .is_some_and(connections::TransactionStatus::is_open)
                .then_some(id)
        })
    }

    /// Closes the window as the user asked: while a connection shown in it has an open
    /// transaction, a warning asks first, and confirming rolls it back. Returns whether the
    /// window may close now.
    pub fn request_close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.open_transaction(cx) else {
            return true;
        };
        let this = cx.weak_entity();
        transactions::confirm_closing(&id, Closing::Window, window, cx, move |window, cx| {
            // Another connection may still have one open: ask again, then close.
            let close = this
                .update(cx, |this, cx| this.request_close_window(window, cx))
                .unwrap_or(true);
            if close {
                window.remove_window();
            }
        });
        false
    }

    /// Commits or rolls back the open transaction of the active tab's connection.
    fn end_transaction(
        &mut self,
        ending: connections::Ending,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.active_connection(cx) {
            transactions::end(&id, ending, window, cx);
        }
    }

    /// Closes the active tab's connection.
    fn disconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.active_connection(cx) {
            connections::disconnect(&id, window, cx);
        }
    }

    /// Opens the active tab's connection again, with its saved settings.
    fn reconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.active_connection(cx) {
            connections::reconnect(&id, window, cx);
        }
    }

    /// Turns auto-commit on or off for the active tab's connection.
    fn toggle_auto_commit(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.active_connection(cx) {
            transactions::toggle_auto_commit(&id, cx);
        }
    }
}

/// The workspace shown in `window`, if it is a main window.
pub fn of_window(window: &Window, cx: &App) -> Option<Entity<Workspace>> {
    gpui_kit::base::Root::read(window, cx)
        .view()
        .clone()
        .downcast::<Workspace>()
        .ok()
}

impl Workspace {
    /// The connection list in the sidebar.
    pub fn connection_list(&self) -> &Entity<ConnectionList> {
        &self.connection_list
    }

    /// Whether the sidebar shows the connection list, rather than the empty state that offers
    /// to create the first connection.
    fn shows_connection_list(&self, cx: &App) -> bool {
        let manager = connections::manager(cx);
        let manager = manager.read(cx);
        !manager.profiles().is_empty() || manager.is_loading() || manager.load_failure().is_some()
    }

    /// The saved connection of the active tab, if it works on one.
    pub fn active_connection(&self, cx: &App) -> Option<ProfileId> {
        self.tabs.active().and_then(|tab| (tab.connection)(cx))
    }

    /// The tab of the connection `id`, while it is open.
    pub fn connection_tab(&self, id: &ProfileId) -> Option<Entity<ConnectionTab>> {
        self.connection_tabs
            .get(id)
            .and_then(|(tab, _)| tab.upgrade())
    }

    /// Opens the tab of the connection `id`, or activates it if it is open.
    pub fn open_connection_tab(
        &mut self,
        id: ProfileId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = match self.connection_tab(&id) {
            Some(tab) => tab,
            None => {
                let tab = cx.new(|cx| ConnectionTab::new(id.clone(), cx));
                let events = cx.subscribe_in(&tab, window, Self::on_connection_tab_event);
                self.connection_tabs.insert(id, (tab.downgrade(), events));
                tab
            }
        };
        self.open_tab(tab, window, cx);
    }

    fn on_connection_event(
        &mut self,
        manager: &Entity<ConnectionManager>,
        event: &ManagerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let here =
            |origin: &Option<gpui_kit::AnyWindowHandle>| *origin == Some(window.window_handle());
        match event {
            // An editor that runs a statement opens its connection itself, and keeps focus:
            // the connection's tab doesn't open over it.
            ManagerEvent::Opened { id, origin } if here(origin) => {
                let waiting = self
                    .tabs_of::<SqlEditor>()
                    .any(|editor| editor.read(cx).is_waiting_for(id));
                if !waiting {
                    self.open_connection_tab(id.clone(), window, cx);
                }
            }
            ManagerEvent::PasswordNeeded { id, origin } if here(origin) => {
                connections::open_password_prompt(id.clone(), window, cx);
            }
            ManagerEvent::Failed { id, origin } if here(origin) => {
                let manager = manager.read(cx);
                let (Some(profile), Some(SessionState::Failed(failure))) =
                    (manager.profile(id).cloned(), manager.state(id).cloned())
                else {
                    return;
                };
                show_connection_failure(&profile, &failure, window, cx);
            }
            ManagerEvent::Deleted(id) => {
                if let Some(tab) = self
                    .connection_tabs
                    .remove(id)
                    .and_then(|(tab, _)| tab.upgrade())
                {
                    let entity = tab.entity_id();
                    if let Some(index) = self.tabs.position(|open| open.id == entity) {
                        self.close_tab(index, window, cx);
                    }
                }
            }
            _ => {}
        }
    }
}

impl Workspace {
    fn on_connection_tab_event(
        &mut self,
        _: &Entity<ConnectionTab>,
        event: &ConnectionTabEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ConnectionTabEvent::OpenData { profile, sql, .. } => {
                self.open_data(profile, sql, window, cx)
            }
            ConnectionTabEvent::OpenDatabase { profile, database } => {
                self.open_database(profile, database, window, cx)
            }
        }
    }

    /// Opens the saved connection behind `profile` on `database`, in a tab of its own, without
    /// changing the saved profile. A connection already open on it has its tab activated.
    pub fn open_database(
        &mut self,
        profile: &ProfileId,
        database: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let manager = connections::manager(cx);
        let Some(id) = manager.update(cx, |manager, cx| manager.on_database(profile, database, cx))
        else {
            return;
        };
        let origin = Some(window.window_handle());
        manager
            .update(cx, |manager, cx| manager.open(id, None, origin, cx))
            .detach();
    }

    /// Shows the databases of the active connection's server in its tab's schema browser,
    /// opening the tab if needed, and focuses them. Does nothing when the active tab has no
    /// open connection.
    pub fn show_databases(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_resize_mode(cx);
        let Some(id) = self.active_connection(cx) else {
            return;
        };
        if connections::manager(cx).read(cx).connection(&id).is_none() {
            return;
        }
        self.open_connection_tab(id.clone(), window, cx);
        let browser = self
            .connection_tab(&id)
            .and_then(|tab| tab.read(cx).browser().cloned());
        if let Some(browser) = browser {
            browser.update(cx, |browser, cx| browser.show_databases(window, cx));
        }
    }

    /// Shows the rows of a table or view of the connection `profile`: runs `sql` on the
    /// connection's SQL session, in the results panel, and moves the focus there. When the
    /// results shown have row changes that were not applied, asks first
    /// ([`Workspace::ask_before_replacing_results`]). Does nothing if the connection has closed
    /// in the meantime.
    pub fn open_data(
        &mut self,
        profile: &ProfileId,
        sql: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if connections::manager(cx)
            .read(cx)
            .connection(profile)
            .is_none()
        {
            return;
        }
        let this = cx.weak_entity();
        let profile = profile.clone();
        let sql = sql.to_owned();
        self.ask_before_replacing_results(window, cx, move |answer, window, cx| {
            if answer == ReplaceResults::Replace {
                this.update(cx, |this, cx| this.show_data(&profile, &sql, window, cx))
                    .ok();
            }
        });
    }

    /// Runs `sql` on the SQL session of `profile` in the results panel, in place of what it
    /// shows, and moves the focus there. The rows can be edited through the connection, like
    /// the results of an editor's run, when they come from a table with a usable key.
    fn show_data(
        &mut self,
        profile: &ProfileId,
        sql: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = connections::manager(cx).read(cx).connection(profile) else {
            return;
        };
        let session = connection.user().clone();
        let edits = Some(ManagerBackend::shared(profile.clone()));
        self.results.update(cx, |results, cx| {
            results.run_editable(&session, Script::new(sql), edits, window, cx)
        });
        self.focus_area(Area::Results, window, cx);
    }

    /// The schema browsers of the open connections, with each connection's name, in the order
    /// of the saved connections, then of those opened on other databases.
    pub fn schema_browsers(&self, cx: &App) -> Vec<(SharedString, Entity<SchemaBrowser>)> {
        let manager = connections::manager(cx);
        let manager = manager.read(cx);
        manager
            .profiles()
            .iter()
            .chain(manager.on_databases())
            .filter_map(|saved| {
                let tab = self.connection_tab(&saved.id)?;
                let browser = tab.read(cx).browser()?.clone();
                Some((SharedString::from(saved.profile.name.clone()), browser))
            })
            .collect()
    }

    /// Remembers `editor` as the SQL editor worked in last.
    pub(crate) fn remember_editor(&mut self, editor: WeakEntity<SqlEditor>) {
        self.last_editor = Some(editor);
    }

    /// The SQL editor worked in last, if its tab is still open; else the active tab when it is an
    /// editor, else the last editor opened.
    pub fn last_editor(&self) -> Option<Entity<SqlEditor>> {
        let open: Vec<Entity<SqlEditor>> = self.tabs_of::<SqlEditor>().collect();
        let remembered = self
            .last_editor
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .filter(|editor| open.contains(editor));
        let active = self
            .tabs
            .active()
            .and_then(|tab| open.iter().find(|editor| editor.entity_id() == tab.id))
            .cloned();
        remembered.or(active).or_else(|| open.last().cloned())
    }

    /// Moves the cursor to the error of the last run of the SQL editor worked in last, showing
    /// the editor and that editor's tab first, as when the editor reports it. Does nothing when
    /// that editor shows no error. With focus in an editor, the editor handles it itself.
    pub fn go_to_error(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.last_editor() else {
            return;
        };
        let (statement, at) = editor.read(cx).error_marks(cx);
        if statement.or(at).is_none() {
            return;
        }
        self.open_tab(editor.clone(), window, cx);
        editor.update(cx, |editor, cx| editor.go_to_error(window, cx));
    }

    /// "Search queries", while it is open.
    pub fn query_search(&self) -> Option<Entity<QuerySearch>> {
        self.query_search.as_ref().and_then(WeakEntity::upgrade)
    }

    /// Opens "Search queries" over the saved queries and the history. Choosing one puts it into
    /// the editor worked in last.
    pub fn open_query_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_resize_mode(cx);
        let workspace = cx.weak_entity();
        let dialog = crate::queries::search::open(workspace, window, cx);
        self.query_search = Some(dialog.downgrade());
    }

    /// Opens the query history in a tab, or activates its tab if it is already open.
    pub fn open_query_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = match self.history_view() {
            Some(view) => view,
            None => {
                let workspace = cx.weak_entity();
                let view = cx.new(|cx| QueryHistoryView::new(workspace, window, cx));
                self.history_view = Some(view.downgrade());
                view
            }
        };
        self.open_tab(view, window, cx);
    }

    /// The query history view, while its tab is open.
    pub fn history_view(&self) -> Option<Entity<QueryHistoryView>> {
        self.history_view.as_ref().and_then(WeakEntity::upgrade)
    }

    /// Opens the saved queries in a tab, or activates its tab if it is already open.
    pub fn open_saved_queries(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = match self.saved_view() {
            Some(view) => view,
            None => {
                let workspace = cx.weak_entity();
                let view = cx.new(|cx| SavedQueriesView::new(workspace, window, cx));
                self.saved_view = Some(view.downgrade());
                view
            }
        };
        self.open_tab(view, window, cx);
    }

    /// The saved queries view, while its tab is open.
    pub fn saved_view(&self) -> Option<Entity<SavedQueriesView>> {
        self.saved_view.as_ref().and_then(WeakEntity::upgrade)
    }

    /// "Go to object", while it is open.
    pub fn go_to_dialog(&self) -> Option<Entity<GoToObjectDialog>> {
        self.go_to.as_ref().and_then(WeakEntity::upgrade)
    }

    /// Opens "go to object" over the objects of every open connection. Choosing one shows it in
    /// its connection's tab.
    pub fn open_go_to(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_resize_mode(cx);
        let browsers = self.schema_browsers(cx);
        let workspace = cx.weak_entity();
        let dialog = go_to::open(
            browsers,
            move |target: &Target, window, cx| {
                let target = target.clone();
                workspace
                    .update(cx, |this, cx| this.show_object(&target, window, cx))
                    .ok();
            },
            window,
            cx,
        );
        self.go_to = Some(dialog.downgrade());
    }

    /// Shows an object in its connection's tab: activates the tab, reveals the object in the
    /// schema tree and focuses it.
    pub fn show_object(&mut self, target: &Target, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.connection_tab(&target.profile) else {
            return;
        };
        self.open_tab(tab.clone(), window, cx);
        if let Some(browser) = tab.read(cx).browser().cloned() {
            browser.update(cx, |browser, cx| {
                browser.reveal(target.kind, target.oid, window, cx)
            });
        }
    }
}

/// Shows why a connection failed to open, as an error notification.
fn show_connection_failure(
    profile: &sextant_core::connection::ConnectionProfile,
    failure: &ConnectionFailure,
    window: &mut Window,
    cx: &mut App,
) {
    if failure.is_canceled() {
        return;
    }
    let mut lines: Vec<SharedString> = failure.fix(profile, cx).into_iter().collect();
    lines.extend(failure.details(cx));
    let note = crate::notice::with_lines(
        gpui_kit::component::notification::NotificationType::Error,
        failure.title(profile, cx),
        "connection-failure",
        lines,
    );
    window.push_notification(note, cx);
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let focused = self.focused_area(window, cx);

        let editor_and_results = v_resizable("workspace-results-split")
            .with_state(&self.results_split)
            .with_handle_appearance(gap::pane_gap_handle())
            .child(
                resizable_panel()
                    .visible(self.editor_visible)
                    .p(scale::SPACE_XXS)
                    .child(self.render_editor(focused == Some(Area::Editor), window, cx)),
            )
            .child(
                resizable_panel()
                    .size(self.initial_results_height)
                    .size_range(scale::SIZE_RESULTS_MIN..Pixels::MAX)
                    .visible(self.results_visible)
                    .p(scale::SPACE_XXS)
                    .child(self.render_results(focused == Some(Area::Results), window, cx)),
            );

        div()
            .id("workspace")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &FocusSidebar, window, cx| {
                this.focus_area(Area::Sidebar, window, cx)
            }))
            .on_action(cx.listener(|this, _: &FocusEditor, window, cx| {
                this.focus_area(Area::Editor, window, cx)
            }))
            .on_action(cx.listener(|this, _: &FocusResults, window, cx| {
                this.focus_area(Area::Results, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ExportResults, window, cx| this.export_results(window, cx)),
            )
            .on_action(cx.listener(|this, _: &CancelExport, _, cx| {
                this.results
                    .update(cx, |results, cx| results.cancel_export(cx));
            }))
            .on_action(
                cx.listener(|this, _: &FocusNextArea, window, cx| {
                    this.cycle_focus(true, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &FocusPreviousArea, window, cx| {
                this.cycle_focus(false, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &NextTab, window, cx| this.cycle_tab(true, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &PreviousTab, window, cx| this.cycle_tab(false, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &CloseTab, window, cx| this.close_active_tab(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ToggleSidebar, window, cx| this.toggle_sidebar(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ToggleResults, window, cx| this.toggle_results(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ToggleEditor, window, cx| this.toggle_editor(window, cx)),
            )
            .on_action(cx.listener(|this, _: &GoToError, window, cx| this.go_to_error(window, cx)))
            .on_action(cx.listener(|this, _: &MakeSidebarWider, window, cx| {
                this.resize_with_keyboard(Area::Sidebar, PanelResize::Grow, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MakeSidebarNarrower, window, cx| {
                this.resize_with_keyboard(Area::Sidebar, PanelResize::Shrink, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ResetSidebarWidth, window, cx| {
                this.resize_with_keyboard(Area::Sidebar, PanelResize::Reset, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MakeResultsTaller, window, cx| {
                this.resize_with_keyboard(Area::Results, PanelResize::Grow, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MakeResultsShorter, window, cx| {
                this.resize_with_keyboard(Area::Results, PanelResize::Shrink, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ResetResultsHeight, window, cx| {
                this.resize_with_keyboard(Area::Results, PanelResize::Reset, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ResizePanels, _, cx| this.start_resize_mode(cx)))
            .on_action(
                cx.listener(|this, _: &CloseWindow, window, cx| this.close_window(window, cx)),
            )
            .on_action(cx.listener(|this, _: &NewSqlEditor, window, cx| {
                crate::sql_editor::new_editor(this, window, cx);
            }))
            .on_action(cx.listener(|_, _: &OpenSqlFile, window, cx| {
                crate::sql_editor::open_files(window, cx)
            }))
            .on_action(cx.listener(|this, _: &Commit, window, cx| {
                this.end_transaction(connections::Ending::Commit, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Rollback, window, cx| {
                this.end_transaction(connections::Ending::Rollback, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleAutoCommit, _, cx| this.toggle_auto_commit(cx)))
            .on_action(
                cx.listener(|this, _: &connections::Disconnect, window, cx| {
                    this.disconnect(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &connections::Reconnect, window, cx| {
                this.reconnect(window, cx)
            }))
            .on_action(cx.listener(|this, _: &NewConnection, window, cx| {
                // A new connection starts in the folder selected in the list.
                let folder = this.connection_list.read(cx).current_folder(cx);
                connections::open_new_editor(folder.as_ref(), window, cx);
            }))
            .on_action(cx.listener(|_, _: &SetUpAssistantAccess, window, cx| {
                crate::assistants::setup::open(window, cx);
            }))
            .on_action(cx.listener(|_, _: &TurnOffAssistantAccess, window, cx| {
                crate::assistants::turn_off(window, cx);
            }))
            .on_action(cx.listener(|_, _: &RestoreDeletedScript, window, cx| {
                crate::assistants::restore_deleted(window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &OpenSettings, window, cx| this.open_settings(window, cx)),
            )
            .on_action(cx.listener(|this, _: &GoToObject, window, cx| this.open_go_to(window, cx)))
            .on_action(
                cx.listener(|this, _: &ShowDatabases, window, cx| this.show_databases(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SearchQueries, window, cx| {
                    this.open_query_search(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ShowQueryHistory, window, cx| {
                this.open_query_history(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowSavedQueries, window, cx| {
                this.open_saved_queries(window, cx)
            }))
            .on_action(cx.listener(|_, _: &ClearQueryHistory, window, cx| {
                crate::queries::history_view::confirm_clear(None, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenKeyboardShortcuts, window, cx| {
                this.open_shortcuts(window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenCommandPalette, window, cx| {
                // The palette's list moves with the arrows: they must not resize behind it.
                this.end_resize_mode(cx);
                this.palette = crate::palette::open(window, cx).map(|palette| palette.downgrade());
            }))
            .on_action(
                cx.listener(|this, _: &StartProductTour, window, cx| this.start_tour(window, cx)),
            )
            // The tour's steps can be run from the palette wherever focus is, while it runs.
            .when(self.tour.is_some(), |workspace| {
                workspace
                    .on_action(cx.listener(|this, _: &NextTourStep, window, cx| {
                        this.next_tour_step(window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &PreviousTourStep, window, cx| {
                        this.previous_tour_step(window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &EndProductTour, window, cx| {
                        this.end_tour(tour::Ending::Dismissed, window, cx)
                    }))
            })
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .p(scale::SPACE_XXS)
            .bg(tokens.surface_canvas)
            .text_color(tokens.text_primary)
            .text_size(scale::TEXT_UI)
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("workspace-sidebar-split")
                        .with_state(&self.sidebar_split)
                        .with_handle_appearance(gap::pane_gap_handle())
                        .child(
                            resizable_panel()
                                .size(self.initial_sidebar_width)
                                .size_range(scale::SIZE_SIDEBAR_MIN..scale::SIZE_SIDEBAR_MAX)
                                .visible(self.sidebar_visible)
                                .p(scale::SPACE_XXS)
                                .child(self.render_sidebar(
                                    focused == Some(Area::Sidebar),
                                    window,
                                    cx,
                                )),
                        )
                        .child(
                            resizable_panel().child(
                                v_flex()
                                    .size_full()
                                    .children(self.render_tab_strip(cx))
                                    .child(div().flex_1().min_h_0().child(editor_and_results)),
                            ),
                        ),
                ),
            )
            .child(self.render_status_bar(window, cx))
            .when(self.resize_mode_active(), |workspace| {
                workspace.child(self.render_resize_hint(cx))
            })
            .children(self.render_tour_at(Anchor::Window, window, cx))
    }
}

impl Workspace {
    fn render_sidebar(
        &self,
        focused: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = *cx.tokens();
        let content: AnyElement = if self.shows_connection_list(cx) {
            div()
                .flex_1()
                .min_h_0()
                .child(self.connection_list.clone())
                .into_any_element()
        } else {
            v_flex()
                .flex_1()
                .gap(scale::SPACE_SM)
                .p(scale::SPACE_MD)
                .text_color(tokens.text_muted)
                .child(crate::t!(cx, "workspace-sidebar-empty"))
                .child(action_button(
                    "workspace-sidebar-new-connection",
                    crate::t!(cx, "workspace-new-connection"),
                    &NewConnection,
                    &self.sidebar_focus,
                ))
                .into_any_element()
        };
        pane("workspace-sidebar", &self.sidebar_focus, cx)
            .aria_label(crate::t!(cx, "workspace-sidebar-title"))
            .bg(tokens.surface_chrome)
            .child(
                pane_header(crate::t!(cx, "workspace-sidebar-title"), cx).child(
                    div().flex_1().flex().justify_end().child(
                        Button::new("workspace-sidebar-add-connection")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .tooltip(crate::t!(cx, "workspace-new-connection"))
                            .tab_stop(false)
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(NewConnection), cx)
                            }),
                    ),
                ),
            )
            .child(content)
            .children(self.render_tour_at(Anchor::Area(Area::Sidebar), window, cx))
            .children(focus_ring(focused, cx))
    }

    fn render_editor(
        &self,
        focused: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = *cx.tokens();
        let content: AnyElement = match self.tabs.active() {
            Some(tab) => div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(tab.view.clone())
                .into_any_element(),
            None => self.render_empty_state(window, cx).into_any_element(),
        };
        pane("workspace-editor", &self.editor_focus, cx)
            .aria_label(crate::t!(cx, "workspace-editor-title"))
            .bg(tokens.surface_pane)
            .when(!self.tabs.is_empty(), |pane| {
                pane.child(self.render_tab_bar(cx))
            })
            .child(content)
            .children(self.render_tour_at(Anchor::Area(Area::Editor), window, cx))
            .children(focus_ring(focused, cx))
    }

    /// The tab bar on its own, above the results, while the editor is hidden: it shows which
    /// tab the results belong to, and choosing a tab shows the editor again.
    fn render_tab_strip(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.editor_visible || self.tabs.is_empty() {
            return None;
        }
        let tokens = *cx.tokens();
        Some(
            div().flex_none().p(scale::SPACE_XXS).child(
                div()
                    .id("workspace-tab-strip")
                    .test_support()
                    .aria_label(crate::t!(cx, "workspace-tab-strip"))
                    .overflow_hidden()
                    .rounded(scale::RADIUS_LG)
                    .border(scale::SIZE_BORDER)
                    .border_color(tokens.border_subtle)
                    .bg(tokens.surface_pane)
                    .child(self.render_tab_bar(cx)),
            ),
        )
    }

    fn render_tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = *cx.tokens();
        let manager = connections::manager(cx);
        let tabs = self.tabs.iter().map(|tab| {
            let id = tab.id;
            let profile = (tab.connection)(cx)
                .and_then(|connection| manager.read(cx).profile(&connection).cloned());
            let marker = profile.map(|profile| {
                let scope = format!("workspace-tab-{}", id.as_u64());
                h_flex()
                    .gap(scale::SPACE_XS)
                    .child(connections::marker(
                        format!("{scope}-color"),
                        div().size(scale::SPACE_SM).rounded(scale::RADIUS_SM),
                        connections::marker_color(&profile, &tokens),
                        profile.color,
                        cx,
                    ))
                    .children(connections::connection_tags(&scope, &profile, &tokens, cx))
            });
            // A dot marks unsaved changes: a shape, not only a color, with a name for assistive
            // technology.
            let unsaved = (tab.dirty)(cx).then(|| {
                div()
                    .id(ElementId::NamedInteger(
                        "workspace-tab-unsaved".into(),
                        id.as_u64(),
                    ))
                    .test_support()
                    .role(Role::Image)
                    .aria_label(crate::t!(cx, "workspace-tab-unsaved"))
                    .size(scale::SIZE_DOT)
                    .rounded_full()
                    .bg(tokens.text_muted)
            });
            Tab::new()
                .label((tab.title)(cx))
                .when_some(marker, |tab, marker| tab.prefix(marker))
                .suffix(
                    h_flex().gap(scale::SPACE_XS).children(unsaved).child(
                        Button::new(ElementId::NamedInteger(
                            "workspace-tab-close".into(),
                            id.as_u64(),
                        ))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .tooltip(crate::t!(cx, "workspace-tab-close"))
                        .tab_stop(false)
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if let Some(index) = this.tabs.position(|tab| tab.id == id) {
                                    this.close_tab(index, window, cx);
                                }
                            },
                        )),
                    ),
                )
        });
        TabBar::new("workspace-tabs")
            .children(tabs)
            .when_some(self.tabs.active_index(), TabBar::selected_index)
            .on_click(
                cx.listener(|this, index: &usize, window, cx| {
                    this.activate_tab(*index, window, cx)
                }),
            )
    }

    fn render_empty_state(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let shortcut = |label: SharedString, action: &dyn Action| {
            h_flex()
                .gap(scale::SPACE_SM)
                .justify_between()
                .child(label)
                .children(Kbd::binding_for_action(action, Some(KEY_CONTEXT), window))
        };
        v_flex()
            .id("workspace-empty")
            .flex_1()
            .items_center()
            .justify_center()
            .gap(scale::SPACE_LG)
            .p(scale::SPACE_XXL)
            .child(div().text_color(tokens.text_primary).child(crate::t!(
                cx,
                "workspace-empty-title",
                app = APP_NAME
            )))
            .child(
                h_flex()
                    .gap(scale::SPACE_SM)
                    .child(
                        action_button(
                            "workspace-empty-new-connection",
                            crate::t!(cx, "workspace-new-connection"),
                            &NewConnection,
                            &self.editor_focus,
                        )
                        .primary(),
                    )
                    .when(tour::is_offered(cx) && self.tour.is_none(), |buttons| {
                        buttons.child(action_button(
                            "workspace-empty-take-tour",
                            crate::t!(cx, "workspace-take-tour"),
                            &StartProductTour,
                            &self.editor_focus,
                        ))
                    })
                    .child(action_button(
                        "workspace-empty-command-palette",
                        crate::t!(cx, "workspace-command-palette"),
                        &OpenCommandPalette,
                        &self.editor_focus,
                    )),
            )
            .child(
                v_flex()
                    .gap(scale::SPACE_XS)
                    .text_color(tokens.text_muted)
                    .child(shortcut(
                        crate::t!(cx, "workspace-shortcut-next-area"),
                        &FocusNextArea,
                    ))
                    .child(shortcut(
                        crate::t!(cx, "workspace-shortcut-toggle-sidebar"),
                        &ToggleSidebar,
                    ))
                    .child(shortcut(
                        crate::t!(cx, "workspace-shortcut-toggle-results"),
                        &ToggleResults,
                    ))
                    .child(shortcut(
                        crate::t!(cx, "workspace-shortcut-toggle-editor"),
                        &ToggleEditor,
                    )),
            )
    }

    fn render_results(
        &self,
        focused: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = *cx.tokens();
        pane("workspace-results", &self.results_focus, cx)
            .aria_label(crate::t!(cx, "workspace-results-title"))
            .bg(tokens.surface_pane)
            // The results are clipped inside the pane's edge, not by the pane itself: a clip
            // on the pane would also cut away the focus outline drawn on that edge.
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.results.clone()),
            )
            .children(self.render_tour_at(Anchor::Area(Area::Results), window, cx))
            .children(focus_ring(focused, cx))
    }
}

impl Workspace {
    /// The status bar at the bottom of the window: the active tab's connection, with its
    /// environment, read-only mark and encryption. A production connection fills the bar with
    /// the production color.
    fn render_status_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let manager = connections::manager(cx);
        let manager = manager.read(cx);
        let active = self
            .active_connection(cx)
            .and_then(|id| manager.profile(&id).cloned().map(|profile| (id, profile)));
        let bar = h_flex()
            .id("workspace-status-bar")
            .test_support()
            .role(Role::Status)
            .relative()
            .flex_none()
            .h(scale::SIZE_STATUSBAR)
            .mt(scale::SPACE_XXS)
            .px(scale::SPACE_MD)
            .gap(scale::SPACE_SM)
            .rounded(scale::RADIUS_SM)
            .text_xs()
            .children(self.render_tour_at(Anchor::StatusBar, window, cx));
        let Some((id, profile)) = active else {
            let text = crate::t!(cx, "workspace-status-no-connection");
            return bar
                .aria_label(text.clone())
                .bg(tokens.surface_chrome)
                .text_color(tokens.text_muted)
                .child(text);
        };
        let production = connections::is_production(&profile);
        let state = match manager.state(&id) {
            Some(SessionState::Open(connection)) => {
                if connection.encryption().is_encrypted() {
                    crate::t!(cx, "workspace-status-connected")
                } else {
                    crate::t!(cx, "workspace-status-unencrypted")
                }
            }
            Some(SessionState::Connecting) => crate::t!(cx, "connection-state-connecting"),
            Some(SessionState::Failed(_) | SessionState::Lost(_)) => {
                crate::t!(cx, "connection-state-failed")
            }
            None => crate::t!(cx, "connection-tab-closed"),
        };
        let mut words = vec![profile.name.clone()];
        if let Some(environment) = profile.environment {
            words.push(connections::environment_name(environment, cx).to_string());
        }
        if profile.read_only {
            words.push(crate::t!(cx, "connection-tag-read-only").to_string());
        }
        let protected = profile.is_protected_outside_production();
        if protected {
            words.push(crate::t!(cx, "connection-tag-protected").to_string());
        }
        words.push(state.to_string());
        let transaction = manager
            .transaction(&id)
            .map(|status| (*status, transactions::describe(status, cx)));
        if let Some((_, (text, _))) = &transaction {
            words.push(text.to_string());
        }
        let label = words.join(", ");
        let colors = connections::status_bar_colors(&profile, &tokens);
        bar.aria_label(label)
            .bg(colors.ground)
            .text_color(colors.text)
            .child(connections::marker(
                "workspace-status-color",
                div().size(scale::SPACE_SM).rounded(scale::RADIUS_SM),
                colors.marker,
                colors.chosen,
                cx,
            ))
            .child(div().truncate().child(profile.name.clone()))
            .children(profile.environment.map(|environment| {
                connections::tag(
                    "workspace-status-environment",
                    connections::environment_tag(environment, cx),
                    if production {
                        tokens.status_danger_contrast
                    } else {
                        connections::environment_color(environment, &tokens)
                    },
                )
            }))
            .when(profile.read_only, |bar| {
                bar.child(connections::tag(
                    "workspace-status-read-only",
                    crate::t!(cx, "connection-tag-read-only"),
                    colors.text,
                ))
            })
            .when(protected, |bar| {
                bar.child(connections::tag(
                    "workspace-status-protected",
                    crate::t!(cx, "connection-tag-protected"),
                    tokens.status_warning,
                ))
            })
            .child(div().flex_1())
            .children(transaction.map(|(status, (text, attention))| {
                self.render_transaction(status, text, attention, production, cx)
            }))
            .child(state)
    }

    /// The transaction state of the active tab's connection, with Commit and Roll back while
    /// a transaction is open. A dot in the warning color marks an open transaction, in the
    /// danger color a failed one.
    fn render_transaction(
        &self,
        status: connections::TransactionStatus,
        text: SharedString,
        attention: Attention,
        production: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = *cx.tokens();
        let dot = match (attention, production) {
            (Attention::None, _) => None,
            (_, true) => Some(tokens.status_danger_contrast),
            (Attention::Open, false) => Some(tokens.status_warning),
            (Attention::Failed, false) => Some(tokens.status_danger),
        };
        let idle = status.ending.is_none();
        h_flex()
            .gap(scale::SPACE_XS)
            .children(dot.map(|color| {
                div()
                    .size(scale::SPACE_SM)
                    .rounded(scale::RADIUS_SM)
                    .bg(color)
            }))
            .child(
                div()
                    .id("workspace-status-transaction")
                    .test_support()
                    .aria_label(text.clone())
                    .child(text),
            )
            .when(status.is_open() && idle, |row| {
                // A failed transaction can only be rolled back: COMMIT would roll it back too,
                // which would mislead.
                row.when(status.state != TransactionState::Failed, |row| {
                    row.child(
                        Button::new("workspace-status-commit")
                            .ghost()
                            .xsmall()
                            .label(crate::t!(cx, "transaction-commit"))
                            .tab_stop(false)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.end_transaction(connections::Ending::Commit, window, cx)
                            })),
                    )
                })
                .child(
                    Button::new("workspace-status-rollback")
                        .ghost()
                        .xsmall()
                        .label(crate::t!(cx, "transaction-rollback"))
                        .tab_stop(false)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.end_transaction(connections::Ending::Rollback, window, cx)
                        })),
                )
            })
    }

    /// The hint shown while resize mode is on, centered at the bottom of the window: which keys
    /// resize what, and how to finish.
    fn render_resize_hint(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let keys = |keys: &[&str], label: SharedString| {
            h_flex()
                .gap(scale::SPACE_XS)
                .children(keys.iter().map(|key| {
                    Kbd::new(Keystroke {
                        key: (*key).into(),
                        ..Keystroke::default()
                    })
                }))
                .child(div().pl(scale::SPACE_XXS).child(label))
        };
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(scale::SPACE_XL)
            .flex()
            .justify_center()
            .child(
                h_flex()
                    .id("workspace-resize-hint")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(crate::t!(cx, "workspace-resize-mode"))
                    .gap(scale::SPACE_LG)
                    .px(scale::SPACE_MD)
                    .py(scale::SPACE_SM)
                    .rounded(scale::RADIUS_MD)
                    .border(scale::SIZE_BORDER)
                    .border_color(tokens.border_strong)
                    .bg(tokens.surface_popover)
                    .text_color(tokens.text_muted)
                    .child(
                        div()
                            .text_color(tokens.text_primary)
                            .child(crate::t!(cx, "workspace-resize-mode")),
                    )
                    .child(keys(
                        &["left", "right"],
                        crate::t!(cx, "workspace-resize-mode-sidebar"),
                    ))
                    .child(keys(
                        &["up", "down"],
                        crate::t!(cx, "workspace-resize-mode-results"),
                    ))
                    .child(keys(
                        &["escape"],
                        crate::t!(cx, "workspace-resize-mode-done"),
                    )),
            )
    }
}

/// One of the three areas: a rounded pane that tracks the area's focus handle. Callers add
/// [`focus_ring`] as its last child.
fn pane(id: &'static str, focus_handle: &FocusHandle, cx: &App) -> ObservedElement<Stateful<Div>> {
    let tokens = *cx.tokens();
    v_flex()
        .id(id)
        .test_support()
        .role(Role::Group)
        .track_focus(focus_handle)
        .relative()
        .size_full()
        .rounded(scale::RADIUS_LG)
        .border(scale::SIZE_BORDER)
        .border_color(tokens.border_subtle)
}

/// The focus outline, drawn over the edge of the pane that contains focus. It is the pane's
/// last child, so the pane's content never paints over it.
///
/// It is a quiet hint, not an alert: it lies exactly on the pane's own outline, at the same
/// width, and only changes its color to the softer pane focus color. Controls inside the pane
/// keep the stronger `border_focus` ring.
fn focus_ring(focused: bool, cx: &App) -> Option<impl IntoElement> {
    let tokens = *cx.tokens();
    focused.then(|| {
        div()
            .id("workspace-focus-ring")
            .test_support()
            .absolute()
            .top(-scale::SIZE_BORDER)
            .left(-scale::SIZE_BORDER)
            .right(-scale::SIZE_BORDER)
            .bottom(-scale::SIZE_BORDER)
            .rounded(scale::RADIUS_LG)
            .border(scale::SIZE_BORDER)
            .border_color(tokens.border_focus_pane)
    })
}

/// The title row at the top of the sidebar.
fn pane_header(title: SharedString, cx: &App) -> Div {
    let tokens = *cx.tokens();
    h_flex()
        .flex_none()
        .h(scale::SIZE_PANE_HEADER)
        .px(scale::SPACE_MD)
        .border_b(scale::SIZE_BORDER)
        .border_color(tokens.border_subtle)
        .text_color(tokens.text_muted)
        .child(title)
}

/// A button that dispatches `action` from `focus_handle`, so the handler that applies where the
/// button is runs it.
fn action_button(
    id: &'static str,
    label: SharedString,
    action: &dyn Action,
    focus_handle: &FocusHandle,
) -> Button {
    let action = action.boxed_clone();
    let focus_handle = focus_handle.clone();
    Button::new(id)
        .label(label)
        .small()
        .on_click(move |_, window, cx| {
            focus_handle.dispatch_action(action.as_ref(), window, cx);
        })
}

/// A panel size from the settings, in pixels.
fn panel_pixels(size: u32) -> Pixels {
    gpui_kit::px(size as f32)
}

/// A panel's size as the settings keep it: whole pixels, within the range the file accepts.
fn settings_size(size: Pixels) -> u32 {
    let range = sextant_store::settings::PANEL_SIZE_RANGE;
    let pixels = f32::from(size).round();
    // Clamped first, so the conversion can't overflow; whole numbers convert exactly.
    pixels.clamp(*range.start() as f32, *range.end() as f32) as u32
}

/// The main window's title: the product name, through the message catalog.
pub(crate) fn main_window_title(cx: &App) -> SharedString {
    crate::t!(cx, "main-window-title", app = APP_NAME)
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AnyWindowHandle, KeyBinding, Modifiers, MouseButton, Point, TestAppContext,
        VisualTestContext, point, px,
    };

    use super::*;

    /// A tab for the tests: a title, and an inner element that can take focus and disappear.
    struct TestTab {
        title: SharedString,
        focus_handle: FocusHandle,
        inner_focus: FocusHandle,
        show_inner: bool,
    }

    impl TestTab {
        fn new(title: &'static str, cx: &mut Context<Self>) -> Self {
            Self {
                title: title.into(),
                focus_handle: cx.focus_handle(),
                inner_focus: cx.focus_handle(),
                show_inner: true,
            }
        }
    }

    impl Render for TestTab {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .track_focus(&self.focus_handle)
                .size_full()
                .child(self.title.clone())
                .when(self.show_inner, |el| {
                    el.child(div().track_focus(&self.inner_focus).child("inner"))
                })
        }
    }

    impl Focusable for TestTab {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl TabItem for TestTab {
        fn tab_title(&self, _: &App) -> SharedString {
            self.title.clone()
        }
    }

    struct Harness {
        window: AnyWindowHandle,
        workspace: Entity<Workspace>,
    }

    impl Harness {
        async fn open(cx: &mut TestAppContext) -> Self {
            cx.update(crate::init);
            let (window, workspace) = cx.update(crate::open_main_window).await.unwrap();
            let harness = Self { window, workspace };
            harness.render(cx);
            harness
        }

        fn update<R>(
            &self,
            cx: &mut TestAppContext,
            f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
        ) -> R {
            let workspace = self.workspace.clone();
            let result = cx
                .update_window(self.window, |_, window, cx| {
                    workspace.update(cx, |workspace, cx| f(workspace, window, cx))
                })
                .unwrap();
            self.render(cx);
            result
        }

        fn read<R>(
            &self,
            cx: &mut TestAppContext,
            f: impl FnOnce(&Workspace, &Window, &App) -> R,
        ) -> R {
            let workspace = self.workspace.clone();
            cx.update_window(self.window, |_, window, cx| {
                f(workspace.read(cx), window, cx)
            })
            .unwrap()
        }

        fn render(&self, cx: &mut TestAppContext) {
            cx.run_until_parked();
            cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
                .unwrap();
        }

        fn press(&self, cx: &mut TestAppContext, keys: &str) {
            cx.simulate_keystrokes(self.window, keys);
            self.render(cx);
        }

        fn focused(&self, cx: &mut TestAppContext) -> Option<Area> {
            self.read(cx, |workspace, window, cx| {
                workspace.focused_area(window, cx)
            })
        }

        fn open_tab(&self, cx: &mut TestAppContext, title: &'static str) -> Entity<TestTab> {
            let tab = cx.new(|cx| TestTab::new(title, cx));
            let item = tab.clone();
            self.update(cx, |workspace, window, cx| {
                workspace.open_tab(item, window, cx)
            });
            tab
        }

        fn titles(&self, cx: &mut TestAppContext) -> Vec<String> {
            self.read(cx, |workspace, _, cx| {
                workspace
                    .tab_titles(cx)
                    .iter()
                    .map(ToString::to_string)
                    .collect()
            })
        }

        fn active_title(&self, cx: &mut TestAppContext) -> Option<String> {
            let titles = self.titles(cx);
            self.read(cx, |workspace, _, _| workspace.active_tab_index())
                .map(|index| titles[index].clone())
        }

        fn tab_has_focus(&self, cx: &mut TestAppContext, tab: &Entity<TestTab>) -> bool {
            let tab = tab.clone();
            self.read(cx, |_, window, cx| {
                tab.read(cx).focus_handle.contains_focused(window, cx)
            })
        }

        /// The number of focus outlines drawn, and whether the one drawn lies exactly on the
        /// outline of `area`: it covers the pane's own edge and doesn't grow past it.
        fn focus_ring_in(&self, cx: &mut TestAppContext, area: &'static str) -> (usize, bool) {
            cx.update_window(self.window, |_, window, _| {
                let rings = window.find_all("workspace-focus-ring");
                let pane = window.find(area).bounds();
                let on_outline = rings.first().is_some_and(|ring| ring.bounds() == pane);
                (rings.len(), on_outline)
            })
            .unwrap()
        }

        /// The sides of the focus outline that are not painted: none when it is drawn whole.
        ///
        /// gpui paints a bordered quad as several pieces, each clipped by its own content
        /// mask, and the clip of every ancestor that hides its overflow narrows those masks.
        /// A side is painted when some piece's mask holds the middle of that side's border.
        fn focus_ring_unpainted_sides(&self, cx: &mut TestAppContext) -> Vec<&'static str> {
            cx.update_window(self.window, |_, window, cx| {
                let color: gpui_kit::Hsla = cx.tokens().border_focus_pane.into();
                let pieces: Vec<_> = window
                    .painted_quads()
                    .into_iter()
                    .filter(|quad| quad.border_color == color)
                    .collect();
                let Some(ring) = pieces.first() else {
                    return vec!["top", "right", "bottom", "left"];
                };
                assert!(
                    pieces.iter().all(|piece| piece.bounds == ring.bounds),
                    "one focus outline is drawn"
                );
                let (bounds, widths) = (ring.bounds, ring.border_widths);
                let (x, y) = (bounds.origin.x.0, bounds.origin.y.0);
                let (w, h) = (bounds.size.width.0, bounds.size.height.0);
                let sides = [
                    ("top", x + w / 2., y + widths.top.0 / 2.),
                    ("right", x + w - widths.right.0 / 2., y + h / 2.),
                    ("bottom", x + w / 2., y + h - widths.bottom.0 / 2.),
                    ("left", x + widths.left.0 / 2., y + h / 2.),
                ];
                sides
                    .into_iter()
                    .filter(|&(_, px, py)| {
                        !pieces.iter().any(|piece| {
                            let mask = piece.content_mask.bounds;
                            let (mx, my) = (mask.origin.x.0, mask.origin.y.0);
                            (mx..mx + mask.size.width.0).contains(&px)
                                && (my..my + mask.size.height.0).contains(&py)
                        })
                    })
                    .map(|(side, _, _)| side)
                    .collect()
            })
            .unwrap()
        }
    }

    #[gpui_kit::test]
    async fn the_window_opens_with_focus_on_the_empty_editor(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        assert_eq!(ws.focused(cx), Some(Area::Editor));
        assert_eq!(ws.focus_ring_in(cx, "workspace-editor"), (1, true));
        ws.read(cx, |workspace, window, _| {
            assert_eq!(workspace.tab_count(), 0);
            assert!(workspace.sidebar_visible() && workspace.results_visible());
            assert!(window.try_find("workspace-empty-new-connection").is_some());
            assert!(window.try_find("workspace-empty-command-palette").is_some());
            assert!(window.try_find("workspace-tabs").is_none());
        });
    }

    #[gpui_kit::test]
    async fn shortcuts_move_focus_to_each_area(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;

        ws.press(cx, "secondary-1");
        assert_eq!(ws.focused(cx), Some(Area::Sidebar));
        assert_eq!(ws.focus_ring_in(cx, "workspace-sidebar"), (1, true));

        ws.press(cx, "secondary-3");
        assert_eq!(ws.focused(cx), Some(Area::Results));
        assert_eq!(ws.focus_ring_in(cx, "workspace-results"), (1, true));

        ws.press(cx, "secondary-2");
        assert_eq!(ws.focused(cx), Some(Area::Editor));
        assert_eq!(ws.focus_ring_in(cx, "workspace-editor"), (1, true));
    }

    /// The results pane clips its content; that clip must not cut away the focus outline,
    /// which lies on the pane's own edge (#212).
    #[gpui_kit::test]
    async fn every_area_paints_its_focus_ring_whole(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;

        for (key, area) in [
            ("secondary-1", Area::Sidebar),
            ("secondary-2", Area::Editor),
            ("secondary-3", Area::Results),
        ] {
            ws.press(cx, key);
            assert_eq!(ws.focused(cx), Some(area));
            assert_eq!(
                ws.focus_ring_unpainted_sides(cx),
                Vec::<&str>::new(),
                "{area:?}"
            );
        }
    }

    #[gpui_kit::test]
    async fn f6_cycles_through_the_visible_areas(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;

        ws.press(cx, "f6");
        assert_eq!(ws.focused(cx), Some(Area::Results));
        ws.press(cx, "f6");
        assert_eq!(ws.focused(cx), Some(Area::Sidebar));
        ws.press(cx, "shift-f6");
        assert_eq!(ws.focused(cx), Some(Area::Results));

        // Hidden areas are skipped.
        ws.press(cx, "secondary-b");
        ws.press(cx, "f6");
        assert_eq!(ws.focused(cx), Some(Area::Editor));
        ws.press(cx, "f6");
        assert_eq!(ws.focused(cx), Some(Area::Results));
    }

    #[gpui_kit::test]
    async fn hiding_a_focused_panel_moves_focus_to_the_editor(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;

        ws.press(cx, "secondary-1");
        ws.press(cx, "secondary-b");
        assert!(!ws.read(cx, |workspace, _, _| workspace.sidebar_visible()));
        assert_eq!(ws.focused(cx), Some(Area::Editor));
        assert!(ws.read(cx, |_, window, _| {
            window.try_find("workspace-sidebar").is_none()
        }));

        ws.press(cx, "secondary-3");
        ws.press(cx, "secondary-j");
        assert!(!ws.read(cx, |workspace, _, _| workspace.results_visible()));
        assert_eq!(ws.focused(cx), Some(Area::Editor));

        // Hiding a panel without focus leaves focus where it is.
        ws.press(cx, "secondary-j");
        ws.press(cx, "secondary-3");
        ws.press(cx, "secondary-b");
        assert!(ws.read(cx, |workspace, _, _| workspace.sidebar_visible()));
        assert_eq!(ws.focused(cx), Some(Area::Results));
    }

    #[gpui_kit::test]
    async fn focusing_a_hidden_panel_shows_it(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        ws.press(cx, "secondary-b");
        ws.press(cx, "secondary-j");

        ws.press(cx, "secondary-1");
        assert!(ws.read(cx, |workspace, _, _| workspace.sidebar_visible()));
        assert_eq!(ws.focused(cx), Some(Area::Sidebar));

        ws.press(cx, "secondary-3");
        assert!(ws.read(cx, |workspace, _, _| workspace.results_visible()));
        assert_eq!(ws.focused(cx), Some(Area::Results));
    }

    impl Harness {
        fn visible(&self, cx: &mut TestAppContext) -> [bool; 3] {
            self.read(cx, |workspace, _, _| {
                Area::ALL.map(|area| workspace.is_visible(area))
            })
        }

        fn shows(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
            self.read(cx, |_, window, _| window.try_find(id).is_some())
        }

        fn bounds(&self, cx: &mut TestAppContext, id: &'static str) -> gpui_kit::Bounds<Pixels> {
            self.read(cx, |_, window, _| window.find(id).bounds())
        }
    }

    #[gpui_kit::test]
    async fn the_shortcut_hides_the_editor_and_the_results_take_its_space(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        let tab = ws.open_tab(cx, "query");
        let editor = ws.bounds(cx, "workspace-editor");
        let results = ws.bounds(cx, "workspace-results");

        ws.press(cx, "secondary-shift-j");
        assert_eq!(ws.visible(cx), [true, false, true]);
        assert!(!ws.shows(cx, "workspace-editor"));
        // The results fill the column; only the tab bar stays above them, so they still show
        // which tab they belong to.
        let tall = ws.bounds(cx, "workspace-results");
        assert_eq!(tall.bottom(), results.bottom());
        assert!(tall.top() < editor.center().y, "{tall:?} over {editor:?}");
        let strip = ws.bounds(cx, "workspace-tab-strip");
        assert!(strip.top() < editor.top() + px(8.) && strip.bottom() < tall.top());
        let label = cx
            .update_window(ws.window, |_, window, _| {
                window
                    .within("workspace-tab-strip")
                    .find(ElementId::Integer(0))
                    .label()
                    .map(String::from)
            })
            .unwrap();
        assert_eq!(label.as_deref(), Some("query"));
        // The editor had focus: it moved to the results.
        assert_eq!(ws.focused(cx), Some(Area::Results));
        assert!(!ws.tab_has_focus(cx, &tab));

        // Shown again, the editor and the results have the sizes they had, and focus stays.
        ws.press(cx, "secondary-shift-j");
        assert_eq!(ws.visible(cx), [true, true, true]);
        assert!(!ws.shows(cx, "workspace-tab-strip"));
        assert_eq!(ws.results_height(cx), scale::SIZE_RESULTS);
        let near = |a: Pixels, b: Pixels| (a - b).abs() < px(1.);
        let shown = ws.bounds(cx, "workspace-editor");
        assert!(near(shown.top(), editor.top()) && near(shown.bottom(), editor.bottom()));
        let shown = ws.bounds(cx, "workspace-results");
        assert!(near(shown.top(), results.top()) && near(shown.bottom(), results.bottom()));
        assert_eq!(ws.focused(cx), Some(Area::Results));
    }

    #[gpui_kit::test]
    async fn the_editor_and_the_results_are_never_both_hidden(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;

        // Hiding the editor while the results are hidden shows the results.
        ws.press(cx, "secondary-j");
        assert_eq!(ws.visible(cx), [true, true, false]);
        ws.press(cx, "secondary-shift-j");
        assert_eq!(ws.visible(cx), [true, false, true]);
        assert_eq!(ws.focused(cx), Some(Area::Results));

        // Hiding the results while the editor is hidden shows the editor, and focus goes there.
        ws.press(cx, "secondary-j");
        assert_eq!(ws.visible(cx), [true, true, false]);
        assert_eq!(ws.focused(cx), Some(Area::Editor));
        assert!(ws.shows(cx, "workspace-editor"));
        assert!(!ws.shows(cx, "workspace-results"));

        // With no tab open, no tab bar takes room from the results.
        ws.press(cx, "secondary-shift-j");
        assert!(!ws.shows(cx, "workspace-tab-strip"));
    }

    #[gpui_kit::test]
    async fn focus_never_stays_in_a_hidden_editor(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        ws.open_tab(cx, "query");
        ws.press(cx, "secondary-shift-j");

        // Hiding the focused sidebar moves focus to the results, not to the hidden editor.
        ws.press(cx, "secondary-1");
        ws.press(cx, "secondary-b");
        assert_eq!(ws.visible(cx), [false, false, true]);
        assert_eq!(ws.focused(cx), Some(Area::Results));

        // Cycling skips the hidden editor, both ways.
        ws.press(cx, "secondary-b");
        ws.press(cx, "f6");
        assert_eq!(ws.focused(cx), Some(Area::Sidebar));
        ws.press(cx, "f6");
        assert_eq!(ws.focused(cx), Some(Area::Results));
        ws.press(cx, "shift-f6");
        assert_eq!(ws.focused(cx), Some(Area::Sidebar));
        ws.press(cx, "shift-f6");
        assert_eq!(ws.focused(cx), Some(Area::Results));
        assert!(!ws.read(cx, |workspace, _, _| workspace.editor_visible()));

        // Hiding the editor without focus leaves focus where it is.
        ws.press(cx, "secondary-shift-j");
        ws.press(cx, "secondary-1");
        ws.press(cx, "secondary-shift-j");
        assert_eq!(ws.focused(cx), Some(Area::Sidebar));
    }

    #[gpui_kit::test]
    async fn what_works_in_the_editor_shows_it_first(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        let first = ws.open_tab(cx, "first");
        let hidden = |ws: &Harness, cx: &mut TestAppContext| {
            ws.press(cx, "secondary-shift-j");
            assert!(!ws.read(cx, |workspace, _, _| workspace.editor_visible()));
        };

        // Focusing the editor.
        hidden(&ws, cx);
        ws.press(cx, "secondary-2");
        assert!(ws.tab_has_focus(cx, &first));
        assert!(ws.shows(cx, "workspace-editor"));

        // Opening a tab: a new SQL editor, a file, a query from the history or the saved
        // queries all open in a tab.
        hidden(&ws, cx);
        let second = ws.open_tab(cx, "second");
        assert!(ws.tab_has_focus(cx, &second));
        assert!(ws.read(cx, |workspace, _, _| workspace.editor_visible()));

        // Choosing a tab in the tab bar shown above the results.
        hidden(&ws, cx);
        cx.update_window(ws.window, |_, window, cx| {
            window
                .within("workspace-tab-strip")
                .click(ElementId::Integer(0), cx)
        })
        .unwrap();
        ws.render(cx);
        assert!(ws.tab_has_focus(cx, &first));
        assert!(ws.read(cx, |workspace, _, _| workspace.editor_visible()));

        // Switching tabs from the keyboard.
        hidden(&ws, cx);
        ws.press(cx, "ctrl-tab");
        assert!(ws.tab_has_focus(cx, &second));
        assert!(ws.read(cx, |workspace, _, _| workspace.editor_visible()));
    }

    #[gpui_kit::test]
    async fn a_new_sql_editor_shows_the_hidden_editor(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        ws.press(cx, "secondary-shift-j");
        ws.press(cx, "secondary-n");
        assert!(ws.read(cx, |workspace, _, _| workspace.editor_visible()));
        assert_eq!(ws.read(cx, |workspace, _, _| workspace.tab_count()), 1);
        assert_eq!(ws.focused(cx), Some(Area::Editor));
    }

    #[gpui_kit::test]
    async fn resizing_the_results_over_a_hidden_editor_shows_the_editor(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        ws.press(cx, "secondary-shift-j");

        ws.press(cx, "secondary-alt-r up");
        assert!(ws.read(cx, |workspace, _, _| workspace.editor_visible()));
        assert_eq!(ws.results_height(cx), scale::SIZE_RESULTS);
        assert!(drawn_close_to(
            ws.drawn(cx, "workspace-results", false),
            scale::SIZE_RESULTS
        ));
        // Resize mode is on: the next arrow resizes the results that now show at their size.
        ws.press(cx, "up");
        assert_eq!(
            ws.results_height(cx),
            scale::SIZE_RESULTS + scale::SIZE_RESIZE_STEP
        );
    }

    #[gpui_kit::test]
    async fn opened_tabs_are_active_focused_and_open_next_to_the_active_one(
        cx: &mut TestAppContext,
    ) {
        let ws = Harness::open(cx).await;
        let first = ws.open_tab(cx, "first");
        assert!(ws.tab_has_focus(cx, &first));
        assert_eq!(ws.focused(cx), Some(Area::Editor));

        ws.open_tab(cx, "second");
        ws.press(cx, "ctrl-shift-tab");
        assert_eq!(ws.active_title(cx).as_deref(), Some("first"));
        let third = ws.open_tab(cx, "third");

        assert_eq!(ws.titles(cx), ["first", "third", "second"]);
        assert_eq!(ws.active_title(cx).as_deref(), Some("third"));
        assert!(ws.tab_has_focus(cx, &third));
        assert!(ws.read(cx, |_, window, _| {
            window.try_find("workspace-empty-new-connection").is_none()
        }));
    }

    #[gpui_kit::test]
    async fn opening_an_open_item_activates_its_tab(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        let first = ws.open_tab(cx, "first");
        ws.open_tab(cx, "second");

        let item = first.clone();
        ws.update(cx, |workspace, window, cx| {
            workspace.open_tab(item, window, cx)
        });
        assert_eq!(ws.titles(cx), ["first", "second"]);
        assert_eq!(ws.active_title(cx).as_deref(), Some("first"));
        assert!(ws.tab_has_focus(cx, &first));
    }

    #[gpui_kit::test]
    async fn tab_shortcuts_cycle_in_both_directions(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        for title in ["a", "b", "c"] {
            ws.open_tab(cx, title);
        }

        ws.press(cx, "ctrl-tab");
        assert_eq!(ws.active_title(cx).as_deref(), Some("a"));
        ws.press(cx, "ctrl-pagedown");
        assert_eq!(ws.active_title(cx).as_deref(), Some("b"));
        ws.press(cx, "ctrl-pageup");
        assert_eq!(ws.active_title(cx).as_deref(), Some("a"));
        ws.press(cx, "ctrl-shift-tab");
        assert_eq!(ws.active_title(cx).as_deref(), Some("c"));

        // Switching tabs from another area brings focus to the tab shown.
        ws.press(cx, "secondary-1");
        ws.press(cx, "ctrl-tab");
        assert_eq!(ws.active_title(cx).as_deref(), Some("a"));
        assert_eq!(ws.focused(cx), Some(Area::Editor));
    }

    #[gpui_kit::test]
    async fn closing_tabs_keeps_focus_in_the_editor(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        ws.open_tab(cx, "a");
        ws.open_tab(cx, "b");
        let c = ws.open_tab(cx, "c");
        ws.press(cx, "ctrl-pageup");

        ws.press(cx, "secondary-w");
        assert_eq!(ws.titles(cx), ["a", "c"]);
        assert_eq!(ws.active_title(cx).as_deref(), Some("c"));
        assert!(ws.tab_has_focus(cx, &c));

        ws.press(cx, "secondary-w");
        ws.press(cx, "secondary-w");
        assert_eq!(ws.titles(cx), Vec::<String>::new());
        assert_eq!(ws.focused(cx), Some(Area::Editor));
        assert!(ws.read(cx, |_, window, _| {
            window.try_find("workspace-empty-new-connection").is_some()
        }));

        // With no tab open, closing a tab does nothing, and never closes the window.
        ws.press(cx, "secondary-w");
        assert_eq!(cx.windows().len(), 1);
        assert_eq!(ws.focused(cx), Some(Area::Editor));
    }

    #[gpui_kit::test]
    async fn closing_a_tab_from_another_area_leaves_focus_there(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        ws.open_tab(cx, "a");
        ws.open_tab(cx, "b");
        ws.press(cx, "secondary-1");

        ws.press(cx, "secondary-w");
        assert_eq!(ws.titles(cx), ["a"]);
        assert_eq!(ws.focused(cx), Some(Area::Sidebar));

        assert!(!ws.update(cx, |workspace, window, cx| {
            workspace.close_tab(5, window, cx);
            workspace.activate_tab(5, window, cx);
            workspace.focused_area(window, cx) == Some(Area::Editor)
        }));
    }

    #[gpui_kit::test]
    async fn tabs_respond_to_the_mouse(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        let a = ws.open_tab(cx, "a");
        let b = ws.open_tab(cx, "b");

        let close_b = ElementId::NamedInteger("workspace-tab-close".into(), b.entity_id().as_u64());
        cx.update_window(ws.window, |_, window, cx| window.click(close_b, cx))
            .unwrap();
        ws.render(cx);
        assert_eq!(ws.titles(cx), ["a"]);
        assert!(ws.tab_has_focus(cx, &a));

        ws.open_tab(cx, "c");
        ws.press(cx, "secondary-1");
        cx.update_window(ws.window, |_, window, cx| {
            window
                .within("workspace-tabs")
                .click(ElementId::Integer(0), cx)
        })
        .unwrap();
        ws.render(cx);
        assert_eq!(ws.active_title(cx).as_deref(), Some("a"));
        assert!(ws.tab_has_focus(cx, &a));
    }

    #[gpui_kit::test]
    async fn a_renamed_tab_shows_its_new_title(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        let tab = ws.open_tab(cx, "draft");
        tab.update(cx, |tab, cx| {
            tab.title = "renamed".into();
            cx.notify();
        });
        ws.render(cx);
        assert_eq!(ws.titles(cx), ["renamed"]);
        let label = cx
            .update_window(ws.window, |_, window, _| {
                window
                    .within("workspace-tabs")
                    .find(ElementId::Integer(0))
                    .label()
                    .map(String::from)
            })
            .unwrap();
        assert_eq!(label.as_deref(), Some("renamed"));
    }

    #[gpui_kit::test]
    async fn focus_returns_to_the_area_when_the_focused_element_disappears(
        cx: &mut TestAppContext,
    ) {
        let ws = Harness::open(cx).await;
        let tab = ws.open_tab(cx, "a");
        let inner = tab.read_with(cx, |tab, _| tab.inner_focus.clone());
        ws.update(cx, |_, window, cx| inner.focus(window, cx));
        assert!(ws.read(cx, |_, window, _| inner.is_focused(window)));

        tab.update(cx, |tab, cx| {
            tab.show_inner = false;
            cx.notify();
        });
        ws.render(cx);
        ws.render(cx);
        assert_eq!(ws.focused(cx), Some(Area::Editor));
        assert!(ws.tab_has_focus(cx, &tab));
    }

    #[gpui_kit::test]
    async fn dragging_the_gap_between_panes_resizes_them(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        let bounds = |cx: &mut TestAppContext, id: &'static str| {
            ws.read(cx, |_, window, _| window.find(id).bounds())
        };

        // The gap between the sidebar and the editor: no line is drawn in it, and it still takes
        // the pointer.
        let sidebar = bounds(cx, "workspace-sidebar");
        let editor = bounds(cx, "workspace-editor");
        assert!(sidebar.right() < editor.left());
        let from = point((sidebar.right() + editor.left()) / 2., editor.center().y);
        ws.drag(cx, from, from + point(px(60.), px(0.)));
        let wider = scale::SIZE_SIDEBAR + px(60.);
        assert!((ws.sidebar_width(cx) - wider).abs() < px(4.));
        assert!((bounds(cx, "workspace-sidebar").size.width - wider).abs() < px(8.));

        // The gap between the editor and the results panel.
        let editor = bounds(cx, "workspace-editor");
        let results = bounds(cx, "workspace-results");
        assert!(editor.bottom() < results.top());
        let from = point(results.center().x, (editor.bottom() + results.top()) / 2.);
        ws.drag(cx, from, from - point(px(0.), px(50.)));
        let taller = scale::SIZE_RESULTS + px(50.);
        assert!((ws.results_height(cx) - taller).abs() < px(4.));
        assert!((bounds(cx, "workspace-results").size.height - taller).abs() < px(8.));
    }

    #[gpui_kit::test]
    async fn panel_sizes_are_kept_while_panels_are_hidden(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        assert_eq!(
            ws.read(cx, |workspace, _, cx| workspace.sidebar_width(cx)),
            Some(scale::SIZE_SIDEBAR)
        );
        assert_eq!(
            ws.read(cx, |workspace, _, cx| workspace.results_height(cx)),
            Some(scale::SIZE_RESULTS)
        );

        ws.update(cx, |workspace, window, cx| {
            workspace
                .sidebar_split
                .update(cx, |split, cx| split.resize_panel(0, px(320.), window, cx));
            workspace
                .results_split
                .update(cx, |split, cx| split.resize_panel(1, px(200.), window, cx));
        });
        ws.press(cx, "secondary-b");
        ws.press(cx, "secondary-j");
        ws.press(cx, "secondary-b");
        ws.press(cx, "secondary-j");

        assert_eq!(
            ws.read(cx, |workspace, _, cx| workspace.sidebar_width(cx)),
            Some(px(320.))
        );
        assert_eq!(
            ws.read(cx, |workspace, _, cx| workspace.results_height(cx)),
            Some(px(200.))
        );
        let sidebar = ws.read(cx, |_, window, _| window.find("workspace-sidebar").bounds());
        assert!((sidebar.size.width - px(320.)).abs() < px(8.));
    }

    #[gpui_kit::test]
    async fn the_empty_state_buttons_dispatch_their_actions(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        for id in [
            "workspace-empty-new-connection",
            "workspace-sidebar-new-connection",
            "workspace-sidebar-add-connection",
        ] {
            cx.update_window(ws.window, |_, window, cx| window.click(id, cx))
                .unwrap();
            ws.render(cx);
            assert!(
                ws.read(cx, |_, window, _| window
                    .try_find("connection-editor")
                    .is_some()),
                "{id} opens the connection form"
            );
            ws.press(cx, "escape");
            assert!(ws.read(cx, |_, window, _| {
                window.try_find("connection-editor").is_none()
            }));
        }

        assert!(ws.read(cx, |workspace, _, _| workspace.command_palette().is_none()));
        cx.update_window(ws.window, |_, window, cx| {
            window.click("workspace-empty-command-palette", cx)
        })
        .unwrap();
        ws.render(cx);
        assert!(ws.read(cx, |workspace, _, _| workspace.command_palette().is_some()));
    }

    #[gpui_kit::test]
    fn every_workspace_action_has_a_default_binding(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let actions: [&dyn Action; 18] = [
            &FocusSidebar,
            &FocusEditor,
            &FocusResults,
            &FocusNextArea,
            &FocusPreviousArea,
            &NextTab,
            &PreviousTab,
            &CloseTab,
            &ToggleSidebar,
            &ToggleResults,
            &MakeSidebarWider,
            &MakeSidebarNarrower,
            &ResetSidebarWidth,
            &MakeResultsTaller,
            &MakeResultsShorter,
            &ResetResultsHeight,
            &ResizePanels,
            &CloseWindow,
        ];
        cx.update(|cx| {
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            for action in actions {
                assert!(
                    keymap.bindings_for_action(action).next().is_some(),
                    "{} has no binding",
                    action.name()
                );
            }
        });
    }

    impl Harness {
        fn sidebar_width(&self, cx: &mut TestAppContext) -> Pixels {
            self.read(cx, |workspace, _, cx| workspace.sidebar_width(cx))
                .unwrap_or_default()
        }

        fn results_height(&self, cx: &mut TestAppContext) -> Pixels {
            self.read(cx, |workspace, _, cx| workspace.results_height(cx))
                .unwrap_or_default()
        }

        /// The size of the pane `id` along `width` or height, as drawn.
        fn drawn(&self, cx: &mut TestAppContext, id: &'static str, width: bool) -> Pixels {
            self.read(cx, |_, window, _| {
                let size = window.find(id).bounds().size;
                if width { size.width } else { size.height }
            })
        }

        /// Drags the mouse from `from` to `to` with the left button, hovering `from` first.
        fn drag(&self, cx: &mut TestAppContext, from: Point<Pixels>, to: Point<Pixels>) {
            let mut vcx = VisualTestContext::from_window(self.window, cx);
            let none = Modifiers::default();
            vcx.simulate_mouse_move(from, None, none);
            vcx.simulate_mouse_down(from, MouseButton::Left, none);
            vcx.simulate_mouse_move((from + to) / 2., Some(MouseButton::Left), none);
            vcx.simulate_mouse_move(to, Some(MouseButton::Left), none);
            vcx.simulate_mouse_up(to, MouseButton::Left, none);
            self.render(cx);
        }

        /// Presses `keys` `times` times.
        fn press_times(&self, cx: &mut TestAppContext, keys: &str, times: usize) {
            for _ in 0..times {
                self.press(cx, keys);
            }
        }
    }

    /// Whether a drawn pane is `expected` big. Panes are inset by the padding around them.
    fn drawn_close_to(drawn: Pixels, expected: Pixels) -> bool {
        (drawn - expected).abs() < px(8.)
    }

    #[gpui_kit::test]
    async fn the_keyboard_resizes_the_sidebar_within_its_limits(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        let step = scale::SIZE_RESIZE_STEP;

        ws.press(cx, "secondary-alt-r right");
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR + step);
        assert!(drawn_close_to(
            ws.drawn(cx, "workspace-sidebar", true),
            scale::SIZE_SIDEBAR + step
        ));
        ws.press_times(cx, "secondary-alt-r left", 2);
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR - step);

        ws.press_times(cx, "secondary-alt-r left", 10);
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR_MIN);
        assert!(drawn_close_to(
            ws.drawn(cx, "workspace-sidebar", true),
            scale::SIZE_SIDEBAR_MIN
        ));

        ws.press_times(cx, "secondary-alt-r right", 20);
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR_MAX);

        ws.press(cx, "secondary-alt-r b");
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR);
        assert!(drawn_close_to(
            ws.drawn(cx, "workspace-sidebar", true),
            scale::SIZE_SIDEBAR
        ));
        // Resizing never moves focus.
        assert_eq!(ws.focused(cx), Some(Area::Editor));
    }

    #[gpui_kit::test]
    async fn the_keyboard_resizes_the_results_panel_within_its_limits(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        let step = scale::SIZE_RESIZE_STEP;

        ws.press(cx, "secondary-alt-r up");
        assert_eq!(ws.results_height(cx), scale::SIZE_RESULTS + step);
        assert!(drawn_close_to(
            ws.drawn(cx, "workspace-results", false),
            scale::SIZE_RESULTS + step
        ));
        ws.press_times(cx, "secondary-alt-r down", 2);
        assert_eq!(ws.results_height(cx), scale::SIZE_RESULTS - step);

        ws.press_times(cx, "secondary-alt-r down", 10);
        assert_eq!(ws.results_height(cx), scale::SIZE_RESULTS_MIN);

        // Growing stops where the editor reaches its own minimum height, and the editor stays.
        ws.press_times(cx, "secondary-alt-r up", 40);
        let tallest = ws.results_height(cx);
        ws.press(cx, "secondary-alt-r up");
        assert_eq!(ws.results_height(cx), tallest);
        let container = ws.read(cx, |workspace, _, cx| {
            workspace.results_split.read(cx).container_size()
        });
        assert!(tallest > scale::SIZE_RESULTS && tallest < container);
        assert!(ws.drawn(cx, "workspace-editor", false) > px(0.));

        ws.press(cx, "secondary-alt-r j");
        assert_eq!(ws.results_height(cx), scale::SIZE_RESULTS);
        assert!(drawn_close_to(
            ws.drawn(cx, "workspace-results", false),
            scale::SIZE_RESULTS
        ));
    }

    #[gpui_kit::test]
    async fn keyboard_sizes_are_kept_while_panels_are_hidden(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        ws.press_times(cx, "secondary-alt-r right", 3);
        ws.press_times(cx, "secondary-alt-r down", 2);
        let width = scale::SIZE_SIDEBAR + scale::SIZE_RESIZE_STEP * 3.;
        let height = scale::SIZE_RESULTS - scale::SIZE_RESIZE_STEP * 2.;

        for keys in ["secondary-b", "secondary-j", "secondary-b", "secondary-j"] {
            ws.press(cx, keys);
        }

        assert_eq!(ws.sidebar_width(cx), width);
        assert_eq!(ws.results_height(cx), height);
        assert!(drawn_close_to(
            ws.drawn(cx, "workspace-sidebar", true),
            width
        ));
        assert!(drawn_close_to(
            ws.drawn(cx, "workspace-results", false),
            height
        ));
    }

    #[gpui_kit::test]
    async fn resizing_a_hidden_panel_shows_it_at_its_kept_size(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        ws.press(cx, "secondary-alt-r right");
        ws.press(cx, "secondary-b");
        ws.press(cx, "secondary-j");

        ws.press(cx, "secondary-alt-r right");
        ws.press(cx, "secondary-alt-r j");
        ws.read(cx, |workspace, _, _| {
            assert!(workspace.sidebar_visible() && workspace.results_visible());
        });
        assert_eq!(
            ws.sidebar_width(cx),
            scale::SIZE_SIDEBAR + scale::SIZE_RESIZE_STEP
        );
        assert_eq!(ws.results_height(cx), scale::SIZE_RESULTS);

        // Once shown, the next press resizes it.
        ws.press(cx, "secondary-alt-r right");
        assert_eq!(
            ws.sidebar_width(cx),
            scale::SIZE_SIDEBAR + scale::SIZE_RESIZE_STEP * 2.
        );
    }

    #[gpui_kit::test]
    async fn the_editor_takes_what_the_panels_leave(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        let editor = |ws: &Harness, cx: &mut TestAppContext| {
            ws.read(cx, |_, window, _| {
                window.find("workspace-editor").bounds().size
            })
        };
        let before = editor(&ws, cx);
        ws.update(cx, |workspace, window, cx| {
            workspace.resize_panel(Area::Editor, PanelResize::Grow, window, cx)
        });
        assert_eq!(editor(&ws, cx), before);

        ws.press(cx, "secondary-alt-r right");
        ws.press(cx, "secondary-alt-r up");
        let after = editor(&ws, cx);
        let step = scale::SIZE_RESIZE_STEP;
        assert!(drawn_close_to(after.width, before.width - step));
        assert!(drawn_close_to(after.height, before.height - step));
    }

    #[gpui_kit::test]
    fn no_two_default_bindings_conflict(cx: &mut TestAppContext) {
        cx.update(crate::init);
        // Two bindings conflict when one's keys are the other's, or start them: then one can
        // never run, or waits for a key that may never come.
        let overlaps = |a: &KeyBinding, b: &KeyBinding| {
            let len = a.keystrokes().len().min(b.keystrokes().len());
            a.keystrokes()[..len] == b.keystrokes()[..len]
        };
        let resize: [&dyn Action; 7] = [
            &MakeSidebarWider,
            &MakeSidebarNarrower,
            &ResetSidebarWidth,
            &MakeResultsTaller,
            &MakeResultsShorter,
            &ResetResultsHeight,
            &ResizePanels,
        ];
        cx.update(|cx| {
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            let bindings: Vec<&KeyBinding> = keymap.bindings().collect();
            let in_main_window = |binding: &KeyBinding| {
                binding
                    .predicate()
                    .is_none_or(|predicate| predicate.to_string() == KEY_CONTEXT)
            };
            let is_resize = |binding: &KeyBinding| {
                resize
                    .iter()
                    .any(|action| binding.action().partial_eq(*action))
            };
            for (i, a) in bindings.iter().enumerate() {
                for b in &bindings[i + 1..] {
                    // Workspace and global bindings apply everywhere in the main window. The
                    // resize chords must not overlap a binding in any context either, such as
                    // text editing.
                    let checked =
                        (in_main_window(a) && in_main_window(b)) || is_resize(a) || is_resize(b);
                    assert!(
                        !(checked && overlaps(a, b)),
                        "{} and {} share keys",
                        a.action().name(),
                        b.action().name()
                    );
                }
            }
        });
    }

    /// A tab holding gpui-kit's code editor, which the SQL editor builds on.
    struct EditorTab {
        state: Entity<gpui_kit::component::input::EditorState>,
    }

    impl Render for EditorTab {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            gpui_kit::component::input::Editor::new(&self.state)
        }
    }

    impl Focusable for EditorTab {
        fn focus_handle(&self, cx: &App) -> FocusHandle {
            self.state.focus_handle(cx)
        }
    }

    impl TabItem for EditorTab {
        fn tab_title(&self, _: &App) -> SharedString {
            "query".into()
        }
    }

    #[gpui_kit::test]
    async fn the_resize_chords_work_while_typing_in_an_editor(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        let state = ws.update(cx, |_, window, cx| {
            cx.new(|cx| gpui_kit::component::input::EditorState::new(window, cx))
        });
        let tab = cx.new(|_| EditorTab {
            state: state.clone(),
        });
        ws.update(cx, |workspace, window, cx| {
            workspace.open_tab(tab, window, cx)
        });
        ws.press(cx, "s e l e c t");

        ws.press(cx, "secondary-alt-r right");
        ws.press(cx, "secondary-alt-r up");
        assert_eq!(
            ws.sidebar_width(cx),
            scale::SIZE_SIDEBAR + scale::SIZE_RESIZE_STEP
        );
        assert_eq!(
            ws.results_height(cx),
            scale::SIZE_RESULTS + scale::SIZE_RESIZE_STEP
        );

        // The chords typed nothing, and once resize mode is over, plain arrows edit text again
        // without resizing.
        ws.press(cx, "escape");
        ws.press(cx, "left x");
        let text = state.read_with(cx, |state, _| state.value().to_string());
        assert_eq!(text, "selecxt");
        assert_eq!(
            ws.sidebar_width(cx),
            scale::SIZE_SIDEBAR + scale::SIZE_RESIZE_STEP
        );
        assert_eq!(ws.focused(cx), Some(Area::Editor));
    }

    impl Harness {
        /// Opens another main window in an app that [`Harness::open`] already set up.
        async fn open_another(cx: &mut TestAppContext) -> Self {
            let (window, workspace) = cx.update(crate::open_main_window).await.unwrap();
            let harness = Self { window, workspace };
            harness.render(cx);
            harness
        }

        fn resize_mode(&self, cx: &mut TestAppContext) -> bool {
            self.read(cx, |workspace, _, _| workspace.resize_mode_active())
        }

        fn resize_hint_shown(&self, cx: &mut TestAppContext) -> bool {
            self.read(cx, |_, window, _| {
                window.try_find("workspace-resize-hint").is_some()
            })
        }

        /// Holds `key` down: one press, then `repeats` key repeats from the platform.
        fn hold(&self, cx: &mut TestAppContext, key: &'static str, repeats: usize) {
            self.press(cx, key);
            let keystroke = Keystroke::parse(key).unwrap();
            for _ in 0..repeats {
                let event = gpui_kit::PlatformInput::KeyDown(gpui_kit::KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: true,
                    prefer_character_input: false,
                });
                cx.update_window(self.window, |_, window, cx| {
                    window.dispatch_event(event, cx)
                })
                .unwrap();
                self.render(cx);
            }
        }

        /// Lets `duration` pass on the test clock.
        fn wait(&self, cx: &mut TestAppContext, duration: std::time::Duration) {
            cx.executor().advance_clock(duration);
            self.render(cx);
        }

        /// Opens gpui-kit's code editor in a tab and types `text` into it.
        fn open_editor(
            &self,
            cx: &mut TestAppContext,
            text: &str,
        ) -> Entity<gpui_kit::component::input::EditorState> {
            let state = self.update(cx, |_, window, cx| {
                cx.new(|cx| gpui_kit::component::input::EditorState::new(window, cx))
            });
            let tab = cx.new(|_| EditorTab {
                state: state.clone(),
            });
            self.update(cx, |workspace, window, cx| {
                workspace.open_tab(tab, window, cx)
            });
            self.press(cx, text);
            state
        }
    }

    fn editor_text(
        state: &Entity<gpui_kit::component::input::EditorState>,
        cx: &mut TestAppContext,
    ) -> String {
        state.read_with(cx, |state, _| state.value().to_string())
    }

    #[gpui_kit::test]
    async fn arrows_keep_resizing_after_a_resize_chord(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        let step = scale::SIZE_RESIZE_STEP;
        assert!(!ws.resize_mode(cx));

        ws.press(cx, "secondary-alt-r right");
        assert!(ws.resize_mode(cx));
        ws.press(cx, "right right");
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR + step * 3.);
        ws.press(cx, "left");
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR + step * 2.);
        assert!(drawn_close_to(
            ws.drawn(cx, "workspace-sidebar", true),
            scale::SIZE_SIDEBAR + step * 2.
        ));

        // The arrows reach both dividers, whichever chord started the mode.
        ws.press(cx, "up up down");
        assert_eq!(ws.results_height(cx), scale::SIZE_RESULTS + step);
        assert!(drawn_close_to(
            ws.drawn(cx, "workspace-results", false),
            scale::SIZE_RESULTS + step
        ));
        assert!(ws.resize_mode(cx));
        assert_eq!(ws.focused(cx), Some(Area::Editor));
    }

    #[gpui_kit::test]
    async fn holding_an_arrow_keeps_resizing_within_the_limits(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;

        // Holding the chord's arrow: the first press runs the chord, the repeats resize.
        ws.press(cx, "secondary-alt-r");
        ws.hold(cx, "right", 3);
        assert_eq!(
            ws.sidebar_width(cx),
            scale::SIZE_SIDEBAR + scale::SIZE_RESIZE_STEP * 4.
        );
        ws.hold(cx, "right", 20);
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR_MAX);
        ws.hold(cx, "left", 30);
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR_MIN);
        assert!(drawn_close_to(
            ws.drawn(cx, "workspace-sidebar", true),
            scale::SIZE_SIDEBAR_MIN
        ));

        ws.hold(cx, "down", 30);
        assert_eq!(ws.results_height(cx), scale::SIZE_RESULTS_MIN);
        assert!(ws.resize_mode(cx));
    }

    #[gpui_kit::test]
    async fn a_hint_is_shown_while_resize_mode_is_on(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        assert!(!ws.resize_hint_shown(cx));

        ws.press(cx, "secondary-alt-r up");
        ws.read(cx, |_, window, _| {
            let hint = window.find("workspace-resize-hint");
            assert_eq!(hint.role(), Some(Role::Status));
            assert_eq!(hint.label(), Some("Resizing panels"));
            assert!(hint.visible());
            // Centered in the lower half of the window, over the results panel.
            let viewport = window.viewport_size();
            let center = hint.bounds().center();
            assert!((center.x - viewport.width / 2.).abs() < px(8.));
            assert!(center.y > viewport.height / 2. && center.y < viewport.height);
        });

        ws.press(cx, "escape");
        assert!(!ws.resize_hint_shown(cx));
    }

    #[gpui_kit::test]
    async fn escape_and_enter_end_resize_mode_and_reach_nothing_else(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        let state = ws.open_editor(cx, "s e l e c t");
        let wider = scale::SIZE_SIDEBAR + scale::SIZE_RESIZE_STEP;

        ws.press(cx, "secondary-alt-r right");
        ws.press(cx, "escape");
        assert!(!ws.resize_mode(cx));
        assert!(!ws.resize_hint_shown(cx));
        // After the mode, arrows move the cursor again and resize nothing.
        ws.press(cx, "left x");
        assert_eq!(editor_text(&state, cx), "selecxt");
        assert_eq!(ws.sidebar_width(cx), wider);

        ws.press(cx, "secondary-alt-r up");
        ws.press(cx, "enter");
        assert!(!ws.resize_mode(cx));
        // Enter ended the mode without adding a line, and typing goes on where it was.
        ws.press(cx, "y");
        assert_eq!(editor_text(&state, cx), "selecxyt");
        assert_eq!(ws.focused(cx), Some(Area::Editor));
    }

    #[gpui_kit::test]
    async fn any_other_key_ends_resize_mode_and_does_what_it_did_before(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        let state = ws.open_editor(cx, "s e l e c t");
        let step = scale::SIZE_RESIZE_STEP;

        // A typed key ends the mode and is typed.
        ws.press(cx, "secondary-alt-r right");
        ws.press(cx, "x");
        assert!(!ws.resize_mode(cx));
        assert_eq!(editor_text(&state, cx), "selectx");
        ws.press(cx, "left y");
        assert_eq!(editor_text(&state, cx), "selectyx");
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR + step);

        // An arrow with a modifier is not a resize key: it ends the mode and edits text.
        ws.press(cx, "secondary-alt-r right");
        ws.press(cx, "shift-left");
        assert!(!ws.resize_mode(cx));
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR + step * 2.);
        ws.press(cx, "z");
        assert_eq!(editor_text(&state, cx), "selectzx");

        // A shortcut ends the mode and runs; a resize chord starts the mode again.
        ws.press(cx, "secondary-alt-r right");
        ws.press(cx, "secondary-alt-r b");
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR);
        assert!(ws.resize_mode(cx));
        ws.press(cx, "secondary-b");
        assert!(!ws.resize_mode(cx));
        assert!(!ws.read(cx, |workspace, _, _| workspace.sidebar_visible()));
        ws.press(cx, "right");
        assert_eq!(editor_text(&state, cx), "selectzx");
        assert!(!ws.read(cx, |workspace, _, _| workspace.sidebar_visible()));
    }

    #[gpui_kit::test]
    async fn resize_mode_ends_after_the_idle_timeout(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        let state = ws.open_editor(cx, "s e l e c t");
        let almost = RESIZE_MODE_TIMEOUT - std::time::Duration::from_millis(100);
        let step = scale::SIZE_RESIZE_STEP;

        ws.press(cx, "secondary-alt-r right");
        ws.wait(cx, almost);
        assert!(ws.resize_mode(cx));
        // Each resize starts the wait again.
        ws.press(cx, "right");
        ws.wait(cx, almost);
        assert!(ws.resize_mode(cx));
        assert!(ws.resize_hint_shown(cx));

        ws.wait(cx, std::time::Duration::from_millis(200));
        assert!(!ws.resize_mode(cx));
        assert!(!ws.resize_hint_shown(cx));
        ws.press(cx, "left x");
        assert_eq!(editor_text(&state, cx), "selecxt");
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR + step * 2.);
    }

    #[gpui_kit::test]
    async fn resize_mode_starts_from_its_actions(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        let dispatch = |ws: &Harness, cx: &mut TestAppContext, action: Box<dyn Action>| {
            ws.update(cx, |_, window, cx| window.dispatch_action(action, cx));
        };

        // `ResizePanels` starts the mode without resizing anything.
        ws.press(cx, "secondary-alt-r r");
        assert!(ws.resize_mode(cx));
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR);
        assert_eq!(ws.results_height(cx), scale::SIZE_RESULTS);
        ws.press(cx, "right escape");
        assert_eq!(
            ws.sidebar_width(cx),
            scale::SIZE_SIDEBAR + scale::SIZE_RESIZE_STEP
        );

        dispatch(&ws, cx, Box::new(ResizePanels));
        assert!(ws.resize_mode(cx));
        ws.press(cx, "escape");

        dispatch(&ws, cx, Box::new(MakeResultsTaller));
        assert!(ws.resize_mode(cx));
        ws.press(cx, "up");
        assert_eq!(
            ws.results_height(cx),
            scale::SIZE_RESULTS + scale::SIZE_RESIZE_STEP * 2.
        );
    }

    impl Harness {
        fn palette_open(&self, cx: &mut TestAppContext) -> bool {
            use gpui_kit::component::WindowExt as _;
            let workspace = self.workspace.clone();
            cx.update_window(self.window, |_, window, cx| {
                window.has_active_dialog(cx) && workspace.read(cx).command_palette().is_some()
            })
            .unwrap()
        }
    }

    #[gpui_kit::test]
    async fn the_command_palette_starts_resize_mode(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        ws.press(cx, "secondary-shift-p");
        ws.render(cx);
        assert!(ws.palette_open(cx));
        cx.simulate_input(ws.window, "resize the panels");
        ws.render(cx);
        ws.press(cx, "enter");
        ws.render(cx);

        assert!(!ws.palette_open(cx));
        assert!(ws.resize_mode(cx));
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR);
        ws.press(cx, "right");
        assert_eq!(
            ws.sidebar_width(cx),
            scale::SIZE_SIDEBAR + scale::SIZE_RESIZE_STEP
        );
    }

    #[gpui_kit::test]
    async fn opening_the_command_palette_ends_resize_mode(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        ws.press(cx, "secondary-alt-r r");
        assert!(ws.resize_mode(cx));

        // Opened with the mouse, so no other key has ended the mode: the palette ends it, and
        // the arrows move through its list instead of resizing behind it.
        cx.update_window(ws.window, |_, window, cx| {
            window.click("workspace-empty-command-palette", cx)
        })
        .unwrap();
        ws.render(cx);
        ws.render(cx);
        assert!(ws.palette_open(cx));
        assert!(!ws.resize_mode(cx));
        assert!(!ws.resize_hint_shown(cx));
        ws.press(cx, "down right up");
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR);
        assert_eq!(ws.results_height(cx), scale::SIZE_RESULTS);
        assert!(ws.palette_open(cx));
    }

    #[gpui_kit::test]
    async fn resize_mode_starts_when_a_chord_shows_a_hidden_panel(cx: &mut TestAppContext) {
        let ws = Harness::open(cx).await;
        ws.press(cx, "secondary-b");

        ws.press(cx, "secondary-alt-r left");
        assert!(ws.read(cx, |workspace, _, _| workspace.sidebar_visible()));
        assert!(ws.resize_mode(cx));
        assert_eq!(ws.sidebar_width(cx), scale::SIZE_SIDEBAR);
        ws.press(cx, "left");
        assert_eq!(
            ws.sidebar_width(cx),
            scale::SIZE_SIDEBAR - scale::SIZE_RESIZE_STEP
        );
    }

    #[gpui_kit::test]
    async fn resize_mode_belongs_to_one_window(cx: &mut TestAppContext) {
        let first = Harness::open(cx).await;
        let second = Harness::open_another(cx).await;

        first.press(cx, "secondary-alt-r right");
        second.press(cx, "right");
        assert!(first.resize_mode(cx));
        assert!(!second.resize_mode(cx));
        assert_eq!(second.sidebar_width(cx), scale::SIZE_SIDEBAR);
        assert_eq!(
            first.sidebar_width(cx),
            scale::SIZE_SIDEBAR + scale::SIZE_RESIZE_STEP
        );

        // Closing a window leaves the other one's resize mode working.
        cx.simulate_keystrokes(second.window, "secondary-shift-w");
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        first.press(cx, "right");
        assert_eq!(
            first.sidebar_width(cx),
            scale::SIZE_SIDEBAR + scale::SIZE_RESIZE_STEP * 2.
        );
    }
}
