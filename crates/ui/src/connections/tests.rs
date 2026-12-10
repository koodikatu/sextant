//! Headless UI tests of the connection manager: the list, the form, the tab and the status bar,
//! driven through the keyboard and the mouse as a user would. Connecting to a server is covered
//! by the integration tests in `tests/pg_connections.rs`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, Context, ElementId, Entity, TestAppContext, Window};
use sextant_core::connection::{ConnectionProfile, Environment, ProfileColor, ProfileId, SslMode};
use sextant_core::secret::Secret;
use sextant_store::keychain::{Keychain, KeychainError};
use sextant_store::profiles::{PROFILES_FILE, PasswordChange};
use tempfile::TempDir;

use super::*;
use crate::theme::Palette;
use crate::workspace::{Area, Workspace};

/// An in-memory keychain. Clones share their entries, so a test can look inside after handing
/// one to the store.
#[derive(Clone, Default)]
struct FakeKeychain(Arc<Mutex<HashMap<String, Secret>>>);

impl FakeKeychain {
    fn password(&self, id: &ProfileId) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id.as_str())
            .map(|secret| secret.expose().to_owned())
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

struct Harness {
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
    keychain: FakeKeychain,
    dir: TempDir,
}

impl Harness {
    /// The app with an empty profile file.
    async fn open(cx: &mut TestAppContext) -> Self {
        Self::open_with(cx, |_| {}).await
    }

    /// The app, with the profile file prepared by `prepare` before it is read.
    async fn open_with(cx: &mut TestAppContext, prepare: impl FnOnce(&std::path::Path)) -> Self {
        cx.update(crate::init);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PROFILES_FILE);
        prepare(&path);
        let keychain = FakeKeychain::default();
        let shared = keychain.clone();
        cx.update(|cx| load(path, move || shared, cx)).await;
        let (window, workspace) = cx.update(crate::open_main_window).await.unwrap();
        let harness = Self {
            window,
            workspace,
            keychain,
            dir,
        };
        harness.render(cx);
        harness
    }

    fn render(&self, cx: &mut TestAppContext) {
        cx.run_until_parked();
        cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        cx.simulate_keystrokes(self.window, keys);
        self.render(cx);
    }

    fn click(&self, cx: &mut TestAppContext, id: &str) {
        cx.update_window(self.window, |_, window, cx| window.click(element(id), cx))
            .unwrap();
        self.render(cx);
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        cx.update_window(self.window, |_, window, cx| window.input(text, cx))
            .unwrap();
        self.render(cx);
    }

    fn window<R>(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        cx.update_window(self.window, |_, window, cx| f(window, cx))
            .unwrap()
    }

    fn workspace<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let workspace = self.workspace.clone();
        let result = self.window(cx, |window, cx| {
            workspace.update(cx, |workspace, cx| f(workspace, window, cx))
        });
        self.render(cx);
        result
    }

    fn shows(&self, cx: &mut TestAppContext, id: &str) -> bool {
        self.window(cx, |window, _| window.try_find(element(id)).is_some())
    }

    fn label(&self, cx: &mut TestAppContext, id: &str) -> Option<String> {
        self.window(cx, |window, _| {
            window
                .try_find(element(id))
                .and_then(|found| found.label().map(str::to_owned))
        })
    }

    fn value(&self, cx: &mut TestAppContext, id: &str) -> Option<String> {
        self.window(cx, |window, _| {
            window
                .try_find(element(id))
                .and_then(|found| found.value().map(str::to_owned))
        })
    }

    fn focused(&self, cx: &mut TestAppContext, id: &str) -> bool {
        self.window(cx, |window, _| {
            window.find(element(id)).focused() == Some(true)
        })
    }

    /// Saves a profile through the manager, as an earlier session would have.
    async fn create(
        &self,
        cx: &mut TestAppContext,
        profile: ConnectionProfile,
        password: Option<&str>,
    ) -> ProfileId {
        let creating = cx.update(|cx| {
            manager(cx).update(cx, |manager, cx| {
                manager.create(profile, password.map(Secret::new), cx)
            })
        });
        let id = creating.await.unwrap();
        self.render(cx);
        id
    }

    fn profiles(&self, cx: &mut TestAppContext) -> Vec<(ProfileId, ConnectionProfile)> {
        cx.update(|cx| {
            manager(cx)
                .read(cx)
                .profiles()
                .iter()
                .map(|saved| (saved.id.clone(), saved.profile.clone()))
                .collect()
        })
    }

    fn list(&self, cx: &mut TestAppContext) -> Entity<ConnectionList> {
        self.workspace(cx, |workspace, _, _| workspace.connection_list().clone())
    }

    fn selected(&self, cx: &mut TestAppContext) -> Option<ProfileId> {
        let list = self.list(cx);
        cx.update(|cx| list.read(cx).selected(cx))
    }

    fn shown_names(&self, cx: &mut TestAppContext) -> Vec<String> {
        let list = self.list(cx);
        cx.update(|cx| list.read(cx).shown_names(cx))
    }

    fn focus_list(&self, cx: &mut TestAppContext) {
        self.workspace(cx, |workspace, window, cx| {
            workspace.focus_area(Area::Sidebar, window, cx)
        });
    }
}

/// The element id `id`, for ids built at run time.
fn element(id: &str) -> ElementId {
    ElementId::Name(id.to_owned().into())
}

fn profile(name: &str, host: &str) -> ConnectionProfile {
    let mut profile = ConnectionProfile::new(name, host);
    profile.user = "app".into();
    profile.database = "shop".into();
    profile
}

#[gpui_kit::test]
async fn a_connection_is_created_from_a_pasted_uri_with_the_keyboard_only(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    assert!(app.shows(cx, "workspace-sidebar-new-connection"));

    app.press(cx, "secondary-shift-n");
    assert!(app.shows(cx, "connection-editor"));
    assert!(
        app.focused(cx, "connection-uri"),
        "a new connection starts at the URI field"
    );
    assert_eq!(
        app.value(cx, "connection-field-host").as_deref(),
        Some(form::DEFAULT_HOST)
    );

    app.type_text(
        cx,
        "postgresql://reporter:s3cret@db.example.test:5433/sales?sslmode=require",
    );
    assert_eq!(
        app.label(cx, "connection-uri-status").as_deref(),
        Some("Filled in from the URI, including the password.")
    );
    for (field, value) in [
        (
            "connection-field-name",
            "reporter@db.example.test:5433/sales",
        ),
        ("connection-field-host", "db.example.test"),
        ("connection-field-port", "5433"),
        ("connection-field-database", "sales"),
        ("connection-field-user", "reporter"),
    ] {
        assert_eq!(app.value(cx, field).as_deref(), Some(value), "{field}");
    }
    let sslmode = format!("connection-sslmode-{}", SslMode::Require);
    assert_eq!(
        app.window(cx, |window, _| window.find(element(&sslmode)).checked()),
        Some(true)
    );

    app.press(cx, "secondary-s");
    assert!(
        !app.shows(cx, "connection-editor"),
        "saving closes the form"
    );

    let profiles = app.profiles(cx);
    let [(id, saved)] = profiles.as_slice() else {
        panic!("one profile saved: {profiles:?}")
    };
    assert_eq!(saved.name, "reporter@db.example.test:5433/sales");
    assert_eq!(saved.host, "db.example.test");
    assert_eq!(saved.port, 5433);
    assert_eq!(saved.tls.mode, SslMode::Require);
    assert!(saved.save_password);
    assert_eq!(app.keychain.password(id).as_deref(), Some("s3cret"));
    assert!(
        std::fs::read_to_string(app.dir.path().join(PROFILES_FILE))
            .unwrap()
            .contains("db.example.test")
    );

    // The sidebar now lists it, selected.
    assert_eq!(app.shown_names(cx), ["reporter@db.example.test:5433/sales"]);
    assert_eq!(app.selected(cx).as_ref(), Some(id));
}

#[gpui_kit::test]
async fn problems_show_under_their_fields_and_nothing_is_saved(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    app.press(cx, "secondary-shift-n");

    // Typing in a field shows its problem at once.
    app.click(cx, "connection-field-port");
    app.press(cx, "secondary-a");
    app.type_text(cx, "70000");
    assert_eq!(
        app.label(cx, "connection-field-port-problem").as_deref(),
        Some("Enter a port from 1 to 65535.")
    );
    assert!(!app.shows(cx, "connection-field-host-problem"));

    app.click(cx, "connection-field-host");
    app.press(cx, "secondary-a");
    app.press(cx, "backspace");
    app.press(cx, "secondary-s");
    assert!(app.shows(cx, "connection-editor"), "the form stays open");
    assert_eq!(
        app.label(cx, "connection-field-host-problem").as_deref(),
        Some("Required.")
    );
    assert!(app.profiles(cx).is_empty());

    // A secret in the other parameters opens the advanced section to show where the problem is.
    app.click(cx, "connection-field-host");
    app.type_text(cx, "db.example.test");
    app.click(cx, "connection-field-port");
    app.press(cx, "secondary-a");
    app.type_text(cx, "5432");
    assert!(!app.shows(cx, "connection-field-options"));
    app.click(cx, "connection-advanced");
    app.click(cx, "connection-field-options");
    app.type_text(cx, "password=hunter2");
    app.click(cx, "connection-advanced");
    assert!(!app.shows(cx, "connection-field-options"));
    app.press(cx, "secondary-s");
    assert!(app.shows(cx, "connection-field-options"));
    assert_eq!(
        app.label(cx, "connection-field-options-problem").as_deref(),
        Some("\"password\" holds a secret: use the password field instead.")
    );
    assert!(app.profiles(cx).is_empty());

    // An unreadable URI says so, and changes nothing.
    app.click(cx, "connection-uri");
    app.type_text(cx, "mysql://nope");
    assert_eq!(
        app.label(cx, "connection-uri-status").as_deref(),
        Some("This is not a connection URI or keyword=value string that can be read.")
    );
    assert_eq!(
        app.value(cx, "connection-field-host").as_deref(),
        Some("db.example.test")
    );

    app.press(cx, "escape");
    assert!(
        !app.shows(cx, "connection-editor"),
        "escape closes the form"
    );
}

#[gpui_kit::test]
async fn the_environment_and_read_only_mark_a_connection_everywhere(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    app.press(cx, "secondary-shift-n");
    app.click(cx, "connection-field-name");
    app.type_text(cx, "Orders");
    assert!(!app.shows(cx, "connection-production-warning"));
    app.click(cx, "connection-environment-production");
    assert!(app.shows(cx, "connection-production-warning"));
    app.click(cx, "connection-read-only");
    app.click(cx, "connection-save-password");
    app.click(cx, "connection-keep-history");
    app.click(cx, "connection-save");

    let profiles = app.profiles(cx);
    let [(id, saved)] = profiles.as_slice() else {
        panic!("one profile saved: {profiles:?}")
    };
    assert_eq!(saved.environment, Some(Environment::Production));
    assert!(saved.read_only);
    assert!(!saved.save_password);
    assert!(
        !saved.keep_history,
        "the switch turns the query history off"
    );

    // The list row carries the tags.
    let row = format!("connection-{id}");
    assert_eq!(
        app.label(cx, &format!("{row}-environment")).as_deref(),
        Some("PROD")
    );
    assert_eq!(
        app.label(cx, &format!("{row}-read-only")).as_deref(),
        Some("READ-ONLY")
    );

    // Without an active connection, the status bar says so.
    assert_eq!(
        app.label(cx, "workspace-status-bar").as_deref(),
        Some("No connection")
    );

    // The connection's tab has the production band, the tab is marked, and the status bar
    // shows the connection with its environment.
    let id = id.clone();
    app.workspace(cx, |workspace, window, cx| {
        workspace.open_connection_tab(id.clone(), window, cx)
    });
    assert_eq!(
        app.label(cx, "connection-tab-banner").as_deref(),
        Some("Orders: production")
    );
    assert_eq!(
        app.label(cx, "connection-tab-status").as_deref(),
        Some("Not connected.")
    );
    assert_eq!(
        app.label(cx, "workspace-status-bar").as_deref(),
        Some("Orders, Production, READ-ONLY, Not connected.")
    );
    assert_eq!(
        app.label(cx, "workspace-status-environment").as_deref(),
        Some("PROD")
    );
    assert!(app.shows(cx, "workspace-status-read-only"));
    let tab = app
        .workspace(cx, |workspace, _, _| workspace.connection_tab(&id))
        .unwrap();
    let tab_tag = format!("workspace-tab-{}-environment", tab.entity_id().as_u64());
    assert_eq!(
        app.label(cx, &tab_tag).as_deref(),
        Some("PROD"),
        "the tab is tagged with its environment"
    );

    // Opening it again activates the same tab.
    let tabs = app.workspace(cx, |workspace, window, cx| {
        workspace.open_connection_tab(id.clone(), window, cx);
        workspace.tab_count()
    });
    assert_eq!(tabs, 1);
    assert!(
        app.workspace(cx, |workspace, _, _| workspace.connection_tab(&id))
            .is_some()
    );
    assert_eq!(
        app.workspace(cx, |workspace, _, cx| workspace.active_connection(cx)),
        Some(id)
    );
}

#[gpui_kit::test]
async fn any_connection_can_be_marked_protected_and_is_tagged(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    app.press(cx, "secondary-shift-n");
    app.click(cx, "connection-field-name");
    app.type_text(cx, "Billing copy");
    let note = |cx: &mut TestAppContext| app.label(cx, "connection-protection");
    assert_eq!(
        note(cx).as_deref(),
        Some(
            "Turn Protected on to be asked before DROP, TRUNCATE, and UPDATE or DELETE \
             without WHERE run. Production connections are protected unless you turn it off."
        )
    );

    // Production is protected until the switch is turned off, and the form says so.
    app.click(cx, "connection-environment-production");
    assert_eq!(
        note(cx).as_deref(),
        Some(
            "Production connections are protected: you are asked before DROP, TRUNCATE, \
             and UPDATE or DELETE without WHERE run. Turn Protected off to run them without \
             asking."
        )
    );
    app.click(cx, "connection-protected");
    assert_eq!(
        note(cx).as_deref(),
        Some(
            "Not protected: DROP, TRUNCATE, and UPDATE or DELETE without WHERE run on this \
             production connection without asking."
        )
    );

    // A staging connection marked protected.
    app.click(cx, "connection-environment-staging");
    assert_eq!(
        note(cx).as_deref(),
        Some(
            "Turn Protected on to be asked before DROP, TRUNCATE, and UPDATE or DELETE \
             without WHERE run. Production connections are protected unless you turn it off."
        )
    );
    app.click(cx, "connection-protected");
    assert_eq!(
        note(cx).as_deref(),
        Some(
            "Protected: you are asked before DROP, TRUNCATE, and UPDATE or DELETE without \
             WHERE run on this connection."
        )
    );
    app.click(cx, "connection-save");

    let profiles = app.profiles(cx);
    let [(id, saved)] = profiles.as_slice() else {
        panic!("one profile saved: {profiles:?}")
    };
    assert_eq!(saved.environment, Some(Environment::Staging));
    assert_eq!(saved.protected, Some(true));
    assert!(saved.is_protected());

    // The list row, the tab band and the status bar carry the tag.
    let row = format!("connection-{id}");
    assert_eq!(
        app.label(cx, &format!("{row}-protected")).as_deref(),
        Some("PROTECTED")
    );
    let id = id.clone();
    app.workspace(cx, |workspace, window, cx| {
        workspace.open_connection_tab(id.clone(), window, cx)
    });
    assert_eq!(
        app.label(cx, "workspace-status-bar").as_deref(),
        Some("Billing copy, Staging, PROTECTED, Not connected.")
    );
    assert_eq!(
        app.label(cx, "workspace-status-protected").as_deref(),
        Some("PROTECTED")
    );
    let tab = app
        .workspace(cx, |workspace, _, _| workspace.connection_tab(&id))
        .unwrap();
    let tab_tag = format!("workspace-tab-{}-protected", tab.entity_id().as_u64());
    assert_eq!(app.label(cx, &tab_tag).as_deref(), Some("PROTECTED"));

    // Editing shows the mark; tagged production, the connection shows its own color and no
    // separate tag.
    app.window(cx, |window, cx| open_editor(Some(id.clone()), window, cx));
    app.render(cx);
    assert_eq!(
        note(cx).as_deref(),
        Some(
            "Protected: you are asked before DROP, TRUNCATE, and UPDATE or DELETE without \
             WHERE run on this connection."
        )
    );
    app.click(cx, "connection-environment-production");
    app.press(cx, "secondary-s");
    let saved = app.profiles(cx)[0].1.clone();
    assert!(saved.is_protected());
    assert!(!app.shows(cx, &format!("{row}-protected")));
    assert!(!app.shows(cx, &tab_tag));
    assert!(!app.shows(cx, "workspace-status-protected"));
    assert_eq!(
        app.label(cx, &format!("{row}-environment")).as_deref(),
        Some("PROD")
    );
}

impl Harness {
    /// Moves the focus forward with Tab until it reaches `id`, as a keyboard user would. Fails
    /// when the focus goes round without reaching it.
    fn tab_to(&self, cx: &mut TestAppContext, id: &str) {
        for _ in 0..40 {
            if self.focused(cx, id) {
                return;
            }
            self.press(cx, "tab");
        }
        panic!("tab never reaches {id}");
    }

    fn checked(&self, cx: &mut TestAppContext, id: &str) -> Option<bool> {
        self.window(cx, |window, _| window.find(element(id)).checked())
    }
}

#[gpui_kit::test]
async fn a_color_is_chosen_changed_and_cleared_from_the_keyboard(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    app.press(cx, "secondary-shift-n");
    app.type_text(cx, "postgresql://app@orders.example.test/shop");
    app.click(cx, "connection-environment-staging");

    // A new connection follows its environment's color.
    app.tab_to(cx, "connection-color-environment");
    assert_eq!(app.checked(cx, "connection-color-environment"), Some(true));
    assert_eq!(
        app.label(cx, "connection-color-environment").as_deref(),
        Some("Environment color")
    );

    // The arrow keys move through the colors, each named, and choose the one they reach.
    app.press(cx, "right");
    assert_eq!(app.checked(cx, "connection-color-blue"), Some(true));
    assert_eq!(app.checked(cx, "connection-color-environment"), Some(false));
    assert_eq!(
        app.label(cx, "connection-color-blue").as_deref(),
        Some("Blue")
    );
    app.press(cx, "right");
    assert!(app.focused(cx, "connection-color-teal"));
    assert_eq!(app.checked(cx, "connection-color-teal"), Some(true));
    assert_eq!(
        app.label(cx, "connection-color-teal").as_deref(),
        Some("Teal")
    );
    for color in ProfileColor::ALL {
        let id = format!("connection-color-{}", color.key());
        assert!(
            app.label(cx, &id).is_some_and(|name| !name.is_empty()),
            "{id} has a name"
        );
    }
    app.press(cx, "secondary-s");

    let profiles = app.profiles(cx);
    let [(id, saved)] = profiles.as_slice() else {
        panic!("one profile saved: {profiles:?}")
    };
    assert_eq!(saved.color, Some(ProfileColor::Teal));
    assert_eq!(saved.environment, Some(Environment::Staging));

    // The list, the tab and the status bar show the color, named.
    let id = id.clone();
    let row_marker = format!("connection-{id}-color");
    assert_eq!(app.label(cx, &row_marker).as_deref(), Some("Teal"));
    app.workspace(cx, |workspace, window, cx| {
        workspace.open_connection_tab(id.clone(), window, cx)
    });
    let tab = app
        .workspace(cx, |workspace, _, _| workspace.connection_tab(&id))
        .unwrap();
    let tab_marker = format!("workspace-tab-{}-color", tab.entity_id().as_u64());
    assert_eq!(app.label(cx, &tab_marker).as_deref(), Some("Teal"));
    assert_eq!(
        app.label(cx, "workspace-status-color").as_deref(),
        Some("Teal")
    );

    // Edited from the list, the form starts at the saved color; moving back past the first
    // color clears it.
    app.focus_list(cx);
    app.press(cx, "f2");
    assert!(app.shows(cx, "connection-editor"));
    assert_eq!(app.checked(cx, "connection-color-teal"), Some(true));
    app.tab_to(cx, "connection-color-teal");
    app.press(cx, "left");
    assert_eq!(app.checked(cx, "connection-color-blue"), Some(true));
    app.press(cx, "left");
    assert_eq!(app.checked(cx, "connection-color-environment"), Some(true));
    app.press(cx, "secondary-s");
    assert!(!app.shows(cx, "connection-editor"));
    assert_eq!(app.profiles(cx)[0].1.color, None);

    // Cleared, the markers fall back to the environment's color, which the environment's tag
    // names.
    for marker in [
        &row_marker,
        &tab_marker,
        &"workspace-status-color".to_owned(),
    ] {
        assert!(app.shows(cx, marker), "{marker} is still drawn");
        assert_eq!(
            app.label(cx, marker),
            None,
            "{marker} has no color of its own"
        );
    }
    assert_eq!(
        app.label(cx, "workspace-status-environment").as_deref(),
        Some("STAGING")
    );
}

#[gpui_kit::test]
async fn production_keeps_its_band_whatever_the_color(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let mut orders = profile("Orders", "orders.example.test");
    orders.environment = Some(Environment::Production);
    orders.color = Some(ProfileColor::Green);
    let id = app.create(cx, orders, None).await;

    app.workspace(cx, |workspace, window, cx| {
        workspace.open_connection_tab(id.clone(), window, cx)
    });
    assert_eq!(
        app.label(cx, "connection-tab-banner").as_deref(),
        Some("Orders: production"),
        "the tab keeps the production band"
    );
    assert_eq!(
        app.label(cx, "workspace-status-environment").as_deref(),
        Some("PROD")
    );
    assert_eq!(
        app.label(cx, "workspace-status-color"),
        None,
        "the status bar keeps the production band, not the chosen color"
    );
    // The list still shows the chosen color next to the PROD tag.
    assert_eq!(
        app.label(cx, &format!("connection-{id}-color")).as_deref(),
        Some("Green")
    );

    // The form keeps warning about production with a color chosen.
    app.window(cx, |window, cx| open_editor(Some(id.clone()), window, cx));
    app.render(cx);
    assert_eq!(app.checked(cx, "connection-color-green"), Some(true));
    assert!(app.shows(cx, "connection-production-warning"));
}

#[test]
fn the_status_bar_shows_the_chosen_color_except_on_production() {
    for palette in [Palette::NIGHT, Palette::DAY] {
        let tokens = Tokens::derive(&palette);
        let mut profile = profile("Orders", "orders.example.test");
        profile.environment = Some(Environment::Staging);
        assert_eq!(
            status_bar_colors(&profile, &tokens),
            StatusBarColors {
                ground: tokens.surface_chrome,
                text: tokens.text_muted,
                marker: tokens.env_staging,
                chosen: None,
            }
        );
        let band = StatusBarColors {
            ground: tokens.env_prod,
            text: tokens.status_danger_contrast,
            marker: tokens.status_danger_contrast,
            chosen: None,
        };
        for color in ProfileColor::ALL {
            profile.environment = Some(Environment::Staging);
            profile.color = Some(color);
            let colors = status_bar_colors(&profile, &tokens);
            assert_eq!(colors.marker, tokens.connection_color(color));
            assert_eq!(colors.chosen, Some(color));
            assert_eq!(
                marker_color(&profile, &tokens),
                tokens.connection_color(color)
            );

            profile.environment = Some(Environment::Production);
            assert_eq!(status_bar_colors(&profile, &tokens), band, "{color:?}");
        }
        profile.environment = None;
        profile.color = None;
        assert_eq!(marker_color(&profile, &tokens), tokens.env_none);
        assert_eq!(status_bar_colors(&profile, &tokens).marker, tokens.env_none);
    }
}

#[gpui_kit::test]
async fn the_list_searches_edits_duplicates_and_deletes_from_the_keyboard(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let mut staging = profile("Billing", "billing.example.test");
    staging.environment = Some(Environment::Staging);
    let billing = app.create(cx, staging, Some("pw-billing")).await;
    let orders = app
        .create(cx, profile("Orders", "orders.example.test"), None)
        .await;
    app.create(cx, profile("Reports", "reports.example.test"), None)
        .await;
    assert_eq!(app.shown_names(cx), ["Billing", "Orders", "Reports"]);

    // Focusing the sidebar puts the cursor in the search field.
    app.focus_list(cx);
    app.type_text(cx, "orders");
    assert_eq!(app.shown_names(cx), ["Orders"]);
    assert_eq!(app.selected(cx), Some(orders.clone()));
    // The environment, in words, matches as well.
    app.press(cx, "secondary-a");
    app.type_text(cx, "staging");
    assert_eq!(app.shown_names(cx), ["Billing"]);
    app.press(cx, "secondary-a");
    app.press(cx, "backspace");
    assert_eq!(app.shown_names(cx), ["Billing", "Orders", "Reports"]);
    app.press(cx, "down");
    assert_eq!(app.selected(cx), Some(orders.clone()));
    app.press(cx, "up");
    assert_eq!(app.selected(cx), Some(billing.clone()));

    // F2 edits it, with focus on the name; Enter saves an edit without connecting.
    app.press(cx, "f2");
    assert!(app.shows(cx, "connection-editor"));
    assert!(app.focused(cx, "connection-field-name"));
    app.press(cx, "secondary-a");
    app.type_text(cx, "Billing EU");
    app.press(cx, "enter");
    assert!(!app.shows(cx, "connection-editor"));
    let names: Vec<String> = app.profiles(cx).into_iter().map(|(_, p)| p.name).collect();
    assert_eq!(names, ["Billing EU", "Orders", "Reports"]);
    assert_eq!(
        app.keychain.password(&billing).as_deref(),
        Some("pw-billing"),
        "an edit that doesn't touch the password keeps it"
    );
    assert!(cx.update(|cx| manager(cx).read(cx).state(&billing).is_none()));

    // Duplicating saves a copy, with the password, and selects it.
    app.focus_list(cx);
    app.press(cx, "secondary-d");
    let profiles = app.profiles(cx);
    assert_eq!(profiles.len(), 4);
    let (copy, copied) = profiles.last().unwrap();
    assert_eq!(copied.name, "Billing EU (copy)");
    assert_eq!(copied.environment, Some(Environment::Staging));
    assert_eq!(app.keychain.password(copy).as_deref(), Some("pw-billing"));
    assert_eq!(app.selected(cx).as_ref(), Some(copy));

    // Deleting asks first; cancelling keeps it.
    app.press(cx, "secondary-shift-backspace");
    assert!(app.shows(cx, "ok"), "the confirmation is open");
    app.press(cx, "escape");
    assert!(!app.shows(cx, "ok"));
    assert_eq!(app.profiles(cx).len(), 4);

    // Confirming removes it and its password.
    app.focus_list(cx);
    app.press(cx, "secondary-shift-backspace");
    app.click(cx, "ok");
    assert_eq!(app.profiles(cx).len(), 3);
    assert!(app.keychain.password(copy).is_none());
    assert!(app.keychain.password(&billing).is_some());
    assert_eq!(app.shown_names(cx), ["Billing EU", "Orders", "Reports"]);
}

#[gpui_kit::test]
async fn deleting_an_open_tabs_connection_closes_its_tab(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let id = app
        .create(cx, profile("Orders", "orders.example.test"), None)
        .await;
    app.workspace(cx, |workspace, window, cx| {
        workspace.open_connection_tab(id.clone(), window, cx)
    });
    assert!(app.shows(cx, "connection-tab"));

    let deleting = cx.update(|cx| manager(cx).update(cx, |m, cx| m.delete(id.clone(), cx)));
    deleting.await.unwrap();
    app.render(cx);
    assert!(!app.shows(cx, "connection-tab"));
    assert_eq!(
        app.workspace(cx, |workspace, _, _| workspace.tab_count()),
        0
    );
    assert!(app.workspace(cx, |w, _, _| w.connection_tab(&id)).is_none());
}

#[gpui_kit::test]
async fn a_saved_connection_opens_on_another_database_without_changing_it(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let id = app
        .create(cx, profile("Orders", "orders.example.test"), Some("secret"))
        .await;
    let manager = cx.update(|cx| manager(cx));
    let on_database = |cx: &mut TestAppContext, from: &ProfileId, database: &str| {
        cx.update(|cx| manager.update(cx, |m, cx| m.on_database(from, database, cx)))
    };

    let archive = on_database(cx, &id, "archive").unwrap();
    assert_ne!(archive, id, "a connection of its own");
    assert_eq!(
        on_database(cx, &archive, "archive").as_ref(),
        Some(&archive),
        "asked again, from the saved profile or from itself, it is the same one"
    );
    assert_eq!(on_database(cx, &id, "archive").as_ref(), Some(&archive));
    assert_eq!(
        on_database(cx, &archive, "shop").as_ref(),
        Some(&id),
        "the saved profile's own database is the saved profile"
    );
    assert_eq!(on_database(cx, &ProfileId::new("missing"), "shop"), None);

    let (opened, saved_id, listed) = cx.update(|cx| {
        let manager = manager.read(cx);
        (
            manager.profile(&archive).cloned().unwrap(),
            manager.saved_id(&archive).clone(),
            manager
                .on_databases()
                .map(|saved| saved.id.clone())
                .collect::<Vec<_>>(),
        )
    });
    assert_eq!(opened.name, "Orders · archive");
    assert_eq!(opened.database, "archive");
    assert_eq!(opened.host, "orders.example.test");
    assert_eq!(saved_id, id);
    assert_eq!(listed, std::slice::from_ref(&archive));
    let saved = app.profiles(cx);
    assert_eq!(saved.len(), 1, "nothing new is saved");
    assert_eq!(
        saved[0].1.database, "shop",
        "the saved profile is unchanged"
    );

    // It connects with the saved profile's password.
    let password = cx.update(|cx| manager.update(cx, |m, cx| m.password(archive.clone(), cx)));
    let password = password.await.unwrap().unwrap();
    assert_eq!(password.expose(), "secret");

    // Its tab is named after both.
    app.workspace(cx, |workspace, window, cx| {
        workspace.open_connection_tab(archive.clone(), window, cx)
    });
    assert_eq!(
        app.workspace(cx, |workspace, _, cx| workspace.tab_titles(cx)),
        ["Orders · archive"]
    );

    // It follows edits of the saved profile.
    let mut renamed = profile("Billing", "orders.example.test");
    renamed.database = "shop".into();
    let updating = cx.update(|cx| {
        manager.update(cx, |m, cx| {
            m.update(id.clone(), renamed, PasswordChange::Keep, cx)
        })
    });
    updating.await.unwrap();
    app.render(cx);
    assert_eq!(
        app.workspace(cx, |workspace, _, cx| workspace.tab_titles(cx)),
        ["Billing · archive"]
    );

    // Deleting the saved profile closes it and its tab.
    let deleting = cx.update(|cx| manager.update(cx, |m, cx| m.delete(id.clone(), cx)));
    deleting.await.unwrap();
    app.render(cx);
    assert_eq!(app.workspace(cx, |w, _, _| w.tab_count()), 0);
    assert!(cx.update(|cx| manager.read(cx).profile(&archive).is_none()));
    assert!(cx.update(|cx| manager.read(cx).on_databases().next().is_none()));
}

#[gpui_kit::test]
async fn a_connection_on_another_database_from_an_earlier_run_is_named_and_made_again(
    cx: &mut TestAppContext,
) {
    let app = Harness::open(cx).await;
    let id = app
        .create(cx, profile("Orders", "orders.example.test"), None)
        .await;
    let manager = cx.update(|cx| manager(cx));
    let name = |cx: &mut TestAppContext, id: &ProfileId| {
        cx.update(|cx| manager.read(cx).connection_name(id, cx))
    };
    let resolve = |cx: &mut TestAppContext, id: &ProfileId| {
        cx.update(|cx| manager.update(cx, |m, cx| m.resolve(id, cx)))
    };
    // As the query history recorded it in an earlier run: no profile has this id now.
    let archive = ProfileId::on_database(&id, "archive");
    let gone = ProfileId::on_database(&ProfileId::new("missing"), "archive");

    assert_eq!(name(cx, &id).as_deref(), Some("Orders"));
    assert_eq!(name(cx, &archive).as_deref(), Some("Orders · archive"));
    assert_eq!(name(cx, &gone), None, "its saved connection was deleted");
    assert_eq!(name(cx, &ProfileId::new("missing")), None);
    assert!(
        cx.update(|cx| manager.read(cx).on_databases().next().is_none()),
        "naming it opens nothing"
    );

    assert_eq!(resolve(cx, &id).as_ref(), Some(&id));
    assert_eq!(
        resolve(cx, &archive).as_ref(),
        Some(&archive),
        "made again under the same id"
    );
    let made = cx.update(|cx| manager.read(cx).profile(&archive).cloned());
    let made = made.expect("the profile of the other database exists again");
    assert_eq!(made.database, "archive");
    assert_eq!(made.host, "orders.example.test");
    assert_eq!(resolve(cx, &archive).as_ref(), Some(&archive), "and stays");
    assert_eq!(cx.update(|cx| manager.read(cx).on_databases().count()), 1);
    assert_eq!(
        resolve(cx, &ProfileId::on_database(&id, "shop")).as_ref(),
        Some(&id),
        "the saved profile's own database is the saved profile"
    );
    assert_eq!(resolve(cx, &gone), None);
    assert_eq!(resolve(cx, &ProfileId::new("missing")), None);
}

#[gpui_kit::test]
async fn an_unreadable_profile_file_is_reported_in_the_sidebar(cx: &mut TestAppContext) {
    let app = Harness::open_with(cx, |path| {
        std::fs::write(path, "this is = not [valid toml").unwrap();
    })
    .await;
    let message = app.label(cx, "connection-list-failure").unwrap();
    assert!(
        message.starts_with("The connections could not be saved or read"),
        "{message}"
    );

    // Saving says why it can't, and keeps the form open. Enter, which saves a new connection
    // and connects, must not close the form before the save is done.
    app.press(cx, "secondary-shift-n");
    app.click(cx, "connection-field-name");
    app.type_text(cx, "Orders");
    app.press(cx, "enter");
    assert!(app.shows(cx, "connection-editor"));
    assert!(
        app.label(cx, "connection-save-failure")
            .unwrap()
            .starts_with("The connections could not be saved or read")
    );
}

#[gpui_kit::test]
async fn without_a_profile_file_saving_explains_why_it_cannot(cx: &mut TestAppContext) {
    // As when the app finds no home directory: nothing is loaded.
    cx.update(crate::init);
    let (window, _) = cx.update(crate::open_main_window).await.unwrap();
    cx.update_window(window, |_, window, cx| {
        let editor = open_editor(None, window, cx).unwrap();
        editor.update(cx, |editor, cx| {
            editor.paste_uri("postgresql://db.example.test/shop", window, cx);
            editor.save(false, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    let message = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window
                .find("connection-save-failure")
                .label()
                .map(str::to_owned)
        })
        .unwrap();
    assert_eq!(
        message.as_deref(),
        Some("Connections can't be saved: there is no configuration directory.")
    );
}

#[gpui_kit::test]
async fn editing_a_connection_can_set_or_clear_its_password(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let id = app
        .create(cx, profile("Orders", "orders.example.test"), Some("old"))
        .await;

    let editor = app.window(cx, |window, cx| {
        open_editor(Some(id.clone()), window, cx).unwrap()
    });
    app.render(cx);
    assert_eq!(
        app.value(cx, "connection-field-host").as_deref(),
        Some("orders.example.test")
    );
    assert!(cx.update(|cx| editor.read(cx).editing() == Some(&id)));
    // A saved password is not shown, and the empty field means "keep it".
    app.click(cx, "connection-field-password");
    app.type_text(cx, "new");
    app.press(cx, "enter");
    assert!(!app.shows(cx, "connection-editor"));
    assert_eq!(app.keychain.password(&id).as_deref(), Some("new"));

    // Clearing the password removes it. Turning off saving forgets it too.
    app.window(cx, |window, cx| open_editor(Some(id.clone()), window, cx));
    app.render(cx);
    app.click(cx, "connection-save-password");
    app.press(cx, "secondary-s");
    assert!(app.keychain.password(&id).is_none());
    assert!(!app.profiles(cx)[0].1.save_password);

    // An unknown profile opens nothing.
    let unknown = app.window(cx, |window, cx| {
        open_editor(Some(ProfileId::new("missing")), window, cx).is_none()
    });
    assert!(unknown);
}

#[gpui_kit::test]
async fn the_password_prompt_names_the_connection_and_can_be_cancelled(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let mut saved = profile("Orders", "orders.example.test");
    saved.save_password = false;
    let id = app.create(cx, saved, None).await;

    let prompt = app.window(cx, |window, cx| {
        open_password_prompt(id.clone(), window, cx)
    });
    app.render(cx);
    assert_eq!(
        app.label(cx, "connection-password-message").as_deref(),
        Some("Enter the password of app for \"Orders\".")
    );
    let message = app.label(cx, "connection-password-message").unwrap();
    assert!(
        message.contains("app") && message.contains("Orders"),
        "{message}"
    );
    assert!(app.focused(cx, "connection-password-input"));
    assert!(cx.update(|cx| prompt.read(cx).profile_id() == &id));

    app.click(cx, "connection-password-cancel");
    assert!(!app.shows(cx, "connection-password-prompt"));
    assert!(cx.update(|cx| manager(cx).read(cx).state(&id).is_none()));
}

#[gpui_kit::test]
async fn the_form_keeps_choices_and_forgets_a_stale_test_result(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let editor = app.window(cx, |window, cx| open_editor(None, window, cx).unwrap());
    app.render(cx);
    app.click(cx, "connection-sslmode-verify-full");
    app.click(cx, "connection-environment-development");
    app.click(cx, "connection-environment-none");
    let (mode, environment, test_idle, advanced) = cx.update(|cx| {
        let editor = editor.read(cx);
        (
            editor.form().ssl_mode(),
            editor.form().environment(),
            matches!(editor.test_status(), editor::TestStatus::Idle),
            editor.advanced_open(),
        )
    });
    assert_eq!(mode, SslMode::VerifyFull);
    assert_eq!(environment, None);
    assert!(test_idle);
    assert!(!advanced);
    assert!(!app.shows(cx, "connection-test-status"));
}

#[gpui_kit::test]
async fn editing_a_closed_connection_needs_no_reconnect(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    let id = app
        .create(cx, profile("Orders", "orders.example.test"), None)
        .await;
    app.workspace(cx, |workspace, window, cx| {
        workspace.open_connection_tab(id.clone(), window, cx)
    });

    // The next connection uses the new host anyway: nothing to point out.
    app.window(cx, |window, cx| open_editor(Some(id.clone()), window, cx));
    app.render(cx);
    app.click(cx, "connection-field-host");
    app.press(cx, "secondary-a");
    app.type_text(cx, "replica.example.test");
    app.press(cx, "secondary-s");
    assert!(!app.shows(cx, "connection-editor"));
    assert_eq!(app.profiles(cx)[0].1.host, "replica.example.test");
    assert!(!cx.update(|cx| manager(cx).read(cx).is_outdated(&id)));
    assert!(!app.shows(cx, "connection-outdated-reconnect"));
    assert!(!app.shows(cx, "connection-tab-outdated"));
    assert_eq!(
        app.label(cx, "connection-tab-reconnect").as_deref(),
        Some("Connect")
    );
}

#[gpui_kit::test]
fn reconnect_is_a_workspace_command_with_a_shortcut(cx: &mut TestAppContext) {
    cx.update(crate::init);
    cx.update(|cx| {
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let binding = keymap
            .bindings_for_action(&Reconnect)
            .next()
            .unwrap_or_else(|| panic!("Reconnect has no binding"));
        let keys = binding.keystrokes();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].key(), "r");
        assert!(keys[0].modifiers().shift);
        assert_eq!(
            binding.predicate().map(|p| p.to_string()).as_deref(),
            Some(crate::workspace::KEY_CONTEXT)
        );
    });
}

#[gpui_kit::test]
async fn the_scrollbar_leaves_the_end_of_each_connection_free(cx: &mut TestAppContext) {
    let app = Harness::open(cx).await;
    for i in 0..40 {
        let mut profile = profile(&format!("Shop {i:02}"), "db.example.test");
        profile.environment = Some(Environment::Production);
        app.create(cx, profile, None).await;
    }
    assert_eq!(app.shown_names(cx).len(), 40);

    let checked = app.window(cx, |window, _| {
        crate::list_gutter::assert_rows_clear_the_scrollbar(window, list::ROWS, list::ROWS)
    });
    assert!(
        (5..40).contains(&checked),
        "{checked} rows checked: the list scrolls"
    );
}

mod folders;
