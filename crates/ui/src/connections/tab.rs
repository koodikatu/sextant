//! The tab of an opened connection: the connection's environment on a band across the top,
//! which server it is on and how it is encrypted, and, while it is open, its schema browser.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Role,
    SharedString, Subscription, TestSupportExt as _, Window, div, prelude::*,
};
use sextant_core::connection::ProfileId;
use sextant_core::schema::SchemaObject;
use sextant_pg::{Connection, LostReason};

use super::editor::encryption_message;
use super::manager::{ConnectionManager, SessionState, manager};
use super::{connection_tags, is_production, marker_color, production_band};
use crate::schema_browser::{BrowserEvent, SchemaBrowser, SchemaSource};
use crate::schema_model::schema_model;
use crate::t;
use crate::theme::{ActiveTokens as _, scale};
use crate::transactions::{self, Closing};
use crate::workspace::TabItem;

/// What a connection's tab asks the workspace to do.
#[derive(Clone, Debug, PartialEq)]
pub enum ConnectionTabEvent {
    /// Show the rows of a table or view of this connection by running `sql`.
    OpenData {
        /// The connection.
        profile: ProfileId,
        /// The table or view.
        object: Box<SchemaObject>,
        /// The query that reads it.
        sql: String,
    },
    /// Open the same saved connection on another database of its server, in a tab of its own.
    OpenDatabase {
        /// The connection.
        profile: ProfileId,
        /// The database's name.
        database: String,
    },
}

/// The schema browser of the open connection, and which connection it browses.
struct Browser {
    connection: Arc<Connection>,
    view: Entity<SchemaBrowser>,
    _events: Subscription,
}

/// The tab of one connection.
pub struct ConnectionTab {
    id: ProfileId,
    manager: Entity<ConnectionManager>,
    focus_handle: FocusHandle,
    browser: Option<Browser>,
    _observe: Subscription,
}

impl EventEmitter<ConnectionTabEvent> for ConnectionTab {}

impl ConnectionTab {
    /// The tab of the profile `id`'s connection.
    pub fn new(id: ProfileId, cx: &mut Context<Self>) -> Self {
        let manager = manager(cx);
        let observe = cx.observe(&manager, |this: &mut Self, _, cx| {
            this.sync_browser(cx);
            cx.notify();
        });
        let mut this = Self {
            id,
            manager,
            focus_handle: cx.focus_handle(),
            browser: None,
            _observe: observe,
        };
        this.sync_browser(cx);
        this
    }

    /// The profile whose connection this is.
    pub fn profile_id(&self) -> &ProfileId {
        &self.id
    }

    /// The schema browser, while the connection is open.
    pub fn browser(&self) -> Option<&Entity<SchemaBrowser>> {
        self.browser.as_ref().map(|browser| &browser.view)
    }

    /// Gives the open connection a schema browser, a new one when the connection was opened
    /// again, and drops it when the connection closes.
    fn sync_browser(&mut self, cx: &mut Context<Self>) {
        let connection = self.manager.read(cx).connection(&self.id);
        let current = self.browser.as_ref().map(|b| Arc::as_ptr(&b.connection));
        match connection {
            Some(connection) if current != Some(Arc::as_ptr(&connection)) => {
                let source: Rc<dyn SchemaSource> = Rc::new(connection.introspector());
                let model = schema_model(&self.id, cx);
                let view = cx.new(|cx| SchemaBrowser::new(model, source, cx));
                let events = cx.subscribe(&view, |this, _, event: &BrowserEvent, cx| {
                    let profile = this.id.clone();
                    cx.emit(match event {
                        BrowserEvent::OpenData { object, sql } => ConnectionTabEvent::OpenData {
                            profile,
                            object: object.clone(),
                            sql: sql.clone(),
                        },
                        BrowserEvent::OpenDatabase { database } => {
                            ConnectionTabEvent::OpenDatabase {
                                profile,
                                database: database.clone(),
                            }
                        }
                    });
                });
                self.browser = Some(Browser {
                    connection,
                    view,
                    _events: events,
                });
            }
            Some(_) => {}
            None => self.browser = None,
        }
    }

    /// Opens the connection again. An open transaction is rolled back, after a warning.
    fn reconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        reconnect(&self.id.clone(), window, cx);
    }

    /// Closes the connection. An open transaction is rolled back, after a warning.
    fn disconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        disconnect(&self.id, window, cx);
    }
}

impl Focusable for ConnectionTab {
    /// The schema tree while the connection is open; the tab itself otherwise.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.browser {
            Some(browser) => browser.view.read(cx).focus_handle(cx),
            None => self.focus_handle.clone(),
        }
    }
}

impl TabItem for ConnectionTab {
    fn tab_title(&self, cx: &App) -> SharedString {
        self.manager
            .read(cx)
            .profile(&self.id)
            .map(|profile| SharedString::from(profile.name.clone()))
            .unwrap_or_default()
    }

    fn connection(&self, _: &App) -> Option<ProfileId> {
        Some(self.id.clone())
    }
}

impl Render for ConnectionTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let manager = self.manager.read(cx);
        let Some(profile) = manager.profile(&self.id).cloned() else {
            return div()
                .id("connection-tab")
                .test_support()
                .track_focus(&self.focus_handle);
        };
        let state = manager.state(&self.id).cloned();
        let outdated = manager.is_outdated(&self.id);
        let target = sextant_store::import::default_name(&profile);

        let banner_text = if is_production(&profile) {
            t!(
                cx,
                "connection-production-banner",
                name = profile.name.as_str()
            )
        } else {
            SharedString::from(profile.name.clone())
        };
        let banner = if is_production(&profile) {
            production_band(&tokens)
        } else {
            div()
                .border_l(scale::SPACE_XS)
                .border_color(marker_color(&profile, &tokens))
                .bg(tokens.surface_chrome)
        }
        .id("connection-tab-banner")
        .test_support()
        .role(Role::Banner)
        .aria_label(banner_text.clone())
        .flex()
        .items_center()
        .gap(scale::SPACE_SM)
        .px(scale::SPACE_MD)
        .h(scale::SIZE_PANE_HEADER)
        .child(div().flex_1().truncate().child(banner_text))
        .children(connection_tags("connection-tab", &profile, &tokens, cx));

        let (status, status_color, connected) = match &state {
            Some(SessionState::Open(connection)) => (
                t!(
                    cx,
                    "connection-tab-connected",
                    version = connection.server_version()
                ),
                tokens.text_primary,
                true,
            ),
            Some(SessionState::Connecting) => (
                t!(cx, "connection-state-connecting"),
                tokens.text_muted,
                false,
            ),
            Some(SessionState::Lost(reason)) => (
                t!(
                    cx,
                    "connection-tab-lost",
                    reason = lost_reason(reason, cx).to_string()
                ),
                tokens.status_danger,
                false,
            ),
            Some(SessionState::Failed(failure)) => {
                (failure.title(&profile, cx), tokens.status_danger, false)
            }
            None => (t!(cx, "connection-tab-closed"), tokens.text_muted, false),
        };
        let encryption = match &state {
            Some(SessionState::Open(connection)) => {
                let encryption = connection.encryption();
                let color = if encryption.is_encrypted() {
                    tokens.text_muted
                } else {
                    tokens.status_warning
                };
                Some((encryption_message(encryption, cx), color))
            }
            _ => None,
        };

        let status = div()
            .id("connection-tab-status")
            .test_support()
            .role(Role::Status)
            .aria_label(status.clone())
            .text_color(status_color)
            .child(status);
        let target = div().text_color(tokens.text_muted).child(target);
        let encryption = encryption.map(|(message, color)| {
            div()
                .id("connection-tab-encryption")
                .test_support()
                .role(Role::Status)
                .aria_label(message.clone())
                .text_color(color)
                .child(message)
        });
        let buttons = h_flex()
            .flex_none()
            .gap(scale::SPACE_SM)
            .child(
                Button::new("connection-tab-reconnect")
                    .small()
                    .when(outdated, |button| button.primary())
                    .label(if outdated {
                        t!(cx, "connection-reconnect-now")
                    } else if connected {
                        t!(cx, "connection-reconnect")
                    } else {
                        t!(cx, "connection-connect")
                    })
                    .tab_stop(false)
                    .on_click(cx.listener(|this, _, window, cx| this.reconnect(window, cx))),
            )
            .when(connected, |row| {
                row.child(
                    Button::new("connection-tab-disconnect")
                        .small()
                        .ghost()
                        .label(t!(cx, "command-disconnect"))
                        .tab_stop(false)
                        .on_click(cx.listener(|this, _, window, cx| this.disconnect(window, cx))),
                )
            });

        let tab = v_flex()
            .id("connection-tab")
            .test_support()
            .track_focus(&self.focus_handle)
            .size_full()
            .child(banner);
        match (&self.browser, connected) {
            // Open: one line about the connection, and the schema browser below it.
            (Some(browser), true) => tab
                .child(
                    h_flex()
                        .flex_none()
                        .gap(scale::SPACE_MD)
                        .px(scale::SPACE_MD)
                        .py(scale::SPACE_XS)
                        .border_b(scale::SIZE_BORDER)
                        .border_color(tokens.border_subtle)
                        .child(div().flex_none().child(status))
                        .child(div().flex_1().min_w_0().truncate().child(target))
                        .children(
                            encryption
                                .map(|encryption| div().min_w_0().truncate().child(encryption)),
                        )
                        .child(buttons),
                )
                .when(outdated, |tab| {
                    let hint = t!(cx, "connection-outdated");
                    tab.child(
                        div()
                            .id("connection-tab-outdated")
                            .test_support()
                            .role(Role::Status)
                            .aria_label(hint.clone())
                            .flex_none()
                            .px(scale::SPACE_MD)
                            .py(scale::SPACE_XS)
                            .border_b(scale::SIZE_BORDER)
                            .border_color(tokens.border_subtle)
                            .text_color(tokens.status_warning)
                            .child(hint),
                    )
                })
                .child(div().flex_1().min_h_0().child(browser.view.clone())),
            _ => tab.child(
                v_flex()
                    .gap(scale::SPACE_SM)
                    .p(scale::SPACE_LG)
                    .child(status)
                    .child(target)
                    .children(encryption)
                    .child(buttons.pt(scale::SPACE_SM)),
            ),
        }
    }
}

/// Closes `id`'s connection, if it is open, and opens it again with its saved settings. An
/// open transaction is rolled back, after a warning; cancelling the warning changes nothing.
///
/// Don't call this while updating the [`ConnectionManager`]: it may update it before
/// returning.
pub fn reconnect(id: &ProfileId, window: &mut Window, cx: &mut App) {
    let manager = manager(cx);
    let reopened = id.clone();
    transactions::confirm_closing(id, Closing::Reconnect, window, cx, move |window, cx| {
        let origin = Some(window.window_handle());
        manager.update(cx, |manager, cx| {
            manager.disconnect(&reopened, cx);
            manager.open(reopened, None, origin, cx).detach();
        });
    });
}

/// Closes `id`'s connection, if it is open. An open transaction is rolled back, after a
/// warning; cancelling the warning changes nothing.
///
/// Don't call this while updating the [`ConnectionManager`]: it may update it before
/// returning.
pub fn disconnect(id: &ProfileId, window: &mut Window, cx: &mut App) {
    let manager = manager(cx);
    let closed = id.clone();
    transactions::confirm_closing(id, Closing::Connection, window, cx, move |_, cx| {
        manager.update(cx, |manager, cx| manager.disconnect(&closed, cx));
    });
}

/// Marks the notification that offers to reconnect a connection whose settings changed, so a
/// newer one for the same connection replaces it.
struct OutdatedNotice;

/// Tells the user, in `window`, that `id`'s open connection still uses the settings it was
/// opened with, and offers to reconnect it with the saved ones. Does nothing when the
/// connection already uses them.
pub(crate) fn offer_reconnect(id: &ProfileId, window: &mut Window, cx: &mut App) {
    let manager = manager(cx);
    let name = {
        let manager = manager.read(cx);
        if !manager.is_outdated(id) {
            return;
        }
        manager
            .profile(id)
            .map(|profile| profile.name.clone())
            .unwrap_or_default()
    };
    let label = t!(cx, "connection-reconnect-now");
    let id = id.clone();
    let note = Notification::new()
        .with_type(NotificationType::Warning)
        .id1::<OutdatedNotice>(SharedString::from(id.as_str().to_owned()))
        .title(t!(cx, "connection-outdated-title", name = name.as_str()))
        .message(t!(cx, "connection-outdated-message"))
        .action(move |_, _, cx| {
            let id = id.clone();
            Button::new("connection-outdated-reconnect")
                .primary()
                .label(label.clone())
                .on_click(cx.listener(move |notification, _, window, cx| {
                    notification.dismiss(window, cx);
                    // It may have been reconnected, or closed, since.
                    if super::manager(cx).read(cx).is_outdated(&id) {
                        reconnect(&id, window, cx);
                    }
                }))
        });
    window.push_notification(note, cx);
}

/// Why a connection was lost, described for the user.
fn lost_reason(reason: &LostReason, cx: &App) -> SharedString {
    match reason {
        LostReason::Terminated(err) => t!(
            cx,
            "connection-lost-terminated",
            message = err.message.as_str()
        ),
        LostReason::Network(detail) => {
            t!(cx, "connection-lost-network", detail = detail.as_str())
        }
        LostReason::Closed => t!(cx, "connection-lost-closed"),
        _ => t!(cx, "connection-lost-other"),
    }
}
