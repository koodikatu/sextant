//! The checks before SQL runs: when they ask, when they refuse, and that they follow the
//! `safety.confirm_destructive_statements` setting as it changes. Running the confirmed
//! statements on a real server is covered by `tests/pg_transactions.rs`.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, ElementId, TestAppContext};
use sextant_core::connection::Environment;

use super::*;

fn profile(environment: Option<Environment>, read_only: bool) -> ConnectionProfile {
    let mut profile = ConnectionProfile::new("Billing", "db.example.test");
    profile.environment = environment;
    profile.read_only = read_only;
    profile
}

fn prod() -> ConnectionProfile {
    profile(Some(Environment::Production), false)
}

const DESTRUCTIVE: &str = "SELECT 1; DROP TABLE public.orders, items; \
    TRUNCATE audit; DELETE FROM sessions; UPDATE users SET active = false; \
    ALTER TABLE invoices DROP COLUMN total";

#[gpui_kit::test]
fn only_protected_connections_ask_and_only_for_destructive_statements(cx: &mut TestAppContext) {
    cx.update(crate::init);
    cx.update(|cx| {
        let script = Script::new(DESTRUCTIVE);
        let Verdict::Confirm(found) = check(&prod(), &script, cx) else {
            panic!("a production connection asks")
        };
        assert_eq!(
            found.iter().map(|f| f.statement).collect::<Vec<_>>(),
            [1, 2, 3, 4, 5]
        );

        for environment in [
            None,
            Some(Environment::Development),
            Some(Environment::Staging),
        ] {
            assert_eq!(
                check(&profile(environment, false), &script, cx),
                Verdict::Run,
                "{environment:?}"
            );
        }
        let safe = Script::new(
            "DELETE FROM sessions WHERE expires < now(); \
             UPDATE users SET active = false WHERE id = 1; CREATE TABLE drops (id int)",
        );
        assert_eq!(check(&prod(), &safe, cx), Verdict::Run);
        assert_eq!(
            check(&prod(), &Script::new("SELECT * FROM orders"), cx),
            Verdict::Run
        );
    });
}

/// A staging connection the user marked protected.
fn protected_staging() -> ConnectionProfile {
    let mut profile = profile(Some(Environment::Staging), false);
    profile.protected = Some(true);
    profile
}

#[gpui_kit::test]
fn the_protected_mark_decides_and_overrides_the_environment(cx: &mut TestAppContext) {
    cx.update(crate::init);
    cx.update(|cx| {
        for sql in [
            "DROP TABLE public.orders",
            "TRUNCATE audit",
            "UPDATE users SET active = false",
            "DELETE FROM sessions",
        ] {
            let script = Script::new(sql);
            let Verdict::Confirm(found) = check(&protected_staging(), &script, cx) else {
                panic!("a staging connection marked protected asks before {sql}")
            };
            assert_eq!(found.len(), 1, "{sql}");
        }
        let safe = Script::new("DELETE FROM sessions WHERE expires < now()");
        assert_eq!(check(&protected_staging(), &safe, cx), Verdict::Run);

        // Any connection can be marked, even one without an environment.
        let mut untagged = profile(None, false);
        untagged.protected = Some(true);
        assert!(matches!(
            check(&untagged, &Script::new("TRUNCATE audit"), cx),
            Verdict::Confirm(_)
        ));

        // Production with the mark turned off runs without asking.
        let mut unprotected = prod();
        unprotected.protected = Some(false);
        assert_eq!(
            check(&unprotected, &Script::new(DESTRUCTIVE), cx),
            Verdict::Run
        );

        // The setting still turns every confirmation off.
        settings::update(cx, |settings| {
            settings.confirm_destructive_statements = false
        });
        assert_eq!(
            check(&protected_staging(), &Script::new("TRUNCATE audit"), cx),
            Verdict::Run
        );
    });
}

#[gpui_kit::test]
fn the_setting_turns_the_confirmation_off_and_on_at_once(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let script = Script::new("TRUNCATE audit");
    cx.update(|cx| {
        assert!(matches!(check(&prod(), &script, cx), Verdict::Confirm(_)));
        settings::update(cx, |settings| {
            settings.confirm_destructive_statements = false
        });
        assert_eq!(check(&prod(), &script, cx), Verdict::Run);
        settings::update(cx, |settings| {
            settings.confirm_destructive_statements = true
        });
        assert!(matches!(check(&prod(), &script, cx), Verdict::Confirm(_)));
    });
}

#[gpui_kit::test]
fn read_only_connections_refuse_what_would_make_them_writable(cx: &mut TestAppContext) {
    cx.update(crate::init);
    cx.update(|cx| {
        let read_only = profile(None, true);
        let script =
            Script::new("SELECT 1; SET default_transaction_read_only = off; BEGIN READ WRITE");
        assert_eq!(check(&read_only, &script, cx), Verdict::Refuse(vec![1, 2]));
        // Whatever the setting: it only concerns confirmations.
        settings::update(cx, |settings| {
            settings.confirm_destructive_statements = false
        });
        assert_eq!(check(&read_only, &script, cx), Verdict::Refuse(vec![1, 2]));
        // Writes themselves are left to the server, which refuses them.
        assert_eq!(
            check(&read_only, &Script::new("DROP TABLE orders"), cx),
            Verdict::Run
        );
        // The same statements are fine on a connection that isn't read-only.
        assert_eq!(check(&profile(None, false), &script, cx), Verdict::Run);
    });
}

#[gpui_kit::test]
fn each_statement_is_described_with_what_it_affects(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let found = script_dangers(&Script::new(DESTRUCTIVE));
    let lines: Vec<String> = cx.update(|cx| {
        found
            .iter()
            .map(|found| describe(found, cx).to_string())
            .collect()
    });
    insta::assert_snapshot!(lines.join("\n"));
}

struct Window1 {
    window: AnyWindowHandle,
}

impl Window1 {
    async fn open(cx: &mut TestAppContext) -> Self {
        cx.update(crate::init);
        let (window, _) = cx.update(crate::open_main_window).await.unwrap();
        Self { window }
    }

    /// Guards `sql` on `profile`; the returned flag says whether it ran.
    fn guard(
        &self,
        cx: &mut TestAppContext,
        profile: &ConnectionProfile,
        sql: &str,
    ) -> Rc<Cell<bool>> {
        let ran = Rc::new(Cell::new(false));
        let flag = ran.clone();
        let script = Script::new(sql);
        cx.update_window(self.window, |_, window, cx| {
            guard(profile, &script, window, cx, move |_, _| flag.set(true))
        })
        .unwrap();
        self.render(cx);
        ran
    }

    fn render(&self, cx: &mut TestAppContext) {
        cx.run_until_parked();
        cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    fn label(&self, cx: &mut TestAppContext, id: &str) -> Option<String> {
        cx.update_window(self.window, |_, window, _| {
            window
                .try_find(ElementId::Name(id.to_owned().into()))
                .and_then(|found| found.label().map(str::to_owned))
        })
        .unwrap()
    }

    fn shows(&self, cx: &mut TestAppContext, id: &str) -> bool {
        cx.update_window(self.window, |_, window, _| {
            window
                .try_find(ElementId::Name(id.to_owned().into()))
                .is_some()
        })
        .unwrap()
    }

    fn click(&self, cx: &mut TestAppContext, id: &str) {
        cx.update_window(self.window, |_, window, cx| {
            window.click(ElementId::Name(id.to_owned().into()), cx)
        })
        .unwrap();
        self.render(cx);
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        cx.simulate_keystrokes(self.window, keys);
        self.render(cx);
    }
}

#[gpui_kit::test]
async fn the_guard_runs_safe_statements_and_asks_before_destructive_ones(cx: &mut TestAppContext) {
    let app = Window1::open(cx).await;

    let ran = app.guard(cx, &prod(), "SELECT 1");
    assert!(ran.get(), "safe statements run at once");
    assert!(!app.shows(cx, "ok"));

    // Cancelling runs nothing.
    let ran = app.guard(cx, &prod(), "DELETE FROM sessions");
    assert!(app.shows(cx, "ok"), "the confirmation is open");
    assert!(!ran.get());
    app.press(cx, "escape");
    assert!(!app.shows(cx, "ok"));
    assert!(!ran.get());

    // Confirming runs them.
    let ran = app.guard(cx, &prod(), "DELETE FROM sessions");
    assert_eq!(app.label(cx, "ok").as_deref(), Some("Run them"));
    app.click(cx, "ok");
    assert!(ran.get());

    // A staging connection marked protected asks the same way.
    let ran = app.guard(cx, &protected_staging(), "TRUNCATE audit");
    assert!(app.shows(cx, "ok"), "the confirmation is open");
    assert!(!ran.get());
    app.click(cx, "ok");
    assert!(ran.get());

    // With the setting off, they run without asking.
    cx.update(|cx| {
        settings::update(cx, |settings| {
            settings.confirm_destructive_statements = false
        })
    });
    let ran = app.guard(cx, &prod(), "DELETE FROM sessions");
    assert!(ran.get());
    assert!(!app.shows(cx, "ok"));
}

#[gpui_kit::test]
async fn the_guard_refuses_to_lift_read_only(cx: &mut TestAppContext) {
    let app = Window1::open(cx).await;
    let ran = app.guard(
        cx,
        &profile(None, true),
        "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE",
    );
    assert!(!ran.get());
    assert!(!app.shows(cx, "ok"), "nothing to confirm: it is refused");
}
