//! The connection manager against a real PostgreSQL server: testing settings in the form,
//! saving and opening a connection with Enter, asking for a password the server needs,
//! reconnecting an open connection whose settings were edited, and disconnecting from anywhere
//! in the workspace. The UI runs headless; the
//! connections are real.

// The harness and fake keychain below are helpers shared by the tests, which clippy doesn't count
// as test code; a failed setup step should fail the test loudly.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, ElementId, Entity, TestAppContext, Window,
};
use sextant_core::connection::{ConnectionProfile, ProfileId, SslMode};
use sextant_core::secret::Secret;
use sextant_core::transaction::TransactionState;
use sextant_pg::sql::Script;
use sextant_pg::test_support::TestDatabase;
use sextant_pg::{ConnectParams, ConnectProblem, Connection, Encryption, Event};
use sextant_store::keychain::{Keychain, KeychainError};
use sextant_store::profiles::{PROFILES_FILE, PasswordChange};
use sextant_ui::connections::{self, SessionState, TestStatus};
use sextant_ui::prompts;
use sextant_ui::sql_editor::SqlEditor;
use sextant_ui::workspace::{Area, Workspace};
use tempfile::TempDir;

/// An in-memory keychain whose entries the test can read.
#[derive(Clone, Default)]
struct FakeKeychain(Arc<Mutex<HashMap<String, Secret>>>);

impl FakeKeychain {
    fn password(&self, id: &ProfileId) -> Option<String> {
        let entries = self.0.lock().unwrap();
        entries.get(id.as_str()).map(|s| s.expose().to_owned())
    }
}

impl Keychain for FakeKeychain {
    fn get(&self, account: &str) -> Result<Option<Secret>, KeychainError> {
        Ok(self.0.lock().unwrap().get(account).cloned())
    }

    fn set(&self, account: &str, secret: &Secret) -> Result<(), KeychainError> {
        self.0
            .lock()
            .unwrap()
            .insert(account.into(), secret.clone());
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<(), KeychainError> {
        self.0.lock().unwrap().remove(account);
        Ok(())
    }
}

/// A test database, with the Tokio runtime its container needs while it lives.
struct Database {
    runtime: tokio::runtime::Runtime,
    db: Option<TestDatabase>,
}

impl Database {
    fn create() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let db = runtime.block_on(TestDatabase::create()).unwrap();
        Self {
            runtime,
            db: Some(db),
        }
    }

    fn params(&self) -> ConnectParams {
        self.db.as_ref().unwrap().connect_params()
    }

    /// The database as a libpq keyword/value string, with `password` and `database` in place of
    /// the real ones when given.
    fn conninfo(&self, password: Option<&str>, database: Option<&str>) -> String {
        let params = self.params();
        let real = params.password.as_ref().map(|p| p.expose().to_owned());
        let password = password.map(str::to_owned).or(real).unwrap_or_default();
        let quote = |value: &str| format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"));
        format!(
            "host={} port={} dbname={} user={} password={} sslmode=disable",
            quote(&params.host),
            params.port,
            quote(database.unwrap_or(&params.database)),
            quote(&params.user),
            quote(&password),
        )
    }

    /// The database as a saved profile, without a password.
    fn profile(&self, name: &str) -> ConnectionProfile {
        let params = self.params();
        let mut profile = ConnectionProfile::new(name, params.host.clone());
        profile.port = params.port;
        profile.database = params.database.clone();
        profile.user = params.user.clone();
        profile.tls.mode = SslMode::Disable;
        profile
    }

    /// How many rows of `table` another session sees: only committed ones.
    fn committed_rows(&self, table: &str) -> i64 {
        let db = self.db.as_ref().unwrap();
        self.runtime.block_on(async {
            let client = db.connect().await.unwrap();
            client
                .query_one(&format!("SELECT count(*) FROM {table}"), &[])
                .await
                .unwrap()
                .get(0)
        })
    }

    fn password(&self) -> String {
        self.params()
            .password
            .map(|p| p.expose().to_owned())
            .unwrap_or_default()
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        // The container, when the test started one, is removed inside its runtime.
        let db = self.db.take();
        self.runtime.block_on(async move { drop(db) });
    }
}

struct Harness {
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
    keychain: FakeKeychain,
    _dir: TempDir,
}

impl Harness {
    async fn open(cx: &mut TestAppContext) -> Self {
        // Connections run on the pg crate's own threads; the test waits for them.
        cx.executor().allow_parking();
        cx.update(|cx| {
            sextant_ui::init(cx);
            // Questions show in Sextant's prompt, as on Linux.
            sextant_ui::prompts::use_themed_prompts(cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let keychain = FakeKeychain::default();
        let shared = keychain.clone();
        let path = dir.path().join(PROFILES_FILE);
        cx.update(|cx| connections::load(path, move || shared, cx))
            .await;
        let (window, workspace) = cx.update(sextant_ui::open_main_window).await.unwrap();
        let harness = Self {
            window,
            workspace,
            keychain,
            _dir: dir,
        };
        harness.render(cx);
        harness
    }

    fn render(&self, cx: &mut TestAppContext) {
        cx.run_until_parked();
        cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    fn window<R>(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        cx.update_window(self.window, |_, window, cx| f(window, cx))
            .unwrap()
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        cx.simulate_keystrokes(self.window, keys);
        self.render(cx);
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        self.window(cx, |window, cx| window.input(text, cx));
        self.render(cx);
    }

    fn click(&self, cx: &mut TestAppContext, id: &str) {
        let id = element(id);
        self.window(cx, |window, cx| window.click(id, cx));
        self.render(cx);
    }

    fn label(&self, cx: &mut TestAppContext, id: &str) -> Option<String> {
        let id = element(id);
        self.window(cx, |window, _| {
            window
                .try_find(id)
                .and_then(|found| found.label().map(str::to_owned))
        })
    }

    /// The answer that rolls back, of the warning about an open transaction that the window's
    /// prompt shows, if it shows one.
    fn warning(&self, cx: &mut TestAppContext) -> Option<String> {
        self.window(cx, |window, _| {
            window
                .try_find(prompts::answer_id(0))
                .and_then(|found| found.label().map(str::to_owned))
        })
    }

    /// Answers the warning about an open transaction by rolling back.
    fn roll_back(&self, cx: &mut TestAppContext) {
        self.window(cx, |window, cx| window.click(prompts::answer_id(0), cx));
        self.render(cx);
    }

    fn shows(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let id = element(id);
        self.window(cx, |window, _| window.try_find(id).is_some())
    }

    async fn create(&self, cx: &mut TestAppContext, profile: ConnectionProfile) -> ProfileId {
        let creating = cx.update(|cx| {
            connections::manager(cx).update(cx, |manager, cx| manager.create(profile, None, cx))
        });
        let id = creating.await.unwrap();
        self.render(cx);
        id
    }

    /// Saves `profile` with the database's password, opens its connection in this window and
    /// waits until it is open.
    async fn connect(
        &self,
        cx: &mut TestAppContext,
        db: &Database,
        profile: ConnectionProfile,
    ) -> (ProfileId, Arc<Connection>) {
        let password = Some(Secret::new(db.password()));
        let creating = cx.update(|cx| {
            connections::manager(cx).update(cx, |manager, cx| manager.create(profile, password, cx))
        });
        let id = creating.await.unwrap();
        let origin = Some(self.window);
        let opening = cx.update(|cx| {
            connections::manager(cx)
                .update(cx, |manager, cx| manager.open(id.clone(), None, origin, cx))
        });
        opening.await;
        self.render(cx);
        let connection = match self.state(cx, &id) {
            Some(SessionState::Open(connection)) => Some(connection),
            _ => None,
        };
        // The connection opened.
        let connection = connection.unwrap();
        assert!(self.shows(cx, "connection-tab"));
        (id, connection)
    }

    /// Opens the form of the saved connection `id`, changes it with `change`, and saves it
    /// with `keys`.
    fn edit(
        &self,
        cx: &mut TestAppContext,
        id: &ProfileId,
        keys: &str,
        change: impl FnOnce(
            &mut connections::ConnectionEditor,
            &mut Window,
            &mut Context<connections::ConnectionEditor>,
        ),
    ) {
        self.window(cx, |window, cx| {
            let editor = connections::open_editor(Some(id.clone()), window, cx).unwrap();
            editor.update(cx, |editor, cx| change(editor, window, cx));
        });
        self.render(cx);
        self.press(cx, keys);
        assert!(!self.shows(cx, "connection-editor"), "the form closed");
    }

    /// Whether `id`'s open connection uses settings that are no longer the saved ones.
    fn is_outdated(&self, cx: &mut TestAppContext, id: &ProfileId) -> bool {
        cx.update(|cx| connections::manager(cx).read(cx).is_outdated(id))
    }

    fn state(&self, cx: &mut TestAppContext, id: &ProfileId) -> Option<SessionState> {
        cx.update(|cx| connections::manager(cx).read(cx).state(id).cloned())
    }

    /// Runs the command labeled `label` from the command palette, from where focus is.
    fn run_command(&self, cx: &mut TestAppContext, label: &str) {
        self.press(cx, "secondary-shift-p");
        self.type_text(cx, label);
        self.press(cx, "enter");
    }

    /// The area of the workspace that has focus.
    fn focused_area(&self, cx: &mut TestAppContext) -> Option<Area> {
        let workspace = self.workspace.clone();
        self.window(cx, |window, cx| workspace.read(cx).focused_area(window, cx))
    }

    /// The saved connection of the active tab.
    fn active_connection(&self, cx: &mut TestAppContext) -> Option<ProfileId> {
        let workspace = self.workspace.clone();
        self.window(cx, |_, cx| workspace.read(cx).active_connection(cx))
    }

    /// Opens the connection `id` again in this window and waits until it is open.
    async fn reopen(&self, cx: &mut TestAppContext, id: &ProfileId) -> Arc<Connection> {
        let origin = Some(self.window);
        let opening = cx.update(|cx| {
            connections::manager(cx)
                .update(cx, |manager, cx| manager.open(id.clone(), None, origin, cx))
        });
        opening.await;
        self.render(cx);
        let connection = match self.state(cx, id) {
            Some(SessionState::Open(connection)) => Some(connection),
            _ => None,
        };
        connection.unwrap()
    }

    fn only_profile(&self, cx: &mut TestAppContext) -> ProfileId {
        cx.update(|cx| {
            let manager = connections::manager(cx);
            let profiles = manager.read(cx).profiles();
            assert_eq!(profiles.len(), 1);
            profiles[0].id.clone()
        })
    }
}

fn element(id: &str) -> ElementId {
    ElementId::Name(id.to_owned().into())
}

/// Waits until `done` holds for `entity`, re-checking each time the entity changes.
async fn wait_until<T: 'static>(
    cx: &mut TestAppContext,
    entity: &Entity<T>,
    mut done: impl FnMut(&T, &App) -> bool,
) {
    let (changed, mut changes) = tokio::sync::mpsc::unbounded_channel();
    let _observing = cx.update(|cx| {
        cx.observe(entity, move |_, _| {
            changed.send(()).ok();
        })
    });
    loop {
        cx.run_until_parked();
        if cx.update(|cx| done(entity.read(cx), cx)) {
            return;
        }
        changes.recv().await;
    }
}

/// Waits until `id`'s connection is open in a session other than the server process
/// `before`, and returns it.
async fn wait_for_reconnect(
    cx: &mut TestAppContext,
    id: &ProfileId,
    before: u32,
) -> Arc<Connection> {
    let manager = cx.update(|cx| connections::manager(cx));
    wait_until(cx, &manager, |manager, _| {
        matches!(
            manager.state(id),
            Some(SessionState::Open(open)) if open.user().process_id() != before
        )
    })
    .await;
    let connection = match cx.update(|cx| manager.read(cx).state(id).cloned()) {
        Some(SessionState::Open(connection)) => Some(connection),
        _ => None,
    };
    connection.unwrap()
}

/// Runs `sql` on `connection`'s user session to the end.
async fn run(connection: &Connection, sql: &str) {
    let mut execution = connection.user().execute(Script::new(sql));
    while let Some(event) = execution.next().await {
        if let Event::Finished { result, .. } = event {
            assert!(result.is_ok(), "{sql}");
        }
    }
}

/// Waits until `id`'s transaction state, as the manager follows it, is `state`.
async fn wait_for_transaction(cx: &mut TestAppContext, id: &ProfileId, state: TransactionState) {
    let manager = cx.update(|cx| connections::manager(cx));
    wait_until(cx, &manager, |manager, _| {
        manager
            .transaction(id)
            .is_some_and(|status| status.state == state && status.ending.is_none())
    })
    .await;
}

/// Waits until the connection `id` is no longer connecting.
async fn wait_for_connection(cx: &mut TestAppContext, id: &ProfileId) {
    let manager = cx.update(|cx| connections::manager(cx));
    wait_until(cx, &manager, |manager, _| {
        !matches!(manager.state(id), Some(SessionState::Connecting))
    })
    .await;
}

#[gpui_kit::test]
async fn testing_the_form_reports_the_server_or_says_what_to_fix(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let editor = app.window(cx, |window, cx| {
        connections::open_editor(None, window, cx).unwrap()
    });
    app.render(cx);

    let run_test = async |cx: &mut TestAppContext, conninfo: String| {
        app.window(cx, |window, cx| {
            editor.update(cx, |editor, cx| {
                editor.paste_uri(&conninfo, window, cx);
                editor.test(window, cx);
            })
        });
        wait_until(cx, &editor, |editor, _| {
            !matches!(editor.test_status(), TestStatus::Running)
        })
        .await;
        app.render(cx);
        let status = cx.update(|cx| editor.read(cx).test_status().clone());
        (
            status,
            app.label(cx, "connection-test-status").unwrap_or_default(),
        )
    };

    let (status, label) = run_test(cx, db.conninfo(None, None)).await;
    let TestStatus::Passed {
        server_version,
        encryption,
    } = status
    else {
        panic!("the test connected: {status:?}")
    };
    assert!(!server_version.is_empty());
    assert_eq!(encryption, Encryption::None);
    assert!(
        label.starts_with(&format!("Connected to PostgreSQL {server_version}.")),
        "{label}"
    );
    assert!(label.contains("Not encrypted"), "{label}");
    // Testing doesn't save anything.
    assert!(cx.update(|cx| connections::manager(cx).read(cx).profiles().is_empty()));

    let (status, label) = run_test(cx, db.conninfo(Some("not-the-password"), None)).await;
    assert!(
        matches!(&status, TestStatus::Failed(f) if f.problem() == ConnectProblem::WrongPassword),
        "{status:?}"
    );
    assert!(label.starts_with("Wrong user name or password"), "{label}");
    assert!(
        label.contains("Server: "),
        "the server's own message: {label}"
    );

    let (status, label) = run_test(cx, db.conninfo(None, Some("no_such_database"))).await;
    assert!(
        matches!(&status, TestStatus::Failed(f) if f.problem() == ConnectProblem::UnknownDatabase),
        "{status:?}"
    );
    assert!(
        label.starts_with("The database \"no_such_database\" doesn't exist"),
        "{label}"
    );
}

#[gpui_kit::test]
async fn enter_saves_a_new_connection_opens_it_and_shows_it_everywhere(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx).await;

    app.press(cx, "secondary-shift-n");
    app.type_text(cx, &db.conninfo(None, None));
    app.click(cx, "connection-field-name");
    app.press(cx, "secondary-a");
    app.type_text(cx, "Shop");
    app.press(cx, "enter");
    assert!(!app.shows(cx, "connection-editor"));

    let id = app.only_profile(cx);
    wait_for_connection(cx, &id).await;
    app.render(cx);
    let Some(SessionState::Open(connection)) = app.state(cx, &id) else {
        panic!("the connection opened: {:?}", app.state(cx, &id).is_some())
    };
    assert_eq!(app.keychain.password(&id), Some(db.password()));

    // The tab is open and active, and the list and the status bar show the connection.
    let version = connection.server_version().to_owned();
    assert_eq!(
        app.label(cx, "connection-tab-status"),
        Some(format!("Connected to PostgreSQL {version}."))
    );
    assert_eq!(
        app.label(cx, &format!("connection-{id}-state")).as_deref(),
        Some("Connected")
    );
    assert_eq!(
        app.label(cx, "workspace-status-bar").as_deref(),
        Some("Shop, Connected, not encrypted, Auto-commit")
    );
    let active = app.window(cx, |_, cx| app.workspace.read(cx).active_connection(cx));
    assert_eq!(active, Some(id.clone()));

    // Opening it again from the list activates the same tab, connected.
    cx.update_window(app.window, |_, window, cx| {
        app.workspace.update(cx, |workspace, cx| {
            workspace.focus_area(Area::Sidebar, window, cx)
        })
    })
    .unwrap();
    app.press(cx, "enter");
    app.render(cx);
    assert_eq!(
        app.window(cx, |_, cx| app.workspace.read(cx).tab_count()),
        1
    );

    // Disconnecting closes it.
    app.click(cx, "connection-tab-disconnect");
    assert!(app.state(cx, &id).is_none());
    assert_eq!(
        app.label(cx, "connection-tab-status").as_deref(),
        Some("Not connected.")
    );
    drop(connection);
}

#[gpui_kit::test]
async fn a_password_the_server_asks_for_is_prompted_and_kept_for_the_session(
    cx: &mut TestAppContext,
) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let mut profile = db.profile("Shop");
    profile.save_password = false;
    let id = app.create(cx, profile).await;

    // Enter on the selected connection opens it; the server asks for a password.
    cx.update_window(app.window, |_, window, cx| {
        app.workspace.update(cx, |workspace, cx| {
            workspace.focus_area(Area::Sidebar, window, cx)
        })
    })
    .unwrap();
    app.press(cx, "enter");
    wait_for_connection(cx, &id).await;
    app.render(cx);
    assert!(app.shows(cx, "connection-password-prompt"));

    // A wrong password fails, and the notification says what to check.
    app.type_text(cx, "not-the-password");
    app.press(cx, "enter");
    wait_for_connection(cx, &id).await;
    app.render(cx);
    assert!(!app.shows(cx, "connection-password-prompt"));
    let failure = app.label(cx, "connection-failure").unwrap_or_default();
    assert!(
        failure.contains("The server doesn't say which"),
        "{failure}"
    );
    assert!(
        matches!(app.state(cx, &id), Some(SessionState::Failed(f)) if f.problem() == ConnectProblem::WrongPassword)
    );
    assert_eq!(
        app.label(cx, &format!("connection-{id}-state")).as_deref(),
        Some("Not connected: the last attempt failed")
    );

    // The right one opens it. It is kept for the session, not in the keychain.
    app.window(cx, |window, cx| {
        connections::open_password_prompt(id.clone(), window, cx)
    });
    app.render(cx);
    app.type_text(cx, &db.password());
    app.press(cx, "enter");
    wait_for_connection(cx, &id).await;
    app.render(cx);
    assert!(matches!(app.state(cx, &id), Some(SessionState::Open(_))));
    assert!(app.shows(cx, "connection-tab"));
    app.render(cx);
    assert_eq!(app.keychain.password(&id), None);

    // Reopening uses the kept password without asking.
    cx.update(|cx| connections::manager(cx).update(cx, |m, cx| m.disconnect(&id, cx)));
    let opening = cx.update(|cx| {
        connections::manager(cx).update(cx, |m, cx| m.open(id.clone(), None, None, cx))
    });
    opening.await;
    app.render(cx);
    assert!(matches!(app.state(cx, &id), Some(SessionState::Open(_))));
    assert!(!app.shows(cx, "connection-password-prompt"));
}

#[gpui_kit::test]
async fn editing_an_open_connection_offers_to_reconnect_with_the_new_settings(
    cx: &mut TestAppContext,
) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let (id, before) = app.connect(cx, &db, db.profile("Shop")).await;
    assert!(!before.user().is_read_only());

    // A new name applies to the open connection at once: nothing to reconnect.
    app.window(cx, |window, cx| {
        connections::open_editor(Some(id.clone()), window, cx).unwrap();
    });
    app.render(cx);
    app.click(cx, "connection-field-name");
    app.press(cx, "secondary-a");
    app.type_text(cx, "Orders");
    app.press(cx, "secondary-s");
    assert!(!app.shows(cx, "connection-editor"));
    assert!(!app.is_outdated(cx, &id));
    assert!(!app.shows(cx, "connection-tab-outdated"));
    assert!(!app.shows(cx, "connection-outdated-reconnect"));
    assert_eq!(
        app.label(cx, "connection-tab-reconnect").as_deref(),
        Some("Reconnect")
    );
    assert_eq!(
        app.label(cx, "connection-tab-banner").as_deref(),
        Some("Orders")
    );

    // Read-only is set when the session starts: the open one keeps the old setting, and says
    // so on its tab and in a notification.
    app.edit(cx, &id, "secondary-s", |editor, _, cx| {
        editor.set_read_only(true, cx)
    });
    assert!(app.is_outdated(cx, &id));
    assert_eq!(
        app.label(cx, "connection-tab-outdated").as_deref(),
        Some(
            "The settings were changed. This connection still uses the ones it was opened \
             with until it reconnects."
        )
    );
    assert_eq!(
        app.label(cx, "connection-tab-reconnect").as_deref(),
        Some("Reconnect now")
    );
    assert_eq!(
        app.label(cx, "connection-outdated-reconnect").as_deref(),
        Some("Reconnect now")
    );
    assert!(
        matches!(app.state(cx, &id), Some(SessionState::Open(open)) if Arc::ptr_eq(&open, &before))
    );

    // Changing it back needs no reconnect any more.
    app.edit(cx, &id, "secondary-s", |editor, _, cx| {
        editor.set_read_only(false, cx)
    });
    assert!(!app.is_outdated(cx, &id));
    assert!(!app.shows(cx, "connection-tab-outdated"));
    app.edit(cx, &id, "secondary-s", |editor, _, cx| {
        editor.set_read_only(true, cx)
    });

    // The notification's action reconnects with the saved settings, at once: no transaction
    // is open. The notification slides in from above the window first.
    cx.executor().advance_clock(Duration::from_secs(1));
    app.render(cx);
    app.click(cx, "connection-outdated-reconnect");
    assert!(app.warning(cx).is_none(), "nothing to warn about");
    let after = wait_for_reconnect(cx, &id, before.user().process_id()).await;
    app.render(cx);
    assert!(after.user().is_read_only());
    assert!(!app.is_outdated(cx, &id));
    assert!(!app.shows(cx, "connection-tab-outdated"));
    assert_eq!(
        app.label(cx, "connection-tab-reconnect").as_deref(),
        Some("Reconnect")
    );
}

#[gpui_kit::test]
async fn reconnecting_for_new_settings_asks_before_closing_an_open_transaction(
    cx: &mut TestAppContext,
) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let (id, before) = app.connect(cx, &db, db.profile("Shop")).await;
    run(&before, "CREATE TABLE notes (id int)").await;
    run(&before, "BEGIN; INSERT INTO notes VALUES (1)").await;
    wait_for_transaction(cx, &id, TransactionState::InTransaction).await;

    // A new password is only used by the next session.
    let profile = cx.update(|cx| connections::manager(cx).read(cx).profile(&id).cloned());
    let updating = cx.update(|cx| {
        connections::manager(cx).update(cx, |manager, cx| {
            let password = PasswordChange::Set(Secret::new(db.password()));
            manager.update(id.clone(), profile.unwrap(), password, cx)
        })
    });
    updating.await.unwrap();
    app.render(cx);
    assert!(app.is_outdated(cx, &id));
    assert!(app.shows(cx, "connection-tab-outdated"));

    // Save and connect on an open connection reconnects it, but asks first: cancelling keeps
    // the session and its transaction.
    app.edit(cx, &id, "secondary-enter", |editor, _, cx| {
        editor.set_read_only(true, cx)
    });
    assert_eq!(app.warning(cx).as_deref(), Some("Roll back and reconnect"));
    app.press(cx, "escape");
    assert!(app.warning(cx).is_none());
    assert!(
        matches!(app.state(cx, &id), Some(SessionState::Open(open)) if Arc::ptr_eq(&open, &before))
    );
    assert_eq!(before.user().transaction(), TransactionState::InTransaction);
    assert!(app.is_outdated(cx, &id));

    // The Reconnect command asks too; confirming rolls back and reconnects with the new
    // settings.
    cx.update_window(app.window, |_, window, cx| {
        app.workspace.update(cx, |workspace, cx| {
            workspace.focus_area(Area::Sidebar, window, cx)
        })
    })
    .unwrap();
    app.press(cx, "secondary-shift-r");
    assert_eq!(app.warning(cx).as_deref(), Some("Roll back and reconnect"));
    app.roll_back(cx);
    let after = wait_for_reconnect(cx, &id, before.user().process_id()).await;
    app.render(cx);
    assert!(after.user().is_read_only());
    assert_eq!(after.user().transaction(), TransactionState::Idle);
    assert!(!app.is_outdated(cx, &id));
    assert!(!app.shows(cx, "connection-tab-outdated"));
    assert_eq!(db.committed_rows("notes"), 0);
}

#[gpui_kit::test]
async fn disconnect_closes_the_active_tabs_connection_wherever_focus_is(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let (id, connection) = app.connect(cx, &db, db.profile("Shop")).await;
    run(&connection, "CREATE TABLE notes (id int)").await;
    run(&connection, "BEGIN; INSERT INTO notes VALUES (1)").await;
    wait_for_transaction(cx, &id, TransactionState::InTransaction).await;

    // From a SQL editor of the connection, with the editor focused, Disconnect asks first:
    // cancelling keeps the session and its transaction.
    app.press(cx, "secondary-n");
    let editor = app.workspace.read_with(cx, |workspace, _| {
        workspace.tabs_of::<SqlEditor>().last().unwrap()
    });
    editor.update(cx, |editor, cx| editor.set_connection(Some(id.clone()), cx));
    app.render(cx);
    assert_eq!(app.focused_area(cx), Some(Area::Editor));
    assert_eq!(app.active_connection(cx), Some(id.clone()));
    app.run_command(cx, "Disconnect");
    assert_eq!(app.warning(cx).as_deref(), Some("Roll back and disconnect"));
    app.press(cx, "escape");
    assert!(app.warning(cx).is_none());
    assert!(
        matches!(app.state(cx, &id), Some(SessionState::Open(open)) if Arc::ptr_eq(&open, &connection))
    );
    assert_eq!(
        connection.user().transaction(),
        TransactionState::InTransaction
    );

    // Confirming rolls back and disconnects.
    app.run_command(cx, "Disconnect");
    app.roll_back(cx);
    let manager = cx.update(|cx| connections::manager(cx));
    wait_until(cx, &manager, |manager, _| manager.state(&id).is_none()).await;
    app.render(cx);
    assert_eq!(db.committed_rows("notes"), 0);
    drop(connection);

    // From the sidebar, with nothing to roll back, it disconnects at once.
    let connection = app.reopen(cx, &id).await;
    cx.update_window(app.window, |_, window, cx| {
        app.workspace.update(cx, |workspace, cx| {
            workspace.focus_area(Area::Sidebar, window, cx)
        })
    })
    .unwrap();
    app.render(cx);
    assert_eq!(app.focused_area(cx), Some(Area::Sidebar));
    assert_eq!(app.active_connection(cx), Some(id.clone()));
    app.run_command(cx, "Disconnect");
    assert!(app.warning(cx).is_none(), "nothing to warn about");
    wait_until(cx, &manager, |manager, _| manager.state(&id).is_none()).await;
    drop(connection);
}
