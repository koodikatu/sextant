//! Asking for a password when the server needs one and none is saved.

use std::cell::Cell;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, Role, SharedString,
    TestSupportExt as _, Window, div, prelude::*,
};
use sextant_core::connection::ProfileId;
use sextant_core::secret::Secret;

use super::manager::manager;
use crate::t;
use crate::theme::{ActiveTokens as _, scale};

/// The password prompt for one connection.
pub struct PasswordPrompt {
    id: ProfileId,
    password: Entity<InputState>,
    focus_handle: FocusHandle,
}

impl PasswordPrompt {
    fn new(id: ProfileId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        Self {
            id,
            password,
            focus_handle: cx.focus_handle(),
        }
    }

    /// The profile the password is for.
    pub fn profile_id(&self) -> &ProfileId {
        &self.id
    }

    /// Connects with the password typed, and closes the prompt.
    pub fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.password.read(cx).value().to_string();
        let password = Secret::new(typed);
        let origin = Some(window.window_handle());
        let id = self.id.clone();
        window.close_dialog(cx);
        manager(cx)
            .update(cx, |manager, cx| {
                manager.open(id, Some(password), origin, cx)
            })
            .detach();
    }
}

impl Focusable for PasswordPrompt {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PasswordPrompt {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let manager = manager(cx);
        let profile = manager.read(cx).profile(&self.id).cloned();
        let (message, kept) = match &profile {
            Some(profile) => (
                t!(
                    cx,
                    "connection-password-message",
                    name = profile.name.as_str(),
                    user = profile.user.as_str()
                ),
                if profile.save_password {
                    t!(cx, "connection-password-saved")
                } else {
                    t!(cx, "connection-password-session")
                },
            ),
            None => (SharedString::default(), SharedString::default()),
        };
        v_flex()
            .id("connection-password-prompt")
            .test_support()
            .track_focus(&self.focus_handle)
            .gap(scale::SPACE_MD)
            .child(
                div()
                    .id("connection-password-message")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(message.clone())
                    .child(message),
            )
            .child(
                Input::new(&self.password)
                    .id("connection-password-input")
                    .aria_label(t!(cx, "connection-field-password"))
                    .mask_toggle(),
            )
            .child(div().text_xs().text_color(tokens.text_muted).child(kept))
            .child(
                h_flex()
                    .gap(scale::SPACE_SM)
                    .justify_end()
                    .child(
                        Button::new("connection-password-cancel")
                            .label(t!(cx, "connection-cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("connection-password-connect")
                            .primary()
                            .label(t!(cx, "connection-connect"))
                            .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
                    ),
            )
    }
}

/// Asks for the password of the profile `id` in a dialog over `window`, then connects with it.
pub fn open_password_prompt(
    id: ProfileId,
    window: &mut Window,
    cx: &mut App,
) -> Entity<PasswordPrompt> {
    let prompt = cx.new(|cx| PasswordPrompt::new(id, window, cx));
    let title = t!(cx, "connection-password-title");
    let focus_first = Cell::new(true);
    let shown = prompt.clone();
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus_first.replace(false) {
            let input = shown.read(cx).password.focus_handle(cx);
            input.focus(window, cx);
        }
        let connecting = shown.clone();
        dialog
            .w(scale::SIZE_DIALOG_PROMPT)
            .title(title.clone())
            .child(shown.clone())
            // Enter confirms the dialog: connect with the password typed. Connecting closes it.
            .on_ok(move |_, window, cx| {
                connecting.update(cx, |prompt, cx| prompt.connect(window, cx));
                false
            })
    });
    prompt
}
