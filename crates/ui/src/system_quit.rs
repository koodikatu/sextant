//! Quits that come from the operating system rather than from Sextant's own Quit command: on
//! macOS, the Dock menu's Quit, logging out, shutting down and an AppleScript `quit`.
//!
//! The system asks the app whether it may quit. [`answer`] asks the questions of
//! [`crate::confirm_quit`] first. With nothing to ask it answers at once, so a logout or shutdown
//! is not delayed. Otherwise it answers later, once the user has answered the questions in the
//! window: quitting when they confirm (after rolling back the open transactions), staying when
//! they cancel.

use gpui_kit::App;
use std::cell::RefCell;
use std::rc::Rc;

/// What the app answers at once when the system asks whether it may quit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Quit now: nothing needed asking.
    Now,
    /// Don't quit. The system cancels the quit, and with it a logout or shutdown.
    Cancel,
    /// Asking the user first: the reply given to [`answer`] tells the system later.
    Later,
}

/// A reply to the system: `true` quits, `false` keeps the app.
type Reply = Box<dyn FnOnce(bool)>;

/// How far answering one request of the system got.
enum State {
    /// [`answer`] is still running: it returns the answer itself.
    Asking,
    /// Answered while [`answer`] was running: whether to quit.
    Answered(bool),
    /// [`answer`] returned [`Answer::Later`]: the reply to send once the user has answered.
    Waiting(Reply),
    /// The answer was given.
    Done,
}

/// Gives the answer once: the first of quitting and being dropped decides.
///
/// [`crate::confirm_quit`] drops what it would run to quit when the user cancels a question or
/// chooses to review changes not applied, so dropping it means "don't quit".
struct Decision(Rc<RefCell<State>>);

impl Decision {
    fn decide(&self, quit: bool) {
        let mut state = self.0.borrow_mut();
        match std::mem::replace(&mut *state, State::Done) {
            State::Asking => *state = State::Answered(quit),
            State::Waiting(reply) => {
                // Released first: the reply may run anything.
                drop(state);
                reply(quit);
            }
            answered @ State::Answered(_) => *state = answered,
            State::Done => {}
        }
    }
}

impl Drop for Decision {
    fn drop(&mut self) {
        self.decide(false);
    }
}

/// Answers the system asking whether the app may quit, asking the questions of
/// [`crate::confirm_quit`] first.
///
/// Returns [`Answer::Now`] when there is nothing to ask. Otherwise the questions show and it
/// returns [`Answer::Later`]; `reply` gets `true` once the user has confirmed every question
/// (the open transactions are rolled back by then), or `false` when they cancel one.
pub fn answer(cx: &mut App, reply: impl FnOnce(bool) + 'static) -> Answer {
    let state = Rc::new(RefCell::new(State::Asking));
    let decision = Decision(state.clone());
    crate::confirm_quit(cx, move |_| decision.decide(true));
    let mut state = state.borrow_mut();
    match std::mem::replace(&mut *state, State::Done) {
        State::Asking => {
            *state = State::Waiting(Box::new(reply));
            Answer::Later
        }
        State::Answered(true) => Answer::Now,
        State::Answered(false) | State::Waiting(_) | State::Done => Answer::Cancel,
    }
}

/// Answers every quit request of macOS with [`answer`]: the Dock menu's Quit, logging out,
/// shutting down and an AppleScript `quit`. Call once at startup, after [`crate::init`].
#[cfg(target_os = "macos")]
pub fn answer_macos_quits(cx: &mut App) {
    use gpui_macos::TerminateReply;

    let cx = cx.to_async();
    gpui_macos::on_should_terminate(move || {
        match cx.update(|cx| answer(cx, gpui_macos::reply_to_should_terminate)) {
            Answer::Now => TerminateReply::Now,
            Answer::Cancel => TerminateReply::Cancel,
            Answer::Later => TerminateReply::Later,
        }
    });
}

#[cfg(test)]
mod tests;
