//! Closing the window and quitting while rows of the results have changes that were not
//! applied: the question, its answers, and its place among the other questions on close.
//! The open-transaction question that follows it is covered in `tests/pg_edit.rs`.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{AppContext as _, TestAppContext, VisualTestContext};

use super::Harness;

const STAGED_ONE: &str = "A row in the results has a change that was not applied.";
const CLOSE_DETAIL: &str =
    "Closing the window discards these changes. To keep them, review and apply them first.";
const QUIT_DETAIL: &str =
    "Quitting discards these changes. To keep them, review and apply them first.";

impl Harness {
    /// Another main window, on the same connections and executor.
    async fn another_window(&self, cx: &mut TestAppContext) -> Self {
        let (window, workspace) = cx.update(crate::open_main_window).await.unwrap();
        let other = Self {
            window,
            workspace,
            executor: self.executor.clone(),
            dev: self.dev.clone(),
            prod: self.prod.clone(),
            _dir: self._dir.clone(),
        };
        other.render(cx);
        other
    }

    /// Results with a change not applied, and no editor left: only the change is at stake.
    fn only_staged_changes(&self, cx: &mut TestAppContext) {
        self.edited_results(cx);
        let workspace = self.workspace.clone();
        cx.update_window(self.window, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                while workspace.tab_count() > 0 {
                    workspace.discard_tab(0, window, cx);
                }
            });
        })
        .unwrap();
        self.render(cx);
        assert!(!cx.has_pending_prompt());
        assert_eq!(self.staged(cx), 1);
    }

    fn is_open(&self, cx: &mut TestAppContext) -> bool {
        cx.windows().contains(&self.window)
    }

    fn unsaved_tabs(&self, cx: &mut TestAppContext) -> usize {
        self.workspace
            .read_with(cx, |workspace, cx| workspace.dirty_tab_count(cx))
    }
}

/// Starts quitting as the Quit command does, and returns whether the app went on to quit:
/// the test platform can't quit for real.
fn quit(app: &Harness, cx: &mut TestAppContext) -> Rc<Cell<bool>> {
    let quit = Rc::new(Cell::new(false));
    let quitting = quit.clone();
    cx.update(|cx| crate::confirm_quit(cx, move |_| quitting.set(true)));
    app.render(cx);
    quit
}

#[gpui_kit::test]
async fn closing_the_window_with_changes_not_applied_asks_first(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    app.only_staged_changes(cx);

    // Canceling keeps the window, the results and the change.
    app.press(cx, "secondary-shift-w");
    assert_eq!(
        cx.pending_prompt(),
        Some((STAGED_ONE.to_owned(), CLOSE_DETAIL.to_owned()))
    );
    cx.simulate_prompt_answer("Cancel");
    app.render(cx);
    assert!(app.is_open(cx));
    assert_eq!(app.staged(cx), 1);
    assert_eq!(app.first_name(cx).as_deref(), Some("Ann"));

    // Reviewing keeps the window too, and opens the review of the change.
    app.press(cx, "secondary-j");
    assert!(
        !app.workspace
            .read_with(cx, |workspace, _| workspace.results_visible())
    );
    app.press(cx, "secondary-shift-w");
    cx.simulate_prompt_answer("Review changes");
    app.render(cx);
    assert!(app.is_open(cx));
    assert!(app.has_dialog(cx), "the review is open");
    assert!(app.shows(cx, "results-review"));
    assert!(
        app.workspace
            .read_with(cx, |workspace, _| workspace.results_visible())
    );
    app.press(cx, "escape");
    assert!(!app.has_dialog(cx));
    assert_eq!(app.staged(cx), 1);

    // Closing without applying closes the window.
    app.press(cx, "secondary-shift-w");
    cx.simulate_prompt_answer("Close without applying");
    app.render(cx);
    assert!(!cx.has_pending_prompt());
    assert!(!app.is_open(cx));
}

#[gpui_kit::test]
async fn the_window_close_button_asks_about_changes_not_applied(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    app.only_staged_changes(cx);
    let mut window = VisualTestContext::from_window(app.window, cx);
    assert!(
        !window.simulate_close(),
        "the window stays open while it asks"
    );
    assert_eq!(
        cx.pending_prompt(),
        Some((STAGED_ONE.to_owned(), CLOSE_DETAIL.to_owned()))
    );
    cx.simulate_prompt_answer("Cancel");
    app.render(cx);
    assert!(app.is_open(cx));
    assert_eq!(app.staged(cx), 1);

    let mut window = VisualTestContext::from_window(app.window, cx);
    assert!(!window.simulate_close());
    cx.simulate_prompt_answer("Close without applying");
    app.render(cx);
    assert!(!app.is_open(cx));
}

#[gpui_kit::test]
async fn closing_asks_about_unsaved_editors_then_about_changes_not_applied(
    cx: &mut TestAppContext,
) {
    let app = Harness::open(cx).await;
    app.only_staged_changes(cx);
    app.press(cx, "secondary-n");
    cx.simulate_input(app.window, "SELECT 1;");
    app.render(cx);
    assert_eq!(app.unsaved_tabs(cx), 1);

    // Canceling the first question asks nothing more and keeps everything.
    app.press(cx, "secondary-shift-w");
    assert_eq!(
        cx.pending_prompt().map(|(message, _)| message).as_deref(),
        Some("A tab has unsaved changes.")
    );
    cx.simulate_prompt_answer("Cancel");
    app.render(cx);
    assert!(!cx.has_pending_prompt());
    assert!(app.is_open(cx));
    assert_eq!(app.unsaved_tabs(cx), 1);
    assert_eq!(app.staged(cx), 1);

    // Agreeing to the first asks the second, once; canceling it still keeps everything.
    app.press(cx, "secondary-shift-w");
    cx.simulate_prompt_answer("Close without saving");
    app.render(cx);
    assert_eq!(
        cx.pending_prompt(),
        Some((STAGED_ONE.to_owned(), CLOSE_DETAIL.to_owned()))
    );
    cx.simulate_prompt_answer("Cancel");
    app.render(cx);
    assert!(!cx.has_pending_prompt());
    assert!(app.is_open(cx));
    assert_eq!(app.unsaved_tabs(cx), 1, "the editor keeps its text");
    assert_eq!(app.staged(cx), 1);

    // Agreeing to both closes the window.
    app.press(cx, "secondary-shift-w");
    cx.simulate_prompt_answer("Close without saving");
    app.render(cx);
    cx.simulate_prompt_answer("Close without applying");
    app.render(cx);
    assert!(!cx.has_pending_prompt());
    assert!(!app.is_open(cx));
}

#[gpui_kit::test]
async fn without_changes_not_applied_the_window_closes_at_once(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    app.only_staged_changes(cx);
    // Discarding the change in the grid leaves nothing to lose.
    app.press(cx, "secondary-3 alt-shift-z");
    assert_eq!(app.staged(cx), 0);

    let mut window = VisualTestContext::from_window(app.window, cx);
    assert!(window.simulate_close());
    assert!(!cx.has_pending_prompt());

    let app = app.another_window(cx).await;
    app.press(cx, "secondary-shift-w");
    assert!(!cx.has_pending_prompt());
    assert!(!app.is_open(cx));
}

#[gpui_kit::test]
async fn quitting_with_changes_not_applied_asks_first(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    app.only_staged_changes(cx);

    // The Quit shortcut asks.
    app.press(cx, "secondary-q");
    assert_eq!(
        cx.pending_prompt(),
        Some((STAGED_ONE.to_owned(), QUIT_DETAIL.to_owned()))
    );
    cx.simulate_prompt_answer("Cancel");
    app.render(cx);

    // Canceling keeps the app open, with the change.
    let quit_now = quit(&app, cx);
    cx.simulate_prompt_answer("Cancel");
    app.render(cx);
    assert!(!quit_now.get());
    assert!(app.is_open(cx));
    assert_eq!(app.staged(cx), 1);

    // Reviewing keeps it open too, and opens the review.
    let quit_now = quit(&app, cx);
    cx.simulate_prompt_answer("Review changes");
    app.render(cx);
    assert!(!quit_now.get());
    assert!(app.has_dialog(cx), "the review is open");
    app.press(cx, "escape");

    // Quitting without applying quits.
    let quit_now = quit(&app, cx);
    cx.simulate_prompt_answer("Quit without applying");
    app.render(cx);
    assert!(!cx.has_pending_prompt());
    assert!(quit_now.get());
}

#[gpui_kit::test]
async fn quitting_asks_once_for_every_window_in_the_first_that_has_changes(
    cx: &mut TestAppContext,
) {
    let first = Harness::open(cx).await;
    let second = first.another_window(cx).await;
    let third = first.another_window(cx).await;
    second.only_staged_changes(cx);
    third.only_staged_changes(cx);

    // One question counts the rows of every window.
    let quit_now = quit(&first, cx);
    assert_eq!(
        cx.pending_prompt().map(|(message, _)| message).as_deref(),
        Some("2 rows in the results have changes that were not applied.")
    );
    // The review opens in the first window that has changes.
    cx.simulate_prompt_answer("Review changes");
    first.render(cx);
    assert!(!cx.has_pending_prompt(), "nothing else is asked");
    assert!(!quit_now.get());
    assert!(!first.has_dialog(cx));
    assert!(second.has_dialog(cx), "the review is open");
    assert!(!third.has_dialog(cx));
    second.press(cx, "escape");

    let quit_now = quit(&first, cx);
    cx.simulate_prompt_answer("Quit without applying");
    first.render(cx);
    assert!(!cx.has_pending_prompt(), "nothing else is asked");
    assert!(quit_now.get());
}

#[gpui_kit::test]
async fn quitting_asks_about_unsaved_editors_then_about_changes_not_applied(
    cx: &mut TestAppContext,
) {
    let first = Harness::open(cx).await;
    let second = first.another_window(cx).await;
    // An unsaved editor in the first window, a change not applied in the second.
    first.press(cx, "secondary-n");
    cx.simulate_input(first.window, "SELECT 1;");
    first.render(cx);
    second.only_staged_changes(cx);

    // Canceling the first question asks nothing more.
    let quit_now = quit(&first, cx);
    assert_eq!(
        cx.pending_prompt().map(|(message, _)| message).as_deref(),
        Some("A tab has unsaved changes.")
    );
    cx.simulate_prompt_answer("Cancel");
    first.render(cx);
    assert!(!cx.has_pending_prompt());
    assert!(!quit_now.get());

    // Agreeing to the first asks the second; canceling it keeps the app open.
    let quit_now = quit(&first, cx);
    cx.simulate_prompt_answer("Quit without saving");
    first.render(cx);
    assert_eq!(
        cx.pending_prompt(),
        Some((STAGED_ONE.to_owned(), QUIT_DETAIL.to_owned()))
    );
    cx.simulate_prompt_answer("Cancel");
    first.render(cx);
    assert!(!quit_now.get());
    assert_eq!(first.unsaved_tabs(cx), 1);
    assert_eq!(second.staged(cx), 1);

    // Agreeing to both quits.
    let quit_now = quit(&first, cx);
    cx.simulate_prompt_answer("Quit without saving");
    first.render(cx);
    cx.simulate_prompt_answer("Quit without applying");
    first.render(cx);
    assert!(!cx.has_pending_prompt());
    assert!(quit_now.get());
}

#[gpui_kit::test]
async fn without_anything_to_lose_quitting_asks_nothing(cx: &mut TestAppContext) {
    let first = Harness::open(cx).await;
    let second = first.another_window(cx).await;
    second.only_staged_changes(cx);
    second.press(cx, "secondary-3 alt-shift-z");
    assert_eq!(second.staged(cx), 0);

    let quit_now = quit(&first, cx);
    assert!(!cx.has_pending_prompt());
    assert!(quit_now.get());
}

#[gpui_kit::test]
async fn a_system_quit_with_changes_not_applied_asks_and_replies_later(cx: &mut TestAppContext) {
    use crate::system_quit::{Answer, answer};

    let app = Harness::open(cx).await;
    app.only_staged_changes(cx);
    let ask = |cx: &mut TestAppContext| {
        let replies = Rc::new(std::cell::RefCell::new(Vec::new()));
        let sent = replies.clone();
        let answered = cx.update(|cx| answer(cx, move |quit| sent.borrow_mut().push(quit)));
        app.render(cx);
        assert_eq!(answered, Answer::Later);
        assert_eq!(
            cx.pending_prompt(),
            Some((STAGED_ONE.to_owned(), QUIT_DETAIL.to_owned()))
        );
        replies
    };

    // Cancelling keeps the app and the change.
    let replies = ask(cx);
    cx.simulate_prompt_answer("Cancel");
    app.render(cx);
    assert_eq!(*replies.borrow(), [false]);
    assert_eq!(app.staged(cx), 1);

    // Reviewing keeps them too, and opens the review.
    let replies = ask(cx);
    cx.simulate_prompt_answer("Review changes");
    app.render(cx);
    assert_eq!(*replies.borrow(), [false]);
    assert!(app.has_dialog(cx), "the review is open");
    app.press(cx, "escape");

    // Quitting without applying quits.
    let replies = ask(cx);
    cx.simulate_prompt_answer("Quit without applying");
    app.render(cx);
    assert_eq!(*replies.borrow(), [true]);
}
