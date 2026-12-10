//! The checks before SQL runs on a connection: destructive statements on a protected connection
//! need the user's confirmation, and a read-only connection refuses statements that would make
//! it writable.
//!
//! Running statements calls [`guard`] with the script and what runs it, which runs only once the
//! checks pass, or [`guard_or_else`] to also learn when they stopped it. [`check`] is the decision on its own, without a dialog.
//!
//! - A connection is protected when the user marked it so, or, without a mark, when it is
//!   tagged production ([`ConnectionProfile::is_protected`]). The confirmation follows the
//!   `safety.confirm_destructive_statements` setting, read at each check, so changing it applies
//!   to the next statement.
//! - Read-only connections are enforced by the server (`default_transaction_read_only`), whatever
//!   the setting. Sextant also refuses the statements that would turn that off.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::{App, SharedString, Window};
use sextant_core::connection::ConnectionProfile;
use sextant_pg::sql::Script;
use sextant_pg::sql::safety::{Danger, Found, lifts_read_only, script_dangers};

use crate::{settings, t};

/// What to do with a script before it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Run it.
    Run,
    /// Ask first: these statements are destructive and the connection is protected.
    Confirm(Vec<Found>),
    /// Don't run it: these statements, by index, would make a read-only connection writable.
    Refuse(Vec<usize>),
}

/// What to do before running `script` on the connection of `profile`.
pub fn check(profile: &ConnectionProfile, script: &Script, cx: &App) -> Verdict {
    if profile.read_only {
        let lifting: Vec<usize> = script
            .statements()
            .iter()
            .enumerate()
            .filter(|(_, statement)| lifts_read_only(script.sql(statement)))
            .map(|(index, _)| index)
            .collect();
        if !lifting.is_empty() {
            return Verdict::Refuse(lifting);
        }
    }
    if !profile.is_protected() || !settings::get(cx).confirm_destructive_statements {
        return Verdict::Run;
    }
    let found = script_dangers(script);
    if found.is_empty() {
        Verdict::Run
    } else {
        Verdict::Confirm(found)
    }
}

/// Why the checks stopped a script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// The user chose not to run the destructive statements.
    Declined,
    /// The connection is read-only, and the script would make it writable.
    Refused,
}

/// Checks `script` before it runs on the connection of `profile`, and calls `run` if it may:
/// at once when [`check`] says so, after the user confirms when it asks. When it refuses, a
/// notification in `window` says why, and `run` is never called.
pub fn guard(
    profile: &ConnectionProfile,
    script: &Script,
    window: &mut Window,
    cx: &mut App,
    run: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    guard_or_else(profile, script, window, cx, run, |_, _, _| {});
}

/// [`guard`], and calls `stopped` instead of `run` when the script doesn't run: when the
/// checks refuse it, or the user declines the confirmation. Exactly one of the two is called,
/// unless the confirmation is closed by something else than the user's answer.
pub fn guard_or_else(
    profile: &ConnectionProfile,
    script: &Script,
    window: &mut Window,
    cx: &mut App,
    run: impl FnOnce(&mut Window, &mut App) + 'static,
    stopped: impl FnOnce(Stopped, &mut Window, &mut App) + 'static,
) {
    match check(profile, script, cx) {
        Verdict::Run => run(window, cx),
        Verdict::Refuse(statements) => {
            let message = t!(
                cx,
                "safety-read-only-refused",
                name = profile.name.as_str(),
                statement = statements.first().map_or(1, |index| index + 1)
            );
            window.push_notification(
                Notification::new()
                    .with_type(NotificationType::Error)
                    .message(message),
                cx,
            );
            stopped(Stopped::Refused, window, cx);
        }
        Verdict::Confirm(found) => confirm(profile, &found, window, cx, run, stopped),
    }
}

/// What a confirmation does with the answer: run the script, or say it was declined. Only the
/// first answer counts.
type Answer = Rc<RefCell<Option<(Box<dyn FnOnce(&mut Window, &mut App)>, Stop)>>>;
type Stop = Box<dyn FnOnce(Stopped, &mut Window, &mut App)>;

/// Asks whether to run the destructive statements `found` on the connection of `profile`, and
/// calls `run` if the user says so, `stopped` if they don't.
fn confirm(
    profile: &ConnectionProfile,
    found: &[Found],
    window: &mut Window,
    cx: &mut App,
    run: impl FnOnce(&mut Window, &mut App) + 'static,
    stopped: impl FnOnce(Stopped, &mut Window, &mut App) + 'static,
) {
    let title = t!(cx, "safety-confirm-title", name = profile.name.as_str());
    let lines: Vec<SharedString> = found.iter().map(|found| describe(found, cx)).collect();
    let description: SharedString = lines
        .iter()
        .map(SharedString::as_ref)
        .collect::<Vec<_>>()
        .join("\n")
        .into();
    let ok = t!(cx, "safety-confirm-run");
    let cancel = t!(cx, "connection-cancel");
    let answer: Answer = Rc::new(RefCell::new(Some((Box::new(run), Box::new(stopped)))));
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (confirmed, declined) = (answer.clone(), answer.clone());
        alert
            .ok_variant(ButtonVariant::Danger)
            .title(title.clone())
            .description(description.clone())
            .ok_text(ok.clone())
            .cancel_text(cancel.clone())
            .show_cancel(true)
            .on_ok(move |_, window, cx| {
                let answer = confirmed.borrow_mut().take();
                if let Some((run, _)) = answer {
                    run(window, cx);
                }
                true
            })
            // Escape, the cancel button and a click beside the dialog all cancel.
            .on_cancel(move |_, window, cx| {
                let answer = declined.borrow_mut().take();
                if let Some((_, stopped)) = answer {
                    stopped(Stopped::Declined, window, cx);
                }
                true
            })
    });
}

/// One destructive statement, in words that name what it affects.
pub fn describe(found: &Found, cx: &App) -> SharedString {
    let statement = found.statement + 1;
    match &found.danger {
        Danger::Drop { object, names } => t!(
            cx,
            "safety-drop",
            statement = statement,
            object = object.to_lowercase(),
            names = names.join(", ")
        ),
        Danger::Truncate { tables } => t!(
            cx,
            "safety-truncate",
            statement = statement,
            tables = tables.join(", ")
        ),
        Danger::DeleteAll { table } => t!(
            cx,
            "safety-delete-all",
            statement = statement,
            table = table.as_str()
        ),
        Danger::UpdateAll { table } => t!(
            cx,
            "safety-update-all",
            statement = statement,
            table = table.as_str()
        ),
        Danger::DropColumns { table, columns } => t!(
            cx,
            "safety-drop-columns",
            statement = statement,
            table = table.as_str(),
            columns = columns.join(", ")
        ),
    }
}

#[cfg(test)]
mod tests;
