//! The transaction state in words, the commands' shortcuts, and what the commands do with no
//! connection. Commit, rollback and the warnings against a real server are covered by
//! `tests/pg_transactions.rs`.

use gpui_kit::{Action, AppContext as _, TestAppContext};
use sextant_core::connection::ProfileId;

use super::*;

fn status(state: TransactionState, changes: Option<bool>) -> TransactionStatus {
    TransactionStatus {
        state,
        changes,
        auto_commit: true,
        ending: None,
    }
}

#[gpui_kit::test]
fn every_state_is_described_with_the_attention_it_needs(cx: &mut TestAppContext) {
    cx.update(crate::init);
    use TransactionState::{Failed, Idle, InTransaction};
    let manual = TransactionStatus {
        auto_commit: false,
        ..status(Idle, Some(false))
    };
    let committing = TransactionStatus {
        ending: Some(Ending::Commit),
        ..status(InTransaction, Some(true))
    };
    let rolling_back = TransactionStatus {
        ending: Some(Ending::Rollback),
        ..status(Failed, None)
    };
    let cases = [
        (status(Idle, Some(false)), "Auto-commit", Attention::None),
        (manual, "Manual commit", Attention::None),
        (
            status(InTransaction, Some(false)),
            "Auto-commit, transaction open",
            Attention::Open,
        ),
        (
            status(InTransaction, None),
            "Auto-commit, transaction open",
            Attention::Open,
        ),
        (
            status(InTransaction, Some(true)),
            "Auto-commit, uncommitted changes",
            Attention::Open,
        ),
        (
            status(Failed, None),
            "Auto-commit, transaction failed, roll back",
            Attention::Failed,
        ),
        (committing, "Auto-commit, committing…", Attention::Open),
        (rolling_back, "Auto-commit, rolling back…", Attention::Open),
    ];
    cx.update(|cx| {
        for (status, text, attention) in cases {
            let (described, needs) = describe(&status, cx);
            assert_eq!(described.as_ref(), text, "{status:?}");
            assert_eq!(needs, attention, "{status:?}");
        }
    });
}

#[test]
fn only_an_open_transaction_that_may_have_written_has_changes_to_lose() {
    use TransactionState::{Failed, Idle, InTransaction};
    assert!(!status(Idle, Some(false)).is_open());
    assert!(!status(Idle, None).may_have_changes());
    assert!(!status(InTransaction, Some(false)).may_have_changes());
    assert!(status(InTransaction, None).may_have_changes());
    assert!(status(InTransaction, Some(true)).may_have_changes());
    assert!(status(Failed, None).is_open());
}

#[gpui_kit::test]
fn the_commands_have_chords_in_the_workspace(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let expected: [(&dyn Action, &str); 3] =
        [(&Commit, "c"), (&Rollback, "r"), (&ToggleAutoCommit, "a")];
    cx.update(|cx| {
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        for (action, last) in expected {
            let binding = keymap
                .bindings_for_action(action)
                .next()
                .unwrap_or_else(|| panic!("{} has no binding", action.name()));
            let keys = binding.keystrokes();
            assert_eq!(keys.len(), 2, "{}", action.name());
            assert_eq!(keys[0].key(), "x");
            assert!(keys[0].modifiers().alt);
            assert_eq!(keys[1].key(), last);
            assert_eq!(
                binding.predicate().map(|p| p.to_string()).as_deref(),
                Some(KEY_CONTEXT)
            );
        }
    });
}

#[gpui_kit::test]
async fn without_an_open_connection_the_commands_change_nothing(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let (window, _) = cx.update(crate::open_main_window).await.unwrap();
    let id = ProfileId::new("not-open");
    cx.update_window(window, |_, window, cx| {
        end(&id, Ending::Commit, window, cx);
        let ran = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = ran.clone();
        confirm_closing(&id, Closing::LastTab, window, cx, move |_, _| {
            flag.set(true)
        });
        assert!(
            ran.get(),
            "with no open transaction, closing goes ahead at once"
        );
    })
    .unwrap();
    cx.run_until_parked();
    // Auto-commit is remembered for a connection that isn't open yet.
    cx.update(|cx| {
        toggle_auto_commit(&id, cx);
        assert!(!manager(cx).read(cx).execute_options(&id).auto_commit);
        toggle_auto_commit(&id, cx);
        assert!(manager(cx).read(cx).execute_options(&id).auto_commit);
        assert!(manager(cx).read(cx).transaction(&id).is_none());
    });
}
