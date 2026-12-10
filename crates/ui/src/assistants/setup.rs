//! "Set up AI assistant access": turns access on and shows what to put into an MCP client's
//! configuration, ready to copy.
//!
//! The configuration starts `sextant mcp` with the path of the running app, so it works for the
//! package that is installed, wherever it is. Sextant doesn't write any client's configuration
//! itself: each client keeps it elsewhere, and changing another program's files unasked is
//! not ours to do.

use std::cell::Cell;
use std::path::Path;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, Focusable, IntoElement,
    Render, Role, SharedString, Subscription, TestSupportExt as _, Window, div, prelude::*,
};
use serde_json::json;

use super::{AccessState, access};
use crate::theme::{ActiveTokens as _, scale};
use crate::{settings, t};

/// The configuration that makes an MCP client start the bridge at `command`: the
/// `mcpServers` format that Claude Desktop, Claude Code's project files and most other clients
/// read.
pub fn client_config(command: &Path) -> String {
    let config = json!({
        "mcpServers": {
            (sextant_mcp::server_name()): {
                "command": command.to_string_lossy(),
                "args": [sextant_mcp::COMMAND],
            }
        }
    });
    serde_json::to_string_pretty(&sextant_mcp::sorted(&config)).unwrap_or_default()
}

/// The shell command that adds the bridge at `command` to Claude Code.
pub fn claude_code_command(command: &Path) -> String {
    format!(
        "claude mcp add {} -- {} {}",
        sextant_mcp::server_name(),
        shell_quote(&command.to_string_lossy()),
        sextant_mcp::COMMAND
    )
}

/// `text` as one word for a POSIX shell: as it is when it has nothing the shell treats
/// specially, else in single quotes.
fn shell_quote(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+:@%=,".contains(c));
    if plain {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// The dialog's state.
pub struct SetupDialog {
    config: String,
    command: String,
    focus_handle: FocusHandle,
    _access: Subscription,
}

impl SetupDialog {
    fn new(cx: &mut Context<Self>) -> Self {
        let program = std::env::current_exe().unwrap_or_else(|_| sextant_mcp::server_name().into());
        let access = access(cx);
        let observed = cx.observe(&access, |_, _, cx| cx.notify());
        Self {
            config: client_config(&program),
            command: claude_code_command(&program),
            focus_handle: cx.focus_handle(),
            _access: observed,
        }
    }

    /// The configuration shown, to copy into a client.
    pub fn config(&self) -> &str {
        &self.config
    }

    /// The command shown, for Claude Code.
    pub fn command(&self) -> &str {
        &self.command
    }

    /// Copies the configuration to the clipboard.
    pub fn copy_config(&self, cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.config.clone()));
    }

    /// Copies the Claude Code command to the clipboard.
    pub fn copy_command(&self, cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.command.clone()));
    }
}

impl Focusable for SetupDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// `text` in a monospaced block, a line at a time.
fn code_block(id: &'static str, text: &str, cx: &App) -> impl IntoElement + use<> {
    let tokens = *cx.tokens();
    div()
        .id(id)
        .test_support()
        .role(Role::Document)
        .aria_label(SharedString::from(text.to_owned()))
        .p(scale::SPACE_SM)
        .rounded(scale::RADIUS_MD)
        .border(scale::SIZE_BORDER)
        .border_color(tokens.border_subtle)
        .bg(tokens.surface_canvas)
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(scale::TEXT_MONO)
        .children(
            text.lines()
                .map(|line| div().child(SharedString::from(line.to_owned())))
                .collect::<Vec<_>>(),
        )
}

impl Render for SetupDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let (status, color) = match access(cx).read(cx).state().clone() {
            AccessState::On(_) => (t!(cx, "assistant-setup-status-on"), tokens.status_success),
            AccessState::Starting => (t!(cx, "assistant-setup-status-starting"), tokens.text_muted),
            AccessState::Off => (t!(cx, "assistant-setup-status-off"), tokens.text_muted),
            AccessState::Failed(reason) => (
                t!(
                    cx,
                    "assistant-setup-status-failed",
                    reason = reason.to_string()
                ),
                tokens.status_danger,
            ),
        };
        v_flex()
            .id("assistant-setup")
            .test_support()
            .track_focus(&self.focus_handle)
            .gap(scale::SPACE_MD)
            .child(
                div()
                    .id("assistant-setup-status")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(status.clone())
                    .text_color(color)
                    .child(status),
            )
            .child(div().child(t!(cx, "assistant-setup-explanation")))
            .child(
                div()
                    .text_color(tokens.text_muted)
                    .child(t!(cx, "assistant-setup-config-label")),
            )
            .child(code_block("assistant-setup-config", &self.config, cx))
            .child(
                div()
                    .text_color(tokens.text_muted)
                    .child(t!(cx, "assistant-setup-command-label")),
            )
            .child(code_block("assistant-setup-command", &self.command, cx))
            .child(
                div()
                    .text_xs()
                    .text_color(tokens.text_muted)
                    .child(t!(cx, "assistant-setup-turn-off-hint")),
            )
            .child(
                h_flex()
                    .gap(scale::SPACE_SM)
                    .justify_end()
                    .child(
                        Button::new("assistant-setup-close")
                            .label(t!(cx, "assistant-setup-close"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("assistant-setup-copy-command")
                            .label(t!(cx, "assistant-setup-copy-command"))
                            .on_click(cx.listener(|this, _, _, cx| this.copy_command(cx))),
                    )
                    .child(
                        Button::new("assistant-setup-copy-config")
                            .primary()
                            .label(t!(cx, "assistant-setup-copy-config"))
                            .on_click(cx.listener(|this, _, _, cx| this.copy_config(cx))),
                    ),
            )
    }
}

/// Turns access on and opens the dialog over `window`. Enter copies the configuration and
/// closes it.
pub fn open(window: &mut Window, cx: &mut App) -> Entity<SetupDialog> {
    settings::update(cx, |settings| settings.assistant_access = true);
    let dialog = cx.new(SetupDialog::new);
    let title = t!(cx, "assistant-setup-title");
    let focus_first = Cell::new(true);
    let shown = dialog.clone();
    window.open_dialog(cx, move |modal, window, cx| {
        if focus_first.replace(false) {
            let focus = shown.read(cx).focus_handle.clone();
            focus.focus(window, cx);
        }
        let copying = shown.clone();
        modal
            .w(scale::SIZE_DIALOG_FORM)
            .title(title.clone())
            .child(shown.clone())
            .on_ok(move |_, _, cx| {
                let config = copying.read(cx).config.clone();
                cx.write_to_clipboard(ClipboardItem::new_string(config));
                true
            })
    });
    dialog
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn the_configuration_starts_the_bridge_of_this_installation() {
        let config = client_config(Path::new("/usr/bin/sextant"));
        insta::assert_snapshot!(config, @r#"
        {
          "mcpServers": {
            "sextant": {
              "args": [
                "mcp"
              ],
              "command": "/usr/bin/sextant"
            }
          }
        }
        "#);
        assert_eq!(
            claude_code_command(Path::new("/usr/bin/sextant")),
            "claude mcp add sextant -- /usr/bin/sextant mcp"
        );
    }

    #[test]
    fn paths_with_spaces_or_quotes_are_quoted_for_the_shell() {
        let program = PathBuf::from("/Users/a b/Sextant.app/Contents/MacOS/sex'tant");
        assert_eq!(
            claude_code_command(&program),
            r"claude mcp add sextant -- '/Users/a b/Sextant.app/Contents/MacOS/sex'\''tant' mcp"
        );
        assert_eq!(shell_quote(""), "''");
    }
}
