//! The product tour: a few steps, each pointing at one area of the window with a short
//! explanation and the shortcuts that work there.
//!
//! The tour never blocks the window. Its callout floats next to the area it points at and takes
//! keyboard focus, so Next, Back and Escape work at once, but every other area stays usable:
//! focus can move away and come back ([`StartProductTour`] while the tour runs moves focus back
//! to it). When the tour ends, focus returns to where it was when it started.
//!
//! [`ProductTour`] holds the tour's state: the current step, where focus goes back to, and where
//! its callout goes when the step's area is hidden. The workspace owns it and draws it.
//! Whether the tour was finished or dismissed is kept in the state file
//! ([`crate::app_state`]); until it is, the empty editor area offers the tour.
//!
//! The tour never connects to a database, runs SQL or sends anything over the network.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Action, App, ElementId, FocusHandle, FontWeight, Global, IntoElement, KeyContext, Keystroke,
    Role, SharedString, TestSupportExt as _, Window, actions, div, prelude::*,
};
use sextant_store::state::TourStatus;

use crate::commands::{self, CommandSpec};
use crate::t;
use crate::theme::{ActiveTokens as _, scale};
use crate::workspace::{self, Area};

/// The key context of the tour's callout. Its bindings apply while it has focus.
pub const KEY_CONTEXT: &str = "ProductTour";

actions!(
    tour,
    [
        /// Start the product tour, which shows the main areas of the window and their
        /// shortcuts. While the tour runs, move focus back to it.
        StartProductTour,
        /// Go to the next step of the product tour. On the last step, finish the tour.
        NextTourStep,
        /// Go back to the previous step of the product tour.
        PreviousTourStep,
        /// End the product tour, skipping the steps that are left.
        EndProductTour,
    ]
);

/// Registers the tour's commands and their default shortcuts. Called by [`crate::init`].
///
/// Next, Back and Skip use plain keys: they are bound only in the callout, which has no text to
/// edit, so they can't take a key from anywhere else.
pub(crate) fn init(cx: &mut App) {
    commands::register(
        cx,
        [
            CommandSpec::new(StartProductTour, |cx| t!(cx, "command-start-product-tour"))
                .context(workspace::KEY_CONTEXT),
            CommandSpec::new(NextTourStep, |cx| t!(cx, "command-next-tour-step"))
                .context(KEY_CONTEXT)
                .default_keys(&["right", "enter"]),
            CommandSpec::new(PreviousTourStep, |cx| t!(cx, "command-previous-tour-step"))
                .context(KEY_CONTEXT)
                .default_keys(&["left"]),
            CommandSpec::new(EndProductTour, |cx| t!(cx, "command-end-product-tour"))
                .context(KEY_CONTEXT)
                .default_keys(&["escape"]),
        ],
    );
}

/// What a step points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Anchor {
    /// One of the workspace's areas.
    Area(Area),
    /// The status bar at the bottom of the window.
    StatusBar,
    /// No one place, such as the command palette, which opens over the window: the callout
    /// shows at the top of the window.
    Window,
}

/// One step of the tour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Step {
    /// The connections in the sidebar, and creating one.
    Connections,
    /// A connection's environment, read-only mode and color, shown in the status bar.
    Safety,
    /// The SQL editor, and running a statement, a selection or the whole script.
    Editor,
    /// The results grid: streaming, copying and editing rows.
    Results,
    /// Auto-commit, open transactions and cancelling a running query.
    Transactions,
    /// The command palette, which lists every command and its shortcut.
    CommandPalette,
    /// The query history and saved queries.
    Queries,
}

impl Step {
    /// Every step, in the order the tour shows them.
    pub const ALL: [Step; 7] = [
        Step::Connections,
        Step::Safety,
        Step::Editor,
        Step::Results,
        Step::Transactions,
        Step::CommandPalette,
        Step::Queries,
    ];

    /// What the step points at.
    pub fn anchor(self) -> Anchor {
        match self {
            Step::Connections => Anchor::Area(Area::Sidebar),
            Step::Safety | Step::Transactions => Anchor::StatusBar,
            Step::Editor => Anchor::Area(Area::Editor),
            Step::Results => Anchor::Area(Area::Results),
            Step::CommandPalette | Step::Queries => Anchor::Window,
        }
    }

    /// The step's heading.
    pub fn title(self, cx: &App) -> SharedString {
        match self {
            Step::Connections => t!(cx, "tour-connections-title"),
            Step::Safety => t!(cx, "tour-safety-title"),
            Step::Editor => t!(cx, "tour-editor-title"),
            Step::Results => t!(cx, "tour-results-title"),
            Step::Transactions => t!(cx, "tour-transactions-title"),
            Step::CommandPalette => t!(cx, "tour-palette-title"),
            Step::Queries => t!(cx, "tour-queries-title"),
        }
    }

    /// The step's explanation.
    pub fn body(self, cx: &App) -> SharedString {
        match self {
            Step::Connections => t!(cx, "tour-connections-body"),
            Step::Safety => t!(cx, "tour-safety-body"),
            Step::Editor => t!(cx, "tour-editor-body"),
            Step::Results => t!(cx, "tour-results-body"),
            Step::Transactions => t!(cx, "tour-transactions-body"),
            Step::CommandPalette => t!(cx, "tour-palette-body"),
            Step::Queries => t!(cx, "tour-queries-body"),
        }
    }

    /// The commands whose shortcuts the step shows, most important first.
    pub fn commands(self) -> Vec<Box<dyn Action>> {
        use crate::connections::EditConnection;
        use crate::keymap::OpenKeyboardShortcuts;
        use crate::queries::{SaveQuery, SearchQueries, ShowQueryHistory, ShowSavedQueries};
        use crate::results::{CopyWithHeaders, EditCell};
        use crate::sql_editor::{CancelRun, NewSqlEditor, RunScript, RunStatement};
        use crate::transactions::{Commit, Rollback, ToggleAutoCommit};
        use crate::workspace::{
            FocusResults, FocusSidebar, NewConnection, OpenCommandPalette, ToggleSidebar,
        };
        match self {
            Step::Connections => vec![
                Box::new(NewConnection),
                Box::new(FocusSidebar),
                Box::new(ToggleSidebar),
            ],
            Step::Safety => vec![Box::new(EditConnection)],
            Step::Editor => vec![
                Box::new(NewSqlEditor),
                Box::new(RunStatement),
                Box::new(RunScript),
            ],
            Step::Results => vec![
                Box::new(FocusResults),
                Box::new(CopyWithHeaders),
                Box::new(EditCell),
            ],
            Step::Transactions => vec![
                Box::new(ToggleAutoCommit),
                Box::new(Commit),
                Box::new(Rollback),
                Box::new(CancelRun),
            ],
            Step::CommandPalette => vec![
                Box::new(OpenCommandPalette),
                Box::new(OpenKeyboardShortcuts),
            ],
            Step::Queries => vec![
                Box::new(ShowQueryHistory),
                Box::new(SearchQueries),
                Box::new(ShowSavedQueries),
                Box::new(SaveQuery),
            ],
        }
    }
}

/// How a tour ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    /// The user went past the last step.
    Finished,
    /// The user skipped the steps that were left.
    Dismissed,
}

/// A running tour: which step it shows, the focus handle of its callout, and where focus goes
/// back to when it ends.
pub struct ProductTour {
    index: usize,
    focus_handle: FocusHandle,
    return_focus: Option<FocusHandle>,
}

impl ProductTour {
    /// A tour on its first step. Its callout takes focus through `focus_handle`; when it ends,
    /// focus goes back to `return_focus`.
    pub fn new(focus_handle: FocusHandle, return_focus: Option<FocusHandle>) -> Self {
        Self {
            index: 0,
            focus_handle,
            return_focus,
        }
    }

    /// The step shown.
    pub fn step(&self) -> Step {
        Step::ALL[self.index]
    }

    /// The position of the step shown, from 1.
    pub fn number(&self) -> usize {
        self.index + 1
    }

    /// Whether the first step is shown: there is nothing to go back to.
    pub fn is_first(&self) -> bool {
        self.index == 0
    }

    /// Whether the last step is shown: going on finishes the tour.
    pub fn is_last(&self) -> bool {
        self.index + 1 == Step::ALL.len()
    }

    /// Goes on to the next step. On the last step, the tour is finished: returns
    /// [`Ending::Finished`] and stays where it is.
    pub fn advance(&mut self) -> Option<Ending> {
        if self.is_last() {
            return Some(Ending::Finished);
        }
        self.index += 1;
        None
    }

    /// Goes back to the previous step. Returns whether there was one.
    pub fn back(&mut self) -> bool {
        if self.is_first() {
            return false;
        }
        self.index -= 1;
        true
    }

    /// Makes focus go back to `focus` when the tour ends: where it was when the user came back
    /// to a running tour.
    pub fn return_to(&mut self, focus: Option<FocusHandle>) {
        self.return_focus = focus;
    }

    /// The focus handle of the callout.
    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    /// Where focus goes back to when the tour ends: what had focus when it started.
    pub fn return_focus(&self) -> Option<&FocusHandle> {
        self.return_focus.as_ref()
    }

    /// Where the callout shows: next to the step's anchor while `is_shown` says it is drawn,
    /// otherwise at the top of the window, so a hidden area never hides the tour.
    pub fn placement(&self, is_shown: impl Fn(Anchor) -> bool) -> Anchor {
        let anchor = self.step().anchor();
        if is_shown(anchor) {
            anchor
        } else {
            Anchor::Window
        }
    }
}

/// Whether the tour was finished or dismissed, as far as this run knows.
#[derive(Default)]
struct TourMemory {
    status: TourStatus,
}

impl Global for TourMemory {}

/// Whether the tour was finished or dismissed, in this run or an earlier one.
pub fn status(cx: &App) -> TourStatus {
    cx.try_global::<TourMemory>()
        .map_or(TourStatus::NotSeen, |memory| memory.status)
}

/// Whether the empty editor area offers the tour: until it is finished or dismissed, once the
/// state file says it wasn't in an earlier run.
pub fn is_offered(cx: &App) -> bool {
    !status(cx).is_seen() && crate::app_state::is_known(cx)
}

/// Records how the tour ended, so it isn't offered again, and saves it in the background.
pub(crate) fn remember(ending: Ending, cx: &mut App) {
    cx.default_global::<TourMemory>().status = match ending {
        Ending::Finished => TourStatus::Finished,
        Ending::Dismissed => TourStatus::Dismissed,
    };
    crate::app_state::save(cx);
}

/// Takes in what the state file remembers about the tour. A tour ended in this run before the
/// file was read wins; returns whether it differs from the file's, so the file needs saving.
pub(crate) fn restore(stored: TourStatus, cx: &mut App) -> bool {
    let memory = cx.default_global::<TourMemory>();
    if memory.status.is_seen() {
        return memory.status != stored;
    }
    memory.status = stored;
    false
}

/// The keys that run `action` now, in the key context its command applies in: the user's own
/// shortcut when they changed it. `None` when it has none.
pub fn shortcut(action: &dyn Action, window: &Window, cx: &App) -> Option<Vec<Keystroke>> {
    let context = commands::find(cx, action.name())
        .and_then(CommandSpec::key_context)
        .and_then(|context| KeyContext::parse(context).ok());
    let binding = match context {
        Some(context) => window.highest_precedence_binding_for_action_in_context(action, context),
        None => window.highest_precedence_binding_for_action(action),
    }?;
    Some(
        binding
            .keystrokes()
            .iter()
            .map(|stroke| Keystroke {
                modifiers: *stroke.modifiers(),
                key: stroke.key().into(),
                key_char: None,
            })
            .collect(),
    )
}

/// The keys of `action` as key caps, with the keys as their accessible name. Nothing when the
/// action has no shortcut.
fn keys(
    id: ElementId,
    action: &dyn Action,
    window: &Window,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    let strokes = shortcut(action, window, cx)?;
    let spoken = strokes
        .iter()
        .map(Kbd::format)
        .collect::<Vec<_>>()
        .join(" ");
    Some(
        h_flex()
            .id(id)
            .role(Role::Group)
            .aria_label(spoken)
            .test_support()
            .flex_none()
            .gap(scale::SPACE_XS)
            .children(strokes.into_iter().map(Kbd::new)),
    )
}

/// The callout of `tour`: the step's heading and explanation, the shortcuts of its commands, and
/// Skip, Back and Next with their own shortcuts. The buttons run the tour's actions from the
/// callout, as its keys would.
pub(crate) fn callout(tour: &ProductTour, window: &Window, cx: &App) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    let step = tour.step();
    let title = step.title(cx);
    let rows = step.commands().into_iter().map(|action| {
        let label = commands::find(cx, action.name()).map_or_else(
            || SharedString::from(action.name()),
            |command| command.label(cx),
        );
        let keys = keys(
            ElementId::Name(format!("tour-shortcut-{}", action.name()).into()),
            action.as_ref(),
            window,
            cx,
        );
        h_flex()
            .gap(scale::SPACE_SM)
            .justify_between()
            .child(div().flex_1().truncate().child(label))
            .children(keys)
    });
    let control = |id: &'static str, label: SharedString, action: Box<dyn Action>| {
        let handle = tour.focus_handle.clone();
        let keys = keys(
            ElementId::Name(format!("{id}-keys").into()),
            action.as_ref(),
            window,
            cx,
        );
        let button = Button::new(id)
            .label(label)
            .small()
            .tab_stop(false)
            .on_click(move |_, window, cx| handle.dispatch_action(action.as_ref(), window, cx));
        (button, keys)
    };
    let (skip, skip_keys) = control("tour-skip", t!(cx, "tour-skip"), Box::new(EndProductTour));
    let (back, back_keys) = control("tour-back", t!(cx, "tour-back"), Box::new(PreviousTourStep));
    let next_label = if tour.is_last() {
        t!(cx, "tour-done")
    } else {
        t!(cx, "tour-next")
    };
    let (next, next_keys) = control("tour-next", next_label, Box::new(NextTourStep));
    v_flex()
        .id("tour-callout")
        .test_support()
        .role(Role::Dialog)
        .aria_label(title.clone())
        .key_context(KEY_CONTEXT)
        .track_focus(&tour.focus_handle)
        .occlude()
        .w(scale::SIZE_TOUR_CALLOUT)
        .gap(scale::SPACE_SM)
        .p(scale::SPACE_MD)
        .rounded(scale::RADIUS_MD)
        .border(scale::SIZE_FOCUS_RING)
        .border_color(tokens.accent)
        .bg(tokens.surface_popover)
        .shadow_lg()
        .text_color(tokens.text_primary)
        .text_size(scale::TEXT_UI)
        .child(
            h_flex()
                .gap(scale::SPACE_SM)
                .justify_between()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(
                    div()
                        .id("tour-progress")
                        .test_support()
                        .flex_none()
                        .text_color(tokens.text_muted)
                        .child(t!(
                            cx,
                            "tour-progress",
                            step = tour.number(),
                            count = Step::ALL.len()
                        )),
                ),
        )
        .child(
            div()
                .id("tour-body")
                .test_support()
                .text_color(tokens.text_muted)
                .child(step.body(cx)),
        )
        .child(v_flex().gap(scale::SPACE_XS).children(rows))
        .child(
            h_flex()
                .pt(scale::SPACE_XS)
                .gap(scale::SPACE_SM)
                .child(
                    h_flex()
                        .gap(scale::SPACE_XS)
                        .child(skip.ghost())
                        .children(skip_keys),
                )
                .child(div().flex_1())
                .child(
                    h_flex()
                        .gap(scale::SPACE_XS)
                        .children(back_keys)
                        .child(back.disabled(tour.is_first())),
                )
                .child(
                    h_flex()
                        .gap(scale::SPACE_XS)
                        .child(next.primary())
                        .children(next_keys),
                ),
        )
}

#[cfg(test)]
mod tests;
