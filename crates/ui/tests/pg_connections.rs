//! The connection manager against a real PostgreSQL server: testing settings in the form,
//! saving and opening a connection with Enter, and asking for a password the server needs.
//! The UI runs headless; the connections are real.

// The harness and fake keychain below are helpers shared by the tests, which clippy doesn't count
// as test code; a failed setup step should fail the test loudly.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, ElementId, Entity, TestAppContext, Window};
use sextant_core::connection::{ConnectionProfile, ProfileId, SslMode};
use sextant_core::secret::Secret;
use sextant_pg::test_support::TestDatabase;
use sextant_pg::{ConnectParams, ConnectProblem, Encryption};
use sextant_store::keychain::{Keychain, KeychainError};
use sextant_store::profiles::PROFILES_FILE;
use sextant_ui::connections::{self, SessionState, TestStatus};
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
        cx.update(sextant_ui::init);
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

    fn state(&self, cx: &mut TestAppContext, id: &ProfileId) -> Option<SessionState> {
        cx.update(|cx| connections::manager(cx).read(cx).state(id).cloned())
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
