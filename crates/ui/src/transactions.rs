//! Transactions: the commands that commit, roll back and switch auto-commit for the active
//! tab's connection, the words the status bar shows for the transaction state, and the warning
//! before an open transaction is closed or hidden.
//!
//! The state itself comes from the server, through the [`ConnectionManager`]: see
//! [`TransactionStatus`]. Nothing here guesses it from SQL.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::{App, PromptButton, PromptLevel, SharedString, Window, actions};
use sextant_core::connection::ProfileId;
use sextant_core::transaction::TransactionState;
use sextant_pg::QueryError;

use crate::commands::{self, CommandSpec};
use crate::connections::{ConnectionManager, Ending, TransactionStatus, manager};
use crate::workspace::KEY_CONTEXT;
use crate::{prompts, t};

actions!(
    transactions,
    [
        /// Commit the open transaction of the active tab's connection.
        Commit,
        /// Roll back the open transaction of the active tab's connection.
        Rollback,
        /// Turn auto-commit on or off for the active tab's connection.
        ToggleAutoCommit,
    ]
);

/// Registers the transaction commands. Called by [`crate::init`].
///
/// The shortcuts are chords on the main modifier with `alt-x` (PostgreSQL's "xact"), then `c`,
/// `r` or `a`: `ctrl-alt-t` opens a terminal on common Linux desktops.
pub(crate) fn init(cx: &mut App) {
    commands::register(
        cx,
        [
            CommandSpec::new(Commit, |cx| t!(cx, "command-commit"))
                .context(KEY_CONTEXT)
                .default_keys(&["secondary-alt-x c"]),
            CommandSpec::new(Rollback, |cx| t!(cx, "command-rollback"))
                .context(KEY_CONTEXT)
                .default_keys(&["secondary-alt-x r"]),
            CommandSpec::new(ToggleAutoCommit, |cx| t!(cx, "command-toggle-auto-commit"))
                .context(KEY_CONTEXT)
                .default_keys(&["secondary-alt-x a"]),
        ],
    );
}

/// How much attention the transaction state needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attention {
    /// Nothing is open.
    None,
    /// A transaction is open: something to commit or roll back.
    Open,
    /// The open transaction failed: only a rollback helps.
    Failed,
}

/// The transaction state in words, for the status bar, and how much attention it needs.
pub fn describe(status: &TransactionStatus, cx: &App) -> (SharedString, Attention) {
    let mode = if status.auto_commit {
        t!(cx, "transaction-auto-commit")
    } else {
        t!(cx, "transaction-manual-commit")
    };
    let (state, attention) = match (status.state, status.ending) {
        (_, Some(Ending::Commit)) => (Some(t!(cx, "transaction-committing")), Attention::Open),
        (_, Some(Ending::Rollback)) => (Some(t!(cx, "transaction-rolling-back")), Attention::Open),
        (TransactionState::Idle, None) => (None, Attention::None),
        (TransactionState::InTransaction, None) if status.changes == Some(true) => {
            (Some(t!(cx, "transaction-uncommitted")), Attention::Open)
        }
        (TransactionState::InTransaction, None) => {
            (Some(t!(cx, "transaction-open")), Attention::Open)
        }
        (TransactionState::Failed, None) => (Some(t!(cx, "transaction-failed")), Attention::Failed),
    };
    let text = match state {
        Some(state) => SharedString::from(format!("{mode}, {state}")),
        None => mode,
    };
    (text, attention)
}

/// Commits or rolls back the open transaction of `id`'s connection, and shows the server's
/// error if it refuses. A failed transaction is not committed: PostgreSQL would roll it back
/// and report success, so Sextant says to roll it back instead.
pub fn end(id: &ProfileId, ending: Ending, window: &mut Window, cx: &mut App) {
    let manager = manager(cx);
    let Some(status) = manager
        .read(cx)
        .transaction(id)
        .copied()
        .filter(TransactionStatus::is_open)
    else {
        return;
    };
    if ending == Ending::Commit && status.state == TransactionState::Failed {
        notify_error(t!(cx, "transaction-commit-refused-failed"), window, cx);
        return;
    }
    let ending_it = manager.update(cx, |manager, cx| manager.end_transaction(id, ending, cx));
    window
        .spawn(cx, async move |cx| {
            if let Err(err) = ending_it.await {
                cx.update(|window, cx| show_failure(ending, &err, window, cx))
                    .ok();
            }
        })
        .detach();
}

/// Turns auto-commit on or off for `id`'s connection.
pub fn toggle_auto_commit(id: &ProfileId, cx: &mut App) {
    manager(cx).update(cx, |manager, cx| {
        let on = manager.execute_options(id).auto_commit;
        manager.set_auto_commit(id, !on, cx);
    });
}

fn show_failure(ending: Ending, err: &QueryError, window: &mut Window, cx: &mut App) {
    let detail = match err {
        QueryError::Server(server) => server.message.clone(),
        other => other.to_string(),
    };
    let message = match ending {
        Ending::Commit => t!(cx, "transaction-commit-failed", detail = detail.as_str()),
        Ending::Rollback => t!(cx, "transaction-rollback-failed", detail = detail.as_str()),
    };
    notify_error(message, window, cx);
}

fn notify_error(message: SharedString, window: &mut Window, cx: &mut App) {
    window.push_notification(
        Notification::new()
            .with_type(NotificationType::Error)
            .message(message),
        cx,
    );
}

/// What is about to happen to a connection whose transaction is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closing {
    /// Its last tab closes: the transaction would stay open, out of sight.
    LastTab,
    /// It is disconnected: the server rolls the transaction back.
    Connection,
    /// It is closed and opened again: the server rolls the transaction back.
    Reconnect,
    /// The window that shows it closes.
    Window,
    /// The app quits.
    Quit,
}

/// Runs `then` at once if `id`'s connection has no open transaction. Otherwise asks first: the
/// warning says what happens to the transaction, and confirming rolls it back before `then`
/// runs. To keep the changes, the user cancels and commits first.
///
/// The warning is a question like any other ([`prompts::ask`]): it waits for a question already
/// open, and while it is open, quitting and closing the window ask nothing new.
///
/// As `then` may run before this returns, don't call this while updating an entity that
/// `then` updates.
pub fn confirm_closing(
    id: &ProfileId,
    closing: Closing,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    let manager = manager(cx);
    let (status, name) = {
        let manager = manager.read(cx);
        let name = manager
            .profile(id)
            .map(|profile| profile.name.clone())
            .unwrap_or_default();
        (manager.transaction(id).copied(), name)
    };
    let Some(status) = status.filter(TransactionStatus::is_open) else {
        then(window, cx);
        return;
    };
    let title = if status.may_have_changes() {
        t!(cx, "transaction-close-changes-title", name = name.as_str())
    } else {
        t!(cx, "transaction-close-title", name = name.as_str())
    };
    let (description, ok) = match closing {
        Closing::LastTab => (
            t!(cx, "transaction-close-tab-description"),
            t!(cx, "transaction-close-tab-confirm"),
        ),
        Closing::Connection => (
            t!(cx, "transaction-disconnect-description"),
            t!(cx, "transaction-disconnect-confirm"),
        ),
        Closing::Reconnect => (
            t!(cx, "transaction-reconnect-description"),
            t!(cx, "transaction-reconnect-confirm"),
        ),
        Closing::Window => (
            t!(cx, "transaction-close-window-description"),
            t!(cx, "transaction-close-window-confirm"),
        ),
        Closing::Quit => (
            t!(cx, "transaction-quit-description"),
            t!(cx, "transaction-quit-confirm"),
        ),
    };
    // Rolling back loses the changes: a destructive answer, and Cancel is the one focused.
    let answers = [
        PromptButton::new(ok),
        PromptButton::cancel(t!(cx, "connection-cancel")),
    ];
    let answer = prompts::ask(
        PromptLevel::Warning,
        &title,
        Some(&description),
        &answers,
        window,
        cx,
    );
    let id = id.clone();
    window
        .spawn(cx, async move |cx| {
            if answer.await == Ok(0) {
                cx.update(|window, cx| roll_back_then(&id, window, cx, then))
                    .ok();
            }
        })
        .detach();
}

/// Rolls back `id`'s open transaction, then runs `then`, whether or not the rollback worked:
/// the user chose to let the transaction go.
fn roll_back_then(
    id: &ProfileId,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    let rolling_back = manager(cx).update(cx, |manager: &mut ConnectionManager, cx| {
        manager.end_transaction(id, Ending::Rollback, cx)
    });
    window
        .spawn(cx, async move |cx| {
            let _ = rolling_back.await;
            cx.update(then).ok();
        })
        .detach();
}

#[cfg(test)]
mod tests;
