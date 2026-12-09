//! The tab of an opened connection: which server it is on, as whom, how it is encrypted, and
//! the connection's environment, on a band across the top.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, Context, Entity, FocusHandle, Focusable, Role, SharedString, Subscription,
    TestSupportExt as _, Window, div, prelude::*,
};
use sextant_core::connection::ProfileId;
use sextant_pg::LostReason;

use super::editor::encryption_message;
use super::manager::{ConnectionManager, SessionState, manager};
use super::{Disconnect, connection_tags, is_production, marker_color, production_band};
use crate::t;
use crate::theme::{ActiveTokens as _, scale};
use crate::transactions::{self, Closing};
use crate::workspace::TabItem;

/// The tab of one connection.
pub struct ConnectionTab {
    id: ProfileId,
    manager: Entity<ConnectionManager>,
    focus_handle: FocusHandle,
    _observe: Subscription,
}

impl ConnectionTab {
    /// The tab of the profile `id`'s connection.
    pub fn new(id: ProfileId, cx: &mut Context<Self>) -> Self {
        let manager = manager(cx);
        let observe = cx.observe(&manager, |_, _, cx| cx.notify());
        Self {
            id,
            manager,
            focus_handle: cx.focus_handle(),
            _observe: observe,
        }
    }

    /// The profile whose connection this is.
    pub fn profile_id(&self) -> &ProfileId {
        &self.id
    }

    /// Opens the connection again. An open transaction is rolled back, after a warning.
    fn reconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.id.clone();
        let manager = self.manager.clone();
        transactions::confirm_closing(
            &self.id.clone(),
            Closing::Connection,
            window,
            cx,
            move |window, cx| {
                let origin = Some(window.window_handle());
                manager.update(cx, |manager, cx| {
                    manager.disconnect(&id, cx);
                    manager.open(id, None, origin, cx).detach();
                });
            },
        );
    }

    /// Closes the connection. An open transaction is rolled back, after a warning.
    fn disconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.id.clone();
        let manager = self.manager.clone();
        transactions::confirm_closing(
            &self.id.clone(),
            Closing::Connection,
            window,
            cx,
            move |_, cx| manager.update(cx, |manager, cx| manager.disconnect(&id, cx)),
        );
    }
}

impl Focusable for ConnectionTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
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

        div()
            .id("connection-tab")
            .test_support()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &Disconnect, window, cx| this.disconnect(window, cx)))
            .size_full()
            .child(banner)
            .child(
                v_flex()
                    .gap(scale::SPACE_SM)
                    .p(scale::SPACE_LG)
                    .child(
                        div()
                            .id("connection-tab-status")
                            .test_support()
                            .role(Role::Status)
                            .aria_label(status.clone())
                            .text_color(status_color)
                            .child(status),
                    )
                    .child(div().text_color(tokens.text_muted).child(target))
                    .children(encryption.map(|(message, color)| {
                        div()
                            .id("connection-tab-encryption")
                            .test_support()
                            .role(Role::Status)
                            .aria_label(message.clone())
                            .text_color(color)
                            .child(message)
                    }))
                    .child(
                        h_flex()
                            .gap(scale::SPACE_SM)
                            .pt(scale::SPACE_SM)
                            .child(
                                Button::new("connection-tab-reconnect")
                                    .small()
                                    .label(if connected {
                                        t!(cx, "connection-reconnect")
                                    } else {
                                        t!(cx, "connection-connect")
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.reconnect(window, cx)
                                    })),
                            )
                            .when(connected, |row| {
                                row.child(
                                    Button::new("connection-tab-disconnect")
                                        .small()
                                        .ghost()
                                        .label(t!(cx, "command-disconnect"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.disconnect(window, cx)
                                        })),
                                )
                            }),
                    ),
            )
    }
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
