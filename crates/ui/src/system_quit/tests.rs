//! Answering the system asking to quit, with nothing to ask and with unsaved editors. Changes not
//! applied are covered in `sql_editor/running/tests/closing.rs`, open transactions in
//! `tests/pg_transactions.rs`.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext};

use super::*;

/// The replies `answer` sent, in order.
type Replies = Rc<RefCell<Vec<bool>>>;

/// Asks as the system does, and returns the answer and the replies sent after it.
fn ask(cx: &mut TestAppContext) -> (Answer, Replies) {
    let replies = Replies::default();
    let sent = replies.clone();
    let answer = cx.update(|cx| answer(cx, move |quit| sent.borrow_mut().push(quit)));
    cx.run_until_parked();
    (answer, replies)
}

async fn open(cx: &mut TestAppContext) -> AnyWindowHandle {
    cx.update(crate::init);
    let (window, _) = cx.update(crate::open_main_window).await.unwrap();
    render(window, cx);
    window
}

fn render(window: AnyWindowHandle, cx: &mut TestAppContext) {
    for _ in 0..2 {
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .ok();
    }
}

/// Opens an editor with text that was never saved.
fn unsaved_editor(window: AnyWindowHandle, cx: &mut TestAppContext) {
    cx.simulate_keystrokes(window, "secondary-n");
    render(window, cx);
    cx.simulate_input(window, "SELECT 1;");
    render(window, cx);
}

#[gpui_kit::test]
async fn with_nothing_to_ask_the_app_quits_at_once(cx: &mut TestAppContext) {
    // No window at all.
    cx.update(crate::init);
    let (answer, replies) = ask(cx);
    assert_eq!(answer, Answer::Now);

    // A window with an editor that has nothing unsaved.
    let (window, _) = cx.update(crate::open_main_window).await.unwrap();
    cx.simulate_keystrokes(window, "secondary-n");
    render(window, cx);
    let (answer, later) = ask(cx);
    assert_eq!(answer, Answer::Now, "a logout is not delayed");
    assert!(!cx.has_pending_prompt());
    assert!(replies.borrow().is_empty() && later.borrow().is_empty());
}

#[gpui_kit::test]
async fn with_unsaved_editors_the_app_asks_and_replies_later(cx: &mut TestAppContext) {
    let window = open(cx).await;
    unsaved_editor(window, cx);

    // Cancelling replies "don't quit".
    let (answer, replies) = ask(cx);
    assert_eq!(answer, Answer::Later);
    assert_eq!(
        cx.pending_prompt().map(|(message, _)| message).as_deref(),
        Some("A tab has unsaved changes.")
    );
    assert!(replies.borrow().is_empty(), "no reply before an answer");
    cx.simulate_prompt_answer("Cancel");
    render(window, cx);
    assert_eq!(*replies.borrow(), [false]);
    assert_eq!(cx.windows().len(), 1);

    // Agreeing replies "quit", once.
    let (answer, replies) = ask(cx);
    assert_eq!(answer, Answer::Later);
    cx.simulate_prompt_answer("Quit without saving");
    render(window, cx);
    assert!(!cx.has_pending_prompt());
    assert_eq!(*replies.borrow(), [true]);
}
