//! Asking the app before it terminates, through the app delegate's
//! `applicationShouldTerminate:`.
//!
//! macOS asks the app whether it may terminate before every quit: the app's own
//! (`Platform::quit`), the Dock menu's Quit, logging out, shutting down and an AppleScript `quit`.
//! Without a callback, or when the app quits through `Platform::quit`, the answer is "terminate
//! now", as before this hook existed.

use dispatch2::DispatchQueue;
use objc2::{
    class, msg_send,
    runtime::{AnyObject, Bool, Sel},
};
use objc2_foundation::NSUInteger;
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    ptr,
};

/// What the app answers when macOS asks whether it may terminate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminateReply {
    /// Terminate now.
    Now,
    /// Don't terminate. macOS cancels the quit, and with it a logout or shutdown.
    Cancel,
    /// Decide later. The app must call [`reply_to_should_terminate`] once it has decided; until
    /// then macOS keeps the app running (in its modal panel run loop mode), and a logout or
    /// shutdown waits.
    Later,
}

// The values of `NSApplicationTerminateReply`.
const NS_TERMINATE_CANCEL: NSUInteger = 0;
const NS_TERMINATE_NOW: NSUInteger = 1;
const NS_TERMINATE_LATER: NSUInteger = 2;

/// Where the app is in terminating.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Termination {
    /// Not terminating.
    Idle,
    /// The app called `Platform::quit`: it has decided already, so macOS is not asked about.
    Quitting,
    /// The app answered [`TerminateReply::Later`] and has not replied yet.
    ReplyPending,
}

thread_local! {
    // AppKit calls the delegate on the main thread, and the app calls these functions there.
    static SHOULD_TERMINATE: RefCell<Option<Box<dyn FnMut() -> TerminateReply>>> =
        const { RefCell::new(None) };
    static TERMINATION: Cell<Termination> = const { Cell::new(Termination::Idle) };
}

/// Sets what answers macOS asking whether the app may terminate, when the request doesn't come
/// from `Platform::quit`: the Dock menu's Quit, logging out, shutting down, an AppleScript `quit`.
/// Call it on the main thread. The callback runs on the main thread, outside of any update of
/// the app state.
pub fn on_should_terminate(callback: impl FnMut() -> TerminateReply + 'static) {
    SHOULD_TERMINATE.with_borrow_mut(|slot| *slot = Some(Box::new(callback)));
}

/// Replies to the question the app answered with [`TerminateReply::Later`]: `true` terminates,
/// `false` cancels the quit, logout or shutdown. Does nothing if no reply is pending. Call it on
/// the main thread. The reply is sent asynchronously, like `Platform::quit`, because terminating
/// closes the windows, whose callbacks need the app state the caller may be updating.
pub fn reply_to_should_terminate(terminate: bool) {
    if TERMINATION.get() != Termination::ReplyPending {
        return;
    }
    TERMINATION.set(Termination::Idle);
    let context = ptr::without_provenance_mut(usize::from(terminate));
    unsafe {
        DispatchQueue::main().exec_async_f(context, reply);
    }

    extern "C" fn reply(context: *mut c_void) {
        let terminate = !context.is_null();
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let _: () = msg_send![app, replyToApplicationShouldTerminate: Bool::new(terminate)];
        }
    }
}

/// Called by `Platform::quit`. Returns whether it should go on and terminate the app. If a reply
/// is pending, it replies "terminate" instead and returns false.
pub(crate) fn app_quits() -> bool {
    if TERMINATION.get() == Termination::ReplyPending {
        reply_to_should_terminate(true);
        return false;
    }
    TERMINATION.set(Termination::Quitting);
    true
}

/// The app delegate's `applicationShouldTerminate:`.
pub(crate) extern "C-unwind" fn should_terminate(
    _this: &AnyObject,
    _: Sel,
    _: *mut AnyObject,
) -> NSUInteger {
    match TERMINATION.get() {
        Termination::Quitting => {
            TERMINATION.set(Termination::Idle);
            return NS_TERMINATE_NOW;
        }
        // Asked again before the app replied: the pending reply answers this request too.
        Termination::ReplyPending => return NS_TERMINATE_LATER,
        Termination::Idle => {}
    }
    // Taken out while it runs, so that it may set a new callback.
    let Some(mut callback) = SHOULD_TERMINATE.with_borrow_mut(Option::take) else {
        return NS_TERMINATE_NOW;
    };
    let reply = callback();
    SHOULD_TERMINATE.with_borrow_mut(|slot| {
        slot.get_or_insert(callback);
    });
    match reply {
        TerminateReply::Now => NS_TERMINATE_NOW,
        TerminateReply::Cancel => NS_TERMINATE_CANCEL,
        TerminateReply::Later => {
            TERMINATION.set(Termination::ReplyPending);
            NS_TERMINATE_LATER
        }
    }
}
