//! The review of a result's changes: the exact SQL that will run, what it changes, how the
//! transaction ends, and a warning on production connections. Applying needs one more
//! keystroke (`enter`), so nothing is saved by accident.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{WindowExt as _, v_flex};
use gpui_kit::{
    App, AppContext as _, Entity, InteractiveElement as _, ParentElement as _, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div,
    prelude::FluentBuilder as _,
};
use sextant_core::edit::EditCounts;
use sextant_core::transaction::TransactionState;

use super::editing::SessionStatus;
use crate::t;
use crate::theme::{ActiveTokens as _, scale};

/// What the review shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    /// The table, as `schema.name`.
    pub table: String,
    /// How many rows each kind of change touches.
    pub counts: EditCounts,
    /// The statements, as they will run, with their parameters.
    pub sql: String,
    /// Where the user session stands, to say how the transaction ends.
    pub session: SessionStatus,
    /// The connection's name, when it is protected (production).
    pub protected: Option<String>,
}

impl Review {
    /// How the changes end up, in words.
    pub fn transaction_note(&self, cx: &App) -> SharedString {
        match (self.session.transaction, self.session.auto_commit) {
            (TransactionState::Idle, true) => t!(cx, "results-review-commits"),
            (TransactionState::Idle, false) => t!(cx, "results-review-manual-commit"),
            _ => t!(cx, "results-review-in-transaction"),
        }
    }

    /// The summary of the changes, in words.
    pub fn summary(&self, cx: &App) -> SharedString {
        t!(
            cx,
            "results-review-summary",
            updated = self.counts.updated,
            inserted = self.counts.inserted,
            deleted = self.counts.deleted
        )
    }

    /// The warning for a protected connection, if it is one.
    pub fn warning(&self, cx: &App) -> Option<SharedString> {
        let name = self.protected.as_ref()?;
        Some(if self.counts.deleted > 0 {
            t!(
                cx,
                "results-review-production-deletes",
                name = name.as_str(),
                deleted = self.counts.deleted
            )
        } else {
            t!(cx, "results-review-production", name = name.as_str())
        })
    }
}

/// Opens the review in `window`. `apply` runs if the user applies the changes.
pub fn open(
    review: Review,
    window: &mut Window,
    cx: &mut App,
    apply: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    let title = t!(cx, "results-review-title", table = review.table.clone());
    let summary = review.summary(cx);
    let note = review.transaction_note(cx);
    let warning = review.warning(cx);
    let ok = t!(cx, "results-review-apply");
    let cancel = t!(cx, "connection-cancel");
    let sql = review.sql.clone();
    let text: Entity<TextareaState> = cx.new(|cx| {
        TextareaState::new(window, cx)
            .soft_wrap(false)
            .default_value(sql)
    });
    let apply = Rc::new(RefCell::new(Some(apply)));
    let danger = warning.is_some();
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let tokens = *cx.tokens();
        let apply = apply.clone();
        alert
            .width(scale::SIZE_VIEWER_WIDTH)
            .title(title.clone())
            .description(
                v_flex()
                    .id("results-review")
                    .test_support()
                    .gap(scale::SPACE_SM)
                    .child(
                        div()
                            .id("results-review-summary")
                            .test_support()
                            .aria_label(summary.clone())
                            .child(summary.clone()),
                    )
                    .child(
                        div()
                            .id("results-review-note")
                            .test_support()
                            .aria_label(note.clone())
                            .text_color(tokens.text_muted)
                            .child(note.clone()),
                    )
                    .when_some(warning.clone(), |this, warning| {
                        this.child(
                            div()
                                .id("results-review-warning")
                                .test_support()
                                .role(Role::Alert)
                                .aria_label(warning.clone())
                                .px(scale::SPACE_SM)
                                .py(scale::SPACE_XS)
                                .bg(tokens.status_danger_soft)
                                .text_color(tokens.text_primary)
                                .child(warning),
                        )
                    })
                    .child(
                        Textarea::new(&text)
                            .readonly(true)
                            .accessibility_id("results-review-sql")
                            .h(scale::SIZE_VIEWER_HEIGHT),
                    ),
            )
            .ok_text(ok.clone())
            .ok_variant(if danger {
                ButtonVariant::Danger
            } else {
                ButtonVariant::Primary
            })
            .cancel_text(cancel.clone())
            .show_cancel(true)
            .on_ok(move |_, window, cx| {
                if let Some(apply) = apply.borrow_mut().take() {
                    // Apply once the dialog is gone, so focus is back where it was.
                    window.defer(cx, apply);
                }
                true
            })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn review(transaction: TransactionState, auto_commit: bool) -> Review {
        Review {
            table: "public.items".into(),
            counts: EditCounts {
                updated: 2,
                inserted: 1,
                deleted: 0,
            },
            sql: String::new(),
            session: SessionStatus {
                transaction,
                auto_commit,
            },
            protected: None,
        }
    }

    #[gpui_kit::test]
    fn the_review_says_how_the_transaction_ends(cx: &mut gpui_kit::TestAppContext) {
        cx.update(crate::init);
        cx.update(|cx| {
            let commits = review(TransactionState::Idle, true);
            assert!(commits.transaction_note(cx).contains("commits"));
            let manual = review(TransactionState::Idle, false);
            assert_ne!(manual.transaction_note(cx), commits.transaction_note(cx));
            let open = review(TransactionState::InTransaction, true);
            assert!(open.transaction_note(cx).contains("savepoint"));
            assert_eq!(
                commits.summary(cx).as_ref(),
                "2 rows updated, 1 row inserted, 0 rows deleted"
            );
            assert_eq!(commits.warning(cx), None);
            let mut production = review(TransactionState::Idle, true);
            production.protected = Some("Live".into());
            assert!(production.warning(cx).unwrap().contains("Live"));
            production.counts.deleted = 3;
            assert!(production.warning(cx).unwrap().contains("3 rows"));
        });
    }
}
