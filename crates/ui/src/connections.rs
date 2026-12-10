//! The connection manager: the list of saved connections in the sidebar, the form that creates
//! and edits them, testing them, and opening them.
//!
//! - [`ConnectionManager`] (one per app) owns the saved profiles and the open connections.
//! - [`ConnectionList`] is the searchable list in the sidebar, with the connections grouped in
//!   folders. Its model is [`ConnectionTree`]; folders are named in a small dialog
//!   ([`FolderDialog`]) and connections moved between them with a picker ([`FolderPicker`]).
//! - [`ConnectionEditor`] is the form, shown in a dialog, with its model [`ConnectionForm`].
//! - [`ConnectionTab`] is the tab an opened connection gets.
//!
//! The environment's color and name mark a connection wherever it appears: in the list, on its
//! tab, in the status bar and in the form. A color the user chooses replaces the environment's
//! color in the markers, and is named wherever it shows. Production is drawn on a filled red
//! band whatever the color, so it is never mistaken for anything else.

mod editor;
mod folder_dialog;
mod folder_picker;
pub mod folders;
pub mod form;
mod list;
mod manager;
mod problem;
mod prompt;
mod tab;
mod tree;

use gpui_kit::{App, Div, Role, SharedString, TestSupportExt as _, actions, div, prelude::*};
use sextant_core::connection::{ConnectionProfile, Environment, ProfileColor};

pub use editor::{
    ConnectionEditor, TestStatus, encryption_message, field_id, open_editor, open_new_editor,
};
pub use folder_dialog::{FolderDialog, FolderPurpose, NameProblem, check_name};
pub use folder_picker::{FolderChoice, FolderPicker, choices as folder_choices};
pub use form::ConnectionForm;
pub use list::{ConnectionList, folder_scope};
pub use manager::{
    ConnectionManager, Ending, ManagerEvent, SessionState, StoreFailure, TransactionStatus,
    default_path, load, load_with_os_keychain, manager,
};
pub use problem::ConnectionFailure;
pub use prompt::{PasswordPrompt, open_password_prompt};
pub use tab::{ConnectionTab, ConnectionTabEvent, disconnect, reconnect};
pub use tree::{Arrow, ConnectionTree, Entry, Row, RowState, Selection, matches};

use crate::commands::{self, CommandSpec};
use crate::t;
use crate::theme::{Color, Tokens, scale};

/// The key context of the connection list in the sidebar.
pub const LIST_CONTEXT: &str = "ConnectionList";
/// The key context of the connection form.
pub const EDITOR_CONTEXT: &str = "ConnectionEditor";
/// Where the arrows to the right and left collapse and expand folders: the connection list's
/// search field, which leaves them to the text when they don't apply to a folder.
pub const LIST_INPUT_CONTEXT: &str = "ConnectionList > Input";

actions!(
    connections,
    [
        /// Open the selected connection.
        OpenConnection,
        /// Edit the selected connection.
        EditConnection,
        /// Save a copy of the selected connection, with its password.
        DuplicateConnection,
        /// Delete the selected connection, after confirmation.
        DeleteConnection,
        /// Save the connection in the form.
        SaveConnection,
        /// Save the connection in the form and open it.
        SaveAndConnect,
        /// Try to connect with the settings in the form, without saving them. Runs again to
        /// cancel a test that is still running.
        TestConnection,
        /// Close the connection of the active tab.
        Disconnect,
        /// Open the connection of the active tab again, with its saved settings.
        Reconnect,
        /// Create a folder in the connection list, asking for its name.
        NewFolder,
        /// Rename the selected folder, or the folder of the selected connection.
        RenameFolder,
        /// Delete the selected folder, or the folder of the selected connection. Its connections
        /// move to the top level.
        DeleteFolder,
        /// Move the selected connection into a folder, out of one, or into a new one.
        MoveToFolder,
        /// Expand the selected folder, or move into it when it is expanded.
        ExpandFolder,
        /// Collapse the selected folder, or move from a connection to its folder.
        CollapseFolder,
    ]
);

/// Creates the connection manager and registers the connection commands. Called by
/// [`crate::init`].
pub(crate) fn init(cx: &mut App) {
    manager::init(cx);
    commands::register(
        cx,
        [
            CommandSpec::new(OpenConnection, |cx| t!(cx, "command-open-connection"))
                .context(LIST_CONTEXT)
                .default_keys(&["enter"]),
            CommandSpec::new(EditConnection, |cx| t!(cx, "command-edit-connection"))
                .context(LIST_CONTEXT)
                .default_keys(&["f2"]),
            CommandSpec::new(DuplicateConnection, |cx| {
                t!(cx, "command-duplicate-connection")
            })
            .context(LIST_CONTEXT)
            .default_keys(&["secondary-d"]),
            CommandSpec::new(DeleteConnection, |cx| t!(cx, "command-delete-connection"))
                .context(LIST_CONTEXT)
                .default_keys(&["secondary-shift-backspace"]),
            CommandSpec::new(SaveConnection, |cx| t!(cx, "command-save-connection"))
                .context(EDITOR_CONTEXT)
                .default_keys(&["secondary-s"]),
            CommandSpec::new(SaveAndConnect, |cx| t!(cx, "command-save-and-connect"))
                .context(EDITOR_CONTEXT)
                .default_keys(&["secondary-enter"]),
            CommandSpec::new(TestConnection, |cx| t!(cx, "command-test-connection"))
                .context(EDITOR_CONTEXT)
                .default_keys(&["secondary-t"]),
            CommandSpec::new(NewFolder, |cx| t!(cx, "command-new-folder"))
                .context(LIST_CONTEXT)
                .default_keys(&["secondary-alt-n"]),
            CommandSpec::new(RenameFolder, |cx| t!(cx, "command-rename-folder"))
                .context(LIST_CONTEXT)
                .default_keys(&["shift-f2"]),
            CommandSpec::new(DeleteFolder, |cx| t!(cx, "command-delete-folder"))
                .context(LIST_CONTEXT)
                .default_keys(&["secondary-alt-backspace"]),
            CommandSpec::new(MoveToFolder, |cx| t!(cx, "command-move-to-folder"))
                .context(LIST_CONTEXT)
                .default_keys(&["secondary-shift-m"]),
            CommandSpec::new(ExpandFolder, |cx| t!(cx, "command-expand-folder"))
                .context(LIST_INPUT_CONTEXT)
                .default_keys(&["right"]),
            CommandSpec::new(CollapseFolder, |cx| t!(cx, "command-collapse-folder"))
                .context(LIST_INPUT_CONTEXT)
                .default_keys(&["left"]),
            CommandSpec::new(Disconnect, |cx| t!(cx, "command-disconnect"))
                .context(crate::workspace::KEY_CONTEXT),
            CommandSpec::new(Reconnect, |cx| t!(cx, "command-reconnect"))
                .context(crate::workspace::KEY_CONTEXT)
                .default_keys(&["secondary-shift-r"]),
        ],
    );
}

/// The color that marks a connection: the color the user gave it, else its environment's.
pub fn marker_color(profile: &ConnectionProfile, tokens: &Tokens) -> Color {
    match (profile.color, profile.environment) {
        (Some(color), _) => tokens.connection_color(color),
        (None, Some(environment)) => environment_color(environment, tokens),
        (None, None) => tokens.env_none,
    }
}

/// A swatch in a connection's marker color, made from `shape`, which gives its size and form.
///
/// When the marker shows a color the user chose, it is an image named after that color, so the
/// color is never the only cue. The environment's own color needs no name: the environment's
/// tag says it.
pub fn marker(
    id: impl Into<SharedString>,
    shape: Div,
    color: Color,
    chosen: Option<ProfileColor>,
    cx: &App,
) -> impl IntoElement {
    let id: SharedString = id.into();
    let name = chosen.map(|color| color_name(color, cx));
    shape
        .flex_none()
        .bg(color)
        .id(id)
        .when_some(name, |marker, name| {
            marker.role(Role::Image).aria_label(name)
        })
        .test_support()
}

/// The name of a connection color, such as "Teal".
pub fn color_name(color: ProfileColor, cx: &App) -> SharedString {
    match color {
        ProfileColor::Blue => t!(cx, "connection-color-blue"),
        ProfileColor::Teal => t!(cx, "connection-color-teal"),
        ProfileColor::Green => t!(cx, "connection-color-green"),
        ProfileColor::Amber => t!(cx, "connection-color-amber"),
        ProfileColor::Orange => t!(cx, "connection-color-orange"),
        ProfileColor::Red => t!(cx, "connection-color-red"),
        ProfileColor::Violet => t!(cx, "connection-color-violet"),
        ProfileColor::Cyan => t!(cx, "connection-color-cyan"),
    }
}

/// The color of an environment.
pub fn environment_color(environment: Environment, tokens: &Tokens) -> Color {
    match environment {
        Environment::Development => tokens.env_dev,
        Environment::Staging => tokens.env_staging,
        Environment::Production => tokens.env_prod,
    }
}

/// The name of an environment, such as "Production".
pub fn environment_name(environment: Environment, cx: &App) -> SharedString {
    match environment {
        Environment::Development => t!(cx, "connection-environment-development"),
        Environment::Staging => t!(cx, "connection-environment-staging"),
        Environment::Production => t!(cx, "connection-environment-production"),
    }
}

/// The short tag of an environment, such as "PROD", shown next to a connection's name.
pub fn environment_tag(environment: Environment, cx: &App) -> SharedString {
    match environment {
        Environment::Development => t!(cx, "connection-tag-development"),
        Environment::Staging => t!(cx, "connection-tag-staging"),
        Environment::Production => t!(cx, "connection-tag-production"),
    }
}

/// A small outlined tag in `color`, such as an environment's or the read-only mark. Its text is
/// also its accessible name, so the meaning never rests on color alone.
pub fn tag(id: impl Into<SharedString>, text: SharedString, color: Color) -> Div {
    let id: SharedString = id.into();
    div()
        .child(
            div()
                .id(id)
                .test_support()
                .role(Role::Status)
                .aria_label(text.clone())
                .flex_none()
                .px(scale::SPACE_XS)
                .rounded(scale::RADIUS_SM)
                .border(scale::SIZE_BORDER)
                .border_color(color)
                .text_color(color)
                .text_xs()
                .child(text),
        )
        .flex_none()
}

/// The tags of a connection: its environment, read-only if it is, and protected if it is
/// without being tagged production. `scope` keeps their element ids apart from other
/// connections' tags.
pub fn connection_tags(
    scope: &str,
    profile: &ConnectionProfile,
    tokens: &Tokens,
    cx: &App,
) -> Vec<Div> {
    let mut tags = Vec::new();
    if let Some(environment) = profile.environment {
        tags.push(tag(
            format!("{scope}-environment"),
            environment_tag(environment, cx),
            environment_color(environment, tokens),
        ));
    }
    if profile.read_only {
        tags.push(tag(
            format!("{scope}-read-only"),
            t!(cx, "connection-tag-read-only"),
            tokens.text_muted,
        ));
    }
    if profile.is_protected_outside_production() {
        tags.push(tag(
            format!("{scope}-protected"),
            t!(cx, "connection-tag-protected"),
            tokens.status_warning,
        ));
    }
    tags
}

/// Whether a profile is a production connection, drawn on a filled band wherever it appears.
pub fn is_production(profile: &ConnectionProfile) -> bool {
    profile.environment == Some(Environment::Production)
}

/// The colors the status bar draws the active connection in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusBarColors {
    /// The bar's background.
    pub ground: Color,
    /// Text, and the tags that aren't the environment's.
    pub text: Color,
    /// The swatch before the connection's name.
    pub marker: Color,
    /// The color the user chose, when the swatch shows it, so the swatch is named after it.
    pub chosen: Option<ProfileColor>,
}

/// The colors the status bar draws `profile` in. Production fills the bar with the production
/// band whatever color the user chose; any other connection sits on the chrome with its marker
/// color.
pub fn status_bar_colors(profile: &ConnectionProfile, tokens: &Tokens) -> StatusBarColors {
    if is_production(profile) {
        StatusBarColors {
            ground: tokens.env_prod,
            text: tokens.status_danger_contrast,
            marker: tokens.status_danger_contrast,
            chosen: None,
        }
    } else {
        StatusBarColors {
            ground: tokens.surface_chrome,
            text: tokens.text_muted,
            marker: marker_color(profile, tokens),
            chosen: profile.color,
        }
    }
}

/// Starts the element of a production band: filled with the production color, with text that
/// reads on it.
pub fn production_band(tokens: &Tokens) -> Div {
    div()
        .bg(tokens.env_prod)
        .text_color(tokens.status_danger_contrast)
}

#[cfg(test)]
mod tests;
