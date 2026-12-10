//! Closing the window and quitting, after asking about what they would lose.
//!
//! The questions come one at a time, each once, in this order:
//!
//! 1. editors with unsaved changes;
//! 2. rows of the results with changes that were not applied;
//! 3. open transactions ([`Workspace::request_close_window`] when closing the window,
//!    [`crate::confirm_quit`] when quitting).
//!
//! A question is skipped when there is nothing to lose. Canceling any of them stops there and
//! keeps everything; agreeing goes on to the next one, and the last one closes.

use gpui_kit::{
    AnyWindowHandle, App, Context, Entity, PromptButton, PromptLevel, WeakEntity, Window,
};

use super::{Area, Workspace, of_window};

/// What the user is about to do that loses what was not saved or applied: it names the answer
/// that does it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Discarding {
    /// Close the window.
    CloseWindow,
    /// Quit the application.
    Quit,
}

/// A step of the closing chain, run once the user agreed to the questions before it.
type Then = Box<dyn FnOnce(&mut Window, &mut App)>;

impl Workspace {
    /// Closes the window, asking first about unsaved editors, row changes not applied and open
    /// transactions, one question at a time. Canceling any question keeps the window.
    pub fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Deferred: the questions update the workspace, which is being updated now.
        let this = cx.weak_entity();
        window.defer(cx, move |window, cx| close_after_asking(this, window, cx));
    }

    /// How many rows of the results panel have changes that were not applied.
    pub fn staged_changes(&self, cx: &App) -> usize {
        self.results.read(cx).staged_changes(cx)
    }

    /// Whether closing the window would lose anything, and so would ask first.
    fn closing_would_lose_anything(&self, cx: &App) -> bool {
        self.dirty_tab_count(cx) > 0
            || self.staged_changes(cx) > 0
            || self.open_transaction(cx).is_some()
    }

    /// Shows the results panel with focus in it, and opens the review of the first result
    /// whose rows have changes that were not applied.
    pub(super) fn review_staged_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_area(Area::Results, window, cx);
        self.results
            .update(cx, |panel, cx| panel.review_staged_changes(window, cx));
    }
}

/// What the window's close button does: returns whether the window may close at once. If
/// closing would lose something, it asks instead, like [`Workspace::close_window`], and the
/// answer closes the window. While the window is asking a question, it does nothing: that
/// question is answered first.
pub(super) fn should_close(
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    if crate::prompts::is_asking(window, cx) {
        return false;
    }
    let asks = workspace
        .read_with(cx, |workspace, cx| {
            workspace.closing_would_lose_anything(cx)
        })
        .unwrap_or(false);
    if asks {
        close_after_asking(workspace.clone(), window, cx);
    }
    !asks
}

/// Asks the closing questions for `workspace`'s window, then closes it.
fn close_after_asking(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut App) {
    let Some(unsaved) = workspace
        .read_with(cx, |workspace, cx| workspace.dirty_tab_count(cx))
        .ok()
    else {
        return;
    };
    ask_unsaved(
        unsaved,
        Discarding::CloseWindow,
        window,
        cx,
        Box::new(move |window, cx| {
            let Some(staged) = workspace
                .read_with(cx, |workspace, cx| workspace.staged_changes(cx))
                .ok()
            else {
                return;
            };
            let closing = workspace.clone();
            ask_staged(
                &workspace,
                staged,
                Discarding::CloseWindow,
                window,
                cx,
                Box::new(move |window, cx| {
                    let close = closing
                        .update(cx, |workspace, cx| {
                            workspace.request_close_window(window, cx)
                        })
                        .unwrap_or(true);
                    if close {
                        window.remove_window();
                    }
                }),
            );
        }),
    );
}

/// Asks the first two questions before quitting, for every main window, then calls `quit`:
/// [`crate::confirm_quit`] goes on with open transactions. Each question shows once, in the
/// first window it concerns, and counts what every window would lose.
pub(crate) fn quit_after_asking(cx: &mut App, quit: impl FnOnce(&mut App) + 'static) {
    let windows = main_windows(cx);
    let counts: Vec<_> = windows
        .iter()
        .map(|(handle, workspace)| (*handle, workspace.read(cx).dirty_tab_count(cx)))
        .collect();
    let then: Box<dyn FnOnce(&mut App)> = Box::new(move |cx| ask_staged_before_quitting(cx, quit));
    ask_in_first_window(counts, cx, then, |unsaved, _, window, cx, then| {
        ask_unsaved(unsaved, Discarding::Quit, window, cx, then);
    });
}

/// The second question before quitting: row changes not applied, in any window.
fn ask_staged_before_quitting(cx: &mut App, quit: impl FnOnce(&mut App) + 'static) {
    let windows = main_windows(cx);
    let counts: Vec<_> = windows
        .iter()
        .map(|(handle, workspace)| (*handle, workspace.read(cx).staged_changes(cx)))
        .collect();
    ask_in_first_window(
        counts,
        cx,
        Box::new(quit),
        |staged, handle, window, cx, then| {
            let Some(workspace) = windows
                .iter()
                .find(|(window, _)| *window == handle)
                .map(|(_, workspace)| workspace.downgrade())
            else {
                return;
            };
            ask_staged(&workspace, staged, Discarding::Quit, window, cx, then);
        },
    );
}

/// Asks in the first window whose count is not zero, with the sum of all counts, and calls
/// `then` once the user agrees. Calls `then` at once if every count is zero, or if that window
/// is gone.
fn ask_in_first_window(
    counts: Vec<(AnyWindowHandle, usize)>,
    cx: &mut App,
    then: Box<dyn FnOnce(&mut App)>,
    ask: impl FnOnce(usize, AnyWindowHandle, &mut Window, &mut App, Then),
) {
    let total = counts.iter().map(|(_, count)| count).sum();
    let Some(handle) = counts
        .iter()
        .find(|(_, count)| *count > 0)
        .map(|(handle, _)| *handle)
    else {
        then(cx);
        return;
    };
    let then = std::rc::Rc::new(std::cell::RefCell::new(Some(then)));
    let after_answer = then.clone();
    let asked = handle.update(cx, |_, window, cx| {
        window.activate_window();
        ask(
            total,
            handle,
            window,
            cx,
            // Deferred: the next question may show in this window, which is busy until then.
            Box::new(move |_, cx| {
                if let Some(then) = after_answer.borrow_mut().take() {
                    cx.defer(then);
                }
            }),
        );
    });
    if asked.is_err()
        && let Some(then) = then.borrow_mut().take()
    {
        then(cx);
    }
}

/// The main windows that are open, with their workspaces.
fn main_windows(cx: &mut App) -> Vec<(AnyWindowHandle, Entity<Workspace>)> {
    cx.windows()
        .into_iter()
        .filter_map(|handle| {
            let workspace = handle
                .update(cx, |_, window, cx| of_window(window, cx))
                .ok()
                .flatten()?;
            Some((handle, workspace))
        })
        .collect()
}

/// Asks whether to lose the unsaved changes of `unsaved` editors, and runs `then` if the user
/// agrees. Runs `then` at once if there are none.
fn ask_unsaved(unsaved: usize, closing: Discarding, window: &mut Window, cx: &mut App, then: Then) {
    if unsaved == 0 {
        then(window, cx);
        return;
    }
    let discard = match closing {
        Discarding::CloseWindow => crate::t!(cx, "workspace-discard-close-window"),
        Discarding::Quit => crate::t!(cx, "workspace-discard-quit"),
    };
    let answers = [
        PromptButton::new(discard),
        PromptButton::cancel(crate::t!(cx, "workspace-prompt-cancel")),
    ];
    let answer = crate::prompts::ask(
        PromptLevel::Warning,
        &crate::t!(cx, "workspace-discard-prompt", count = unsaved),
        Some(&crate::t!(cx, "workspace-discard-detail")),
        &answers,
        window,
        cx,
    );
    window
        .spawn(cx, async move |cx| {
            if answer.await == Ok(0) {
                cx.update(then).ok();
            }
        })
        .detach();
}

/// Asks what to do with `staged` rows whose changes were not applied: review them (which keeps
/// the window open and opens their review in `workspace`), lose them and run `then`, or keep
/// them. Enter reviews, Escape keeps them. Runs `then` at once if there are none.
fn ask_staged(
    workspace: &WeakEntity<Workspace>,
    staged: usize,
    closing: Discarding,
    window: &mut Window,
    cx: &mut App,
    then: Then,
) {
    if staged == 0 {
        then(window, cx);
        return;
    }
    let (detail, discard) = match closing {
        Discarding::CloseWindow => (
            crate::t!(cx, "workspace-staged-close-window-detail"),
            crate::t!(cx, "workspace-staged-close-window"),
        ),
        Discarding::Quit => (
            crate::t!(cx, "workspace-staged-quit-detail"),
            crate::t!(cx, "workspace-staged-quit"),
        ),
    };
    let answers = [
        PromptButton::ok(crate::t!(cx, "workspace-replace-results-review")),
        PromptButton::new(discard),
        PromptButton::cancel(crate::t!(cx, "workspace-prompt-cancel")),
    ];
    let answer = crate::prompts::ask(
        PromptLevel::Warning,
        &crate::t!(cx, "workspace-replace-results-prompt", count = staged),
        Some(&detail),
        &answers,
        window,
        cx,
    );
    let workspace = workspace.clone();
    window
        .spawn(cx, async move |cx| match answer.await {
            Ok(0) => {
                cx.update(|window, cx| {
                    workspace
                        .update(cx, |workspace, cx| {
                            workspace.review_staged_changes(window, cx)
                        })
                        .ok();
                })
                .ok();
            }
            Ok(1) => {
                cx.update(then).ok();
            }
            _ => {}
        })
        .detach();
}
