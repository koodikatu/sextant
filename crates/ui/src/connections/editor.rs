//! The connection form: one compact dialog for creating and editing a connection.
//!
//! The common case fits on one screen: a field to paste a connection URI into, then name,
//! server, database, user, password, TLS mode, environment, color and read-only. Certificate files and
//! other libpq parameters are folded away under "Advanced". "Test connection" connects without
//! saving and says in plain words what failed.

use std::cell::Cell;
use std::collections::HashSet;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::form::{Field as FormField, Form};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, Role, SharedString,
    Subscription, Task, TestSupportExt as _, Window, div, prelude::*,
};
use sextant_core::connection::{ConnectionProfile, Environment, ProfileColor, ProfileId, SslMode};
use sextant_core::folder::FolderPath;
use sextant_core::secret::Secret;
use sextant_pg::{CancelHandle, ConnectError, ConnectParams, Encryption, Verification};
use sextant_store::import::ImportError;
use sextant_store::profiles::PasswordChange;

use super::form::{ConnectionForm, Field, FieldError, Protection};
use super::manager::{StoreFailure, manager};
use super::problem::ConnectionFailure;
use super::tab::{offer_reconnect, reconnect};
use super::{
    EDITOR_CONTEXT, SaveAndConnect, SaveConnection, TestConnection, color_name, environment_color,
    environment_name, is_production, production_band,
};
use crate::t;
use crate::theme::{ActiveTokens as _, scale};

/// Where a test of the settings stands.
#[derive(Clone, Debug)]
pub enum TestStatus {
    /// No test was run since the settings last changed.
    Idle,
    /// A test is connecting.
    Running,
    /// The test connected.
    Passed {
        /// The server's version.
        server_version: String,
        /// How the connection was encrypted.
        encryption: Encryption,
    },
    /// The test failed.
    Failed(ConnectionFailure),
}

/// What happened to the last connection URI pasted into the form.
#[derive(Clone, Debug, PartialEq, Eq)]
enum UriStatus {
    /// The fields were filled in from it.
    Filled { password: bool },
    /// It couldn't be read.
    Invalid(ImportError),
}

/// The connection form, shown in a dialog.
pub struct ConnectionEditor {
    /// The profile being edited; `None` for a new connection.
    id: Option<ProfileId>,
    form: ConnectionForm,
    uri: Entity<InputState>,
    uri_status: Option<UriStatus>,
    inputs: Vec<(Field, Entity<InputState>)>,
    /// Fields the user changed: their problems show at once. Every problem shows after a save
    /// or test was tried.
    touched: HashSet<Field>,
    show_all_problems: bool,
    advanced_open: bool,
    test: TestStatus,
    test_cancel: Option<CancelHandle>,
    test_task: Option<Task<()>>,
    saving: bool,
    save_failure: Option<StoreFailure>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl ConnectionEditor {
    /// A form for `form`, which edits the profile `id`, or creates one when `id` is `None`.
    pub fn new(
        id: Option<ProfileId>,
        form: ConnectionForm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let uri = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!(cx, "connection-uri-placeholder"))
        });
        let mut subscriptions = vec![cx.subscribe_in(
            &uri,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if let InputEvent::Change = event {
                    let text = state.read(cx).value();
                    this.paste(&text, window, cx);
                }
            },
        )];
        let mut inputs = Vec::new();
        for field in Field::ALL {
            let text = form.text(field).to_owned();
            let placeholder = placeholder(field, cx);
            let state = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .masked(field == Field::Password)
                    .default_value(text)
            });
            subscriptions.push(cx.subscribe_in(
                &state,
                window,
                move |this, state, event: &InputEvent, _, cx| {
                    if let InputEvent::Change = event {
                        let text = state.read(cx).value().to_string();
                        this.set_text(field, text, cx);
                    }
                },
            ));
            inputs.push((field, state));
        }
        let advanced_open = form.has_advanced_settings();
        Self {
            id,
            form,
            uri,
            uri_status: None,
            inputs,
            touched: HashSet::new(),
            show_all_problems: false,
            advanced_open,
            test: TestStatus::Idle,
            test_cancel: None,
            test_task: None,
            saving: false,
            save_failure: None,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    /// The form's values.
    pub fn form(&self) -> &ConnectionForm {
        &self.form
    }

    /// The profile being edited; `None` for a new connection.
    pub fn editing(&self) -> Option<&ProfileId> {
        self.id.as_ref()
    }

    /// Where the last test stands.
    pub fn test_status(&self) -> &TestStatus {
        &self.test
    }

    /// Whether the advanced fields are shown.
    pub fn advanced_open(&self) -> bool {
        self.advanced_open
    }

    /// The input of `field`.
    pub fn input(&self, field: Field) -> Option<&Entity<InputState>> {
        self.inputs
            .iter()
            .find(|(other, _)| *other == field)
            .map(|(_, state)| state)
    }

    /// The element that gets focus when the form opens: the URI field for a new connection,
    /// the name for an edited one.
    fn initial_focus(&self, cx: &App) -> FocusHandle {
        match (&self.id, self.input(Field::Name)) {
            (Some(_), Some(name)) => name.focus_handle(cx),
            _ => self.uri.focus_handle(cx),
        }
    }

    fn set_text(&mut self, field: Field, text: String, cx: &mut Context<Self>) {
        if self.form.text(field) == text {
            return;
        }
        self.form.set_text(field, text);
        self.touched.insert(field);
        self.settings_changed(cx);
    }

    /// Forgets a test result that no longer matches the settings.
    fn settings_changed(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.test, TestStatus::Running) {
            self.test = TestStatus::Idle;
        }
        self.save_failure = None;
        cx.notify();
    }

    /// Fills the form in from a pasted connection string.
    fn paste(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if text.trim().is_empty() {
            self.uri_status = None;
            cx.notify();
            return;
        }
        self.uri_status = Some(match self.form.paste(text) {
            Ok(password) => {
                self.sync_inputs(window, cx);
                self.settings_changed(cx);
                UriStatus::Filled { password }
            }
            Err(err) => UriStatus::Invalid(err),
        });
        cx.notify();
    }

    /// Shows the form's values in the inputs, after they changed other than by typing.
    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (field, state) in &self.inputs {
            let text = self.form.text(*field).to_owned();
            if state.read(cx).value().as_ref() != text {
                state.update(cx, |state, cx| state.set_value(text, window, cx));
            }
        }
        if self.form.has_advanced_settings() {
            self.advanced_open = true;
        }
    }

    /// Fills in the form from a connection string, as pasting it into the URI field does.
    pub fn paste_uri(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.uri
            .update(cx, |state, cx| state.set_value(text.to_owned(), window, cx));
        self.paste(text, window, cx);
    }

    /// Chooses the `sslmode`.
    pub fn set_ssl_mode(&mut self, mode: SslMode, cx: &mut Context<Self>) {
        self.form.set_ssl_mode(mode);
        self.settings_changed(cx);
    }

    /// Chooses the environment.
    pub fn set_environment(&mut self, environment: Option<Environment>, cx: &mut Context<Self>) {
        self.form.set_environment(environment);
        self.settings_changed(cx);
    }

    /// Chooses the connection's color, or clears it with `None` so the environment's color marks
    /// the connection. A test result stays: the color doesn't change how it connects.
    pub fn set_color(&mut self, color: Option<ProfileColor>, cx: &mut Context<Self>) {
        self.form.set_color(color);
        self.save_failure = None;
        cx.notify();
    }

    /// Marks the connection read-only, or not.
    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        self.form.set_read_only(read_only);
        self.settings_changed(cx);
    }

    /// Marks the connection protected, or not.
    pub fn set_protected(&mut self, protected: bool, cx: &mut Context<Self>) {
        self.form.set_protected(protected);
        self.settings_changed(cx);
    }

    /// Chooses whether the statements run on the connection are kept in the query history.
    pub fn set_keep_history(&mut self, keep: bool, cx: &mut Context<Self>) {
        self.form.set_keep_history(keep);
        self.settings_changed(cx);
    }

    /// Chooses whether the password is saved in the keychain.
    pub fn set_save_password(&mut self, save: bool, cx: &mut Context<Self>) {
        self.form.set_save_password(save);
        self.settings_changed(cx);
    }

    /// Shows or hides the advanced fields.
    pub fn toggle_advanced(&mut self, cx: &mut Context<Self>) {
        self.advanced_open = !self.advanced_open;
        cx.notify();
    }

    /// The form's profile, or `None` after marking every problem for display.
    fn valid_profile(&mut self, cx: &mut Context<Self>) -> Option<ConnectionProfile> {
        match self.form.profile() {
            Ok(profile) => Some(profile),
            Err(problems) => {
                self.show_all_problems = true;
                if problems
                    .iter()
                    .any(|problem| Field::ADVANCED.contains(&problem.field()))
                {
                    self.advanced_open = true;
                }
                cx.notify();
                None
            }
        }
    }

    /// Enter anywhere in the form: save and connect a new connection, save an edited one.
    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let connect = self.id.is_none();
        self.save(connect, window, cx);
    }

    /// Tests the settings in the form: connects without saving, then disconnects. Cancels a
    /// test that is running instead.
    pub fn test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.test, TestStatus::Running) {
            self.cancel_test(cx);
            return;
        }
        let Some(profile) = self.valid_profile(cx) else {
            return;
        };
        let manager = manager(cx);
        let runtime = match manager.update(cx, |manager, _| manager.runtime()) {
            Ok(runtime) => runtime,
            Err(failure) => {
                self.test = TestStatus::Failed(failure);
                cx.notify();
                return;
            }
        };
        let password: Task<Option<Secret>> = match (&self.id, self.form.password_change()) {
            (Some(id), PasswordChange::Keep) => {
                let reading = manager.update(cx, |manager, cx| manager.password(id.clone(), cx));
                cx.background_spawn(async move { reading.await.ok().flatten() })
            }
            (_, PasswordChange::Set(password)) => Task::ready(Some(password)),
            (_, PasswordChange::Keep | PasswordChange::Clear) => Task::ready(None),
        };
        self.test = TestStatus::Running;
        cx.notify();
        self.test_task = Some(cx.spawn_in(window, async move |this, cx| {
            let password = password.await;
            let params = match ConnectParams::from_profile(&profile, password) {
                Ok(params) => params,
                Err(err) => {
                    this.update(cx, |this, cx| {
                        this.finish_test(Err(ConnectError::Config(err)), cx)
                    })
                    .ok();
                    return;
                }
            };
            let connecting = runtime.connect(params);
            let cancel = connecting.cancel_handle();
            if this
                .update(cx, |this, _| this.test_cancel = Some(cancel))
                .is_err()
            {
                connecting.cancel();
                return;
            }
            let result = connecting.await;
            this.update(cx, |this, cx| {
                this.finish_test(
                    result.map(|connection| TestStatus::Passed {
                        server_version: connection.server_version().to_owned(),
                        encryption: connection.encryption(),
                    }),
                    cx,
                )
            })
            .ok();
        }));
    }

    fn finish_test(&mut self, result: Result<TestStatus, ConnectError>, cx: &mut Context<Self>) {
        self.test_cancel = None;
        self.test = match result {
            Ok(passed) => passed,
            Err(err) => {
                tracing::info!(error = err.category(), "connection test failed");
                TestStatus::Failed(ConnectionFailure::from_error(&err))
            }
        };
        cx.notify();
    }

    /// Cancels a running test.
    pub fn cancel_test(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.test_cancel.take() {
            cancel.cancel();
        } else if matches!(self.test, TestStatus::Running) {
            // Still reading the password: dropping the task ends it.
            self.test_task = None;
            self.test = TestStatus::Idle;
            cx.notify();
        }
    }

    /// Saves the connection, closes the form, and opens the connection if `connect`.
    ///
    /// When the connection is open and a setting it was opened with changed, `connect` opens
    /// it again, after a warning if a transaction is open. Without `connect`, a notification
    /// offers to.
    pub fn save(&mut self, connect: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(profile) = self.valid_profile(cx) else {
            return;
        };
        let manager = manager(cx);
        let saving = match self.id.clone() {
            None => {
                let password = self.form.password();
                manager.update(cx, |manager, cx| manager.create(profile, password, cx))
            }
            Some(id) => {
                let change = self.form.password_change();
                let updating = manager.update(cx, |manager, cx| {
                    manager.update(id.clone(), profile, change, cx)
                });
                cx.background_spawn(async move { updating.await.map(|()| id) })
            }
        };
        self.saving = true;
        self.save_failure = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = saving.await;
            this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(id) => {
                        this.cancel_test(cx);
                        window.close_dialog(cx);
                        // An open connection keeps the settings it was opened with.
                        let outdated = manager.read(cx).is_outdated(&id);
                        if connect && outdated {
                            reconnect(&id, window, cx);
                        } else if connect {
                            let origin = Some(window.window_handle());
                            manager
                                .update(cx, |manager, cx| manager.open(id, None, origin, cx))
                                .detach();
                        } else if outdated {
                            offer_reconnect(&id, window, cx);
                        }
                    }
                    Err(failure) => this.save_failure = Some(failure),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether the problem of `field` is shown.
    fn shown_problem(&self, field: Field) -> Option<FieldError> {
        if self.show_all_problems || self.touched.contains(&field) {
            self.form.problem(field)
        } else {
            None
        }
    }
}

impl Drop for ConnectionEditor {
    fn drop(&mut self) {
        // Closing the form ends a test that is still connecting.
        if let Some(cancel) = self.test_cancel.take() {
            cancel.cancel();
        }
    }
}

impl Focusable for ConnectionEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// The placeholder of a field.
fn placeholder(field: Field, cx: &App) -> SharedString {
    match field {
        Field::Name => t!(cx, "connection-field-name-placeholder"),
        Field::Folder => t!(cx, "connection-field-folder-placeholder"),
        Field::Host => t!(cx, "connection-field-host-placeholder"),
        Field::Port => SharedString::from(sextant_core::connection::DEFAULT_PORT.to_string()),
        Field::Database => t!(cx, "connection-field-database-placeholder"),
        Field::User => t!(cx, "connection-field-user-placeholder"),
        Field::Password => t!(cx, "connection-field-password-placeholder"),
        Field::RootCert | Field::ClientCert | Field::ClientKey | Field::Crl => {
            t!(cx, "connection-field-file-placeholder")
        }
        Field::Options => t!(cx, "connection-field-options-placeholder"),
    }
}

/// The label of a field.
fn label(field: Field, cx: &App) -> SharedString {
    match field {
        Field::Name => t!(cx, "connection-field-name"),
        Field::Folder => t!(cx, "connection-field-folder"),
        Field::Host => t!(cx, "connection-field-host"),
        Field::Port => t!(cx, "connection-field-port"),
        Field::Database => t!(cx, "connection-field-database"),
        Field::User => t!(cx, "connection-field-user"),
        Field::Password => t!(cx, "connection-field-password"),
        Field::RootCert => t!(cx, "connection-field-root-cert"),
        Field::ClientCert => t!(cx, "connection-field-client-cert"),
        Field::ClientKey => t!(cx, "connection-field-client-key"),
        Field::Crl => t!(cx, "connection-field-crl"),
        Field::Options => t!(cx, "connection-field-options"),
    }
}

/// The id of a field's input, for tests and assistive technology.
pub fn field_id(field: Field) -> &'static str {
    match field {
        Field::Name => "connection-field-name",
        Field::Folder => "connection-field-folder",
        Field::Host => "connection-field-host",
        Field::Port => "connection-field-port",
        Field::Database => "connection-field-database",
        Field::User => "connection-field-user",
        Field::Password => "connection-field-password",
        Field::RootCert => "connection-field-root-cert",
        Field::ClientCert => "connection-field-client-cert",
        Field::ClientKey => "connection-field-client-key",
        Field::Crl => "connection-field-crl",
        Field::Options => "connection-field-options",
    }
}

/// A field's problem, described for the user.
fn problem_message(error: &FieldError, cx: &App) -> SharedString {
    match error {
        FieldError::Required => t!(cx, "connection-problem-required"),
        FieldError::InvalidPort => t!(cx, "connection-problem-port"),
        FieldError::InvalidOptions => t!(cx, "connection-problem-options"),
        FieldError::SecretOption(key) => {
            t!(
                cx,
                "connection-problem-secret-option",
                option = key.as_str()
            )
        }
        FieldError::FieldOption(key) => {
            t!(cx, "connection-problem-field-option", option = key.as_str())
        }
        FieldError::InvalidFolder => t!(cx, "connection-folder-name-invalid"),
    }
}

/// Why a pasted connection string couldn't be read.
fn uri_problem(error: &ImportError, cx: &App) -> SharedString {
    match error {
        ImportError::MultipleHosts => t!(cx, "connection-uri-multiple-hosts"),
        ImportError::InvalidPort(port) => {
            t!(cx, "connection-uri-invalid-port", port = port.as_str())
        }
        ImportError::InvalidSslMode(_) => t!(cx, "connection-uri-invalid-sslmode"),
        _ => t!(cx, "connection-uri-invalid"),
    }
}

/// How a connection is encrypted, described for the user.
pub fn encryption_message(encryption: Encryption, cx: &App) -> SharedString {
    match encryption {
        Encryption::None => t!(cx, "connection-encryption-none"),
        Encryption::Tls(Verification::None) => t!(cx, "connection-encryption-unverified"),
        Encryption::Tls(Verification::Ca) => t!(cx, "connection-encryption-ca"),
        Encryption::Tls(Verification::Full) => t!(cx, "connection-encryption-full"),
    }
}

/// Shows `message` as an error notification in `window`.
pub(crate) fn notify_error(message: SharedString, window: &mut Window, cx: &mut App) {
    window.push_notification(
        Notification::new()
            .with_type(NotificationType::Error)
            .message(message),
        cx,
    );
}

impl ConnectionEditor {
    fn render_input(&self, field: Field, cx: &App) -> Option<FormField> {
        let state = self.input(field)?;
        let tokens = cx.tokens();
        let problem = self
            .shown_problem(field)
            .map(|error| problem_message(&error, cx));
        let danger = tokens.status_danger;
        let input = Input::new(state)
            .id(field_id(field))
            .aria_label(label(field, cx))
            .when(field == Field::Password, |input| input.mask_toggle());
        let mut form_field = FormField::new().label(label(field, cx)).child(input);
        if let Some(problem) = problem {
            let id = format!("{}-problem", field_id(field));
            form_field = form_field.description_fn(move |_, _| {
                div()
                    .id(SharedString::from(id.clone()))
                    .test_support()
                    .role(Role::Alert)
                    .aria_label(problem.clone())
                    .text_color(danger)
                    .child(problem.clone())
            });
        }
        Some(form_field)
    }

    fn render_uri(&self, cx: &App) -> impl IntoElement {
        let tokens = cx.tokens();
        let status = self.uri_status.as_ref().map(|status| match status {
            UriStatus::Filled { password: true } => {
                (t!(cx, "connection-uri-filled-password"), tokens.text_muted)
            }
            UriStatus::Filled { password: false } => {
                (t!(cx, "connection-uri-filled"), tokens.text_muted)
            }
            UriStatus::Invalid(err) => (uri_problem(err, cx), tokens.status_danger),
        });
        v_flex()
            .gap(scale::SPACE_XS)
            .child(
                Input::new(&self.uri)
                    .id("connection-uri")
                    .aria_label(t!(cx, "connection-uri-label"))
                    .prefix(Icon::new(IconName::Network).small()),
            )
            .children(status.map(|(message, color)| {
                div()
                    .id("connection-uri-status")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(message.clone())
                    .text_xs()
                    .text_color(color)
                    .child(message)
            }))
    }

    fn render_environment(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let choices: [Option<Environment>; 4] = [
            None,
            Some(Environment::Development),
            Some(Environment::Staging),
            Some(Environment::Production),
        ];
        let selected = choices
            .iter()
            .position(|choice| *choice == self.form.environment());
        let tokens = *cx.tokens();
        let radios = choices.map(|choice| {
            let (id, name) = match choice {
                None => (
                    "connection-environment-none",
                    t!(cx, "connection-environment-none"),
                ),
                Some(Environment::Development) => (
                    "connection-environment-development",
                    environment_name(Environment::Development, cx),
                ),
                Some(Environment::Staging) => (
                    "connection-environment-staging",
                    environment_name(Environment::Staging, cx),
                ),
                Some(Environment::Production) => (
                    "connection-environment-production",
                    environment_name(Environment::Production, cx),
                ),
            };
            let radio = Radio::new(id).label(name);
            match choice {
                Some(environment) => radio.text_color(environment_color(environment, &tokens)),
                None => radio,
            }
        });
        RadioGroup::horizontal("connection-environment")
            .children(radios)
            .selected_index(selected)
            .on_change(cx.listener(move |this, index: &usize, _, cx| {
                if let Some(choice) = choices.get(*index) {
                    this.set_environment(*choice, cx);
                }
            }))
    }

    /// The color choice: "Environment color", then a swatch for each named color. Each choice is
    /// a radio named after its color, so the arrow keys move through them and a screen reader
    /// reads the color out.
    fn render_color(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let swatch = |color| {
            div()
                .flex_none()
                .size(scale::SIZE_ICON)
                .rounded(scale::RADIUS_SM)
                .bg(color)
        };
        let environment = self
            .form
            .environment()
            .map_or(tokens.env_none, |environment| {
                environment_color(environment, &tokens)
            });
        let follow = Radio::new("connection-color-environment").child(
            h_flex()
                .gap(scale::SPACE_XS)
                .child(swatch(environment))
                .child(t!(cx, "connection-color-environment")),
        );
        let follow = follow.accessibility_label(t!(cx, "connection-color-environment"));
        let colors = ProfileColor::ALL.map(|color| {
            let name = color_name(color, cx);
            Radio::new(SharedString::from(format!(
                "connection-color-{}",
                color.key()
            )))
            .accessibility_label(name.clone())
            .tooltip(name)
            .child(swatch(tokens.connection_color(color)))
        });
        let selected = match self.form.color() {
            None => Some(0),
            Some(chosen) => ProfileColor::ALL
                .iter()
                .position(|color| *color == chosen)
                .map(|index| index + 1),
        };
        RadioGroup::horizontal("connection-color")
            .child(follow)
            .children(colors)
            .selected_index(selected)
            .on_change(cx.listener(|this, index: &usize, _, cx| {
                let color = match index.checked_sub(1) {
                    None => None,
                    Some(index) => match ProfileColor::ALL.get(index) {
                        Some(color) => Some(*color),
                        None => return,
                    },
                };
                this.set_color(color, cx);
            }))
    }

    fn render_ssl_mode(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = SslMode::ALL
            .iter()
            .position(|mode| *mode == self.form.ssl_mode());
        RadioGroup::horizontal("connection-sslmode")
            .children(SslMode::ALL.map(|mode| {
                Radio::new(SharedString::from(format!("connection-sslmode-{mode}")))
                    .label(mode.as_str())
            }))
            .selected_index(selected)
            .on_change(cx.listener(|this, index: &usize, _, cx| {
                if let Some(mode) = SslMode::ALL.get(*index) {
                    this.set_ssl_mode(*mode, cx);
                }
            }))
    }

    fn render_test_status(&self, cx: &App) -> Option<impl IntoElement> {
        let tokens = cx.tokens();
        let profile = self.form.profile().ok()?;
        let (lines, ground, role): (Vec<(SharedString, _)>, _, _) = match &self.test {
            TestStatus::Idle => return None,
            TestStatus::Running => (
                vec![(
                    t!(
                        cx,
                        "connection-test-running",
                        host = profile.host.as_str(),
                        port = profile.port.to_string()
                    ),
                    tokens.text_primary,
                )],
                tokens.surface_raised,
                Role::Status,
            ),
            TestStatus::Passed {
                server_version,
                encryption,
            } => {
                let encryption_color = if encryption.is_encrypted() {
                    tokens.text_muted
                } else {
                    tokens.status_warning
                };
                (
                    vec![
                        (
                            t!(
                                cx,
                                "connection-test-passed",
                                version = server_version.as_str()
                            ),
                            tokens.text_primary,
                        ),
                        (encryption_message(*encryption, cx), encryption_color),
                    ],
                    tokens.status_success_soft,
                    Role::Status,
                )
            }
            TestStatus::Failed(failure) => {
                let mut lines = vec![(failure.title(&profile, cx), tokens.text_primary)];
                lines.extend(
                    failure
                        .fix(&profile, cx)
                        .map(|fix| (fix, tokens.text_primary)),
                );
                lines.extend(
                    failure
                        .details(cx)
                        .into_iter()
                        .map(|line| (line, tokens.text_muted)),
                );
                (lines, tokens.status_danger_soft, Role::Alert)
            }
        };
        let label: SharedString = lines
            .iter()
            .map(|(line, _)| line.as_ref())
            .collect::<Vec<_>>()
            .join("\n")
            .into();
        let running = matches!(self.test, TestStatus::Running);
        Some(
            h_flex()
                .id("connection-test-status")
                .test_support()
                .role(role)
                .aria_label(label)
                .items_start()
                .gap(scale::SPACE_SM)
                .p(scale::SPACE_SM)
                .rounded(scale::RADIUS_MD)
                .bg(ground)
                .when(running, |status| status.child(Spinner::new().small()))
                .child(
                    v_flex().flex_1().min_w_0().gap(scale::SPACE_XXS).children(
                        lines
                            .into_iter()
                            .map(|(line, color)| div().text_color(color).child(line)),
                    ),
                ),
        )
    }
}

impl ConnectionEditor {
    /// What the protected switch means for this connection, under the switches.
    fn render_protection(&self, cx: &App) -> impl IntoElement {
        let tokens = cx.tokens();
        let protection = self.form.protection();
        let text = match protection {
            Protection::Production => t!(cx, "connection-protection-production"),
            Protection::Marked => t!(cx, "connection-protection-marked"),
            Protection::Off => t!(cx, "connection-protection-off"),
            Protection::ProductionOff => t!(cx, "connection-protection-production-off"),
        };
        let color = if protection == Protection::ProductionOff {
            tokens.status_warning
        } else {
            tokens.text_muted
        };
        div()
            .id("connection-protection")
            .test_support()
            .role(Role::Note)
            .aria_label(text.clone())
            .text_xs()
            .text_color(color)
            .child(text)
    }
}

impl Render for ConnectionEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let running = matches!(self.test, TestStatus::Running);
        let new = self.id.is_none();
        let production = self
            .form
            .profile()
            .ok()
            .filter(is_production)
            .map(|_| t!(cx, "connection-production-warning"));
        let save_failure = self
            .save_failure
            .as_ref()
            .map(|failure| failure.message(cx));

        let main = Form::new()
            .columns(2)
            .children(self.render_input(Field::Name, cx))
            .children(self.render_input(Field::Folder, cx))
            .children(self.render_input(Field::Host, cx))
            .children(self.render_input(Field::Port, cx))
            .children(self.render_input(Field::Database, cx))
            .children(self.render_input(Field::User, cx))
            .children(
                self.render_input(Field::Password, cx)
                    .map(|f| f.col_span(2)),
            );
        let advanced = self.advanced_open.then(|| {
            Form::new()
                .columns(2)
                .children(self.render_input(Field::RootCert, cx))
                .children(self.render_input(Field::Crl, cx))
                .children(self.render_input(Field::ClientCert, cx))
                .children(self.render_input(Field::ClientKey, cx))
                .children(self.render_input(Field::Options, cx).map(|f| f.col_span(2)))
        });

        let primary_connect = new;
        v_flex()
            .id("connection-editor")
            .test_support()
            .key_context(EDITOR_CONTEXT)
            .track_focus(&self.focus_handle)
            .gap(scale::SPACE_MD)
            .on_action(
                cx.listener(|this, _: &SaveConnection, window, cx| this.save(false, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SaveAndConnect, window, cx| this.save(true, window, cx)),
            )
            .on_action(cx.listener(|this, _: &TestConnection, window, cx| this.test(window, cx)))
            .child(self.render_uri(cx))
            .child(main)
            .child(
                v_flex()
                    .gap(scale::SPACE_XS)
                    .child(
                        div()
                            .text_color(tokens.text_muted)
                            .child(t!(cx, "connection-field-sslmode")),
                    )
                    .child(self.render_ssl_mode(cx)),
            )
            .child(
                v_flex()
                    .gap(scale::SPACE_XS)
                    .child(
                        div()
                            .text_color(tokens.text_muted)
                            .child(t!(cx, "connection-field-environment")),
                    )
                    .child(self.render_environment(cx)),
            )
            .children(production.map(|warning| {
                production_band(&tokens)
                    .id("connection-production-warning")
                    .test_support()
                    .role(Role::Note)
                    .aria_label(warning.clone())
                    .px(scale::SPACE_SM)
                    .py(scale::SPACE_XS)
                    .rounded(scale::RADIUS_MD)
                    .child(warning)
            }))
            .child(
                v_flex()
                    .gap(scale::SPACE_XS)
                    .child(
                        div()
                            .text_color(tokens.text_muted)
                            .child(t!(cx, "connection-field-color")),
                    )
                    .child(self.render_color(cx)),
            )
            .child(
                v_flex()
                    .gap(scale::SPACE_XS)
                    .child(
                        h_flex()
                            .gap(scale::SPACE_XL)
                            .child(
                                Switch::new("connection-read-only")
                                    .label(t!(cx, "connection-field-read-only"))
                                    .checked(self.form.read_only())
                                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                        this.set_read_only(*checked, cx)
                                    })),
                            )
                            .child(
                                Switch::new("connection-protected")
                                    .label(t!(cx, "connection-field-protected"))
                                    .checked(self.form.protected())
                                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                        this.set_protected(*checked, cx)
                                    })),
                            ),
                    )
                    .child(self.render_protection(cx)),
            )
            .child(
                h_flex()
                    .gap(scale::SPACE_XL)
                    .child(
                        Switch::new("connection-save-password")
                            .label(t!(cx, "connection-field-save-password"))
                            .checked(self.form.save_password())
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.set_save_password(*checked, cx)
                            })),
                    )
                    .child(
                        Switch::new("connection-keep-history")
                            .label(t!(cx, "connection-field-keep-history"))
                            .tooltip(t!(cx, "connection-field-keep-history-tooltip"))
                            .checked(self.form.keep_history())
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.set_keep_history(*checked, cx)
                            })),
                    ),
            )
            .child(
                Button::new("connection-advanced")
                    .ghost()
                    .small()
                    .icon(if self.advanced_open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .label(t!(cx, "connection-advanced"))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_advanced(cx))),
            )
            .children(advanced)
            .children(self.render_test_status(cx))
            .children(save_failure.map(|message| {
                div()
                    .id("connection-save-failure")
                    .test_support()
                    .role(Role::Alert)
                    .aria_label(message.clone())
                    .p(scale::SPACE_SM)
                    .rounded(scale::RADIUS_MD)
                    .bg(tokens.status_danger_soft)
                    .child(message)
            }))
            .child(
                h_flex()
                    .gap(scale::SPACE_SM)
                    .child(
                        Button::new("connection-test")
                            .label(if running {
                                t!(cx, "connection-test-cancel")
                            } else {
                                t!(cx, "connection-test")
                            })
                            .on_click(cx.listener(|this, _, window, cx| this.test(window, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("connection-cancel")
                            .label(t!(cx, "connection-cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("connection-save")
                            .label(t!(cx, "connection-save"))
                            .when(!primary_connect, |button| button.primary())
                            .loading(self.saving)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save(false, window, cx)),
                            ),
                    )
                    .child(
                        Button::new("connection-save-and-connect")
                            .label(t!(cx, "connection-save-and-connect"))
                            .when(primary_connect, |button| button.primary())
                            .loading(self.saving)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save(true, window, cx)),
                            ),
                    ),
            )
    }
}

/// Opens the connection form in a dialog over `window`: for the profile `id`, or for a new
/// connection when `id` is `None`. Returns the form, or `None` when `id` names no profile.
pub fn open_editor(
    id: Option<ProfileId>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<ConnectionEditor>> {
    let form = match &id {
        Some(id) => ConnectionForm::edit(manager(cx).read(cx).profile(id)?),
        None => ConnectionForm::new(),
    };
    Some(open_form(id, form, window, cx))
}

/// Opens the form for a new connection over `window`, starting in `folder`, such as the folder
/// selected in the connection list.
pub fn open_new_editor(
    folder: Option<&FolderPath>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ConnectionEditor> {
    open_form(None, ConnectionForm::new().in_folder(folder), window, cx)
}

fn open_form(
    id: Option<ProfileId>,
    form: ConnectionForm,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ConnectionEditor> {
    let title = match &id {
        Some(_) => t!(cx, "connection-edit-title"),
        None => t!(cx, "connection-new-title"),
    };
    let editor = cx.new(|cx| ConnectionEditor::new(id, form, window, cx));
    let focus_first = Cell::new(true);
    let shown = editor.clone();
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus_first.replace(false) {
            let target = shown.read(cx).initial_focus(cx);
            target.focus(window, cx);
        }
        let submitting = shown.clone();
        dialog
            .w(scale::SIZE_DIALOG_FORM)
            .title(title.clone())
            .child(shown.clone())
            // Enter confirms the dialog. Saving closes it once the connection is saved; until
            // then it stays open, so a failure can be shown in it.
            .on_ok(move |_, window, cx| {
                submitting.update(cx, |editor, cx| editor.submit(window, cx));
                false
            })
    });
    editor
}
