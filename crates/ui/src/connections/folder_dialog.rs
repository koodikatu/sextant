//! The small dialog that names a folder: a new one, or a new name for one.
//!
//! It has one field. Enter saves; a name that is empty, holds a line break or is taken by
//! another folder keeps it open with the reason under the field.

use std::cell::Cell;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, Role, SharedString,
    Subscription, TestSupportExt as _, Window, div, prelude::*,
};
use sextant_core::connection::ProfileId;
use sextant_core::folder::{FolderError, FolderPath};

use super::manager::manager;
use crate::t;
use crate::theme::{ActiveTokens as _, scale};

/// What the dialog is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderPurpose {
    /// Creating a folder, and moving the connection `then_move` into it when there is one.
    New {
        /// The connection to move into the new folder.
        then_move: Option<ProfileId>,
    },
    /// Renaming a folder.
    Rename(FolderPath),
}

/// Why the name can't be saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NameProblem {
    /// The name is empty.
    Empty,
    /// The name holds a line break, a tab or another control character.
    ControlCharacter,
    /// Another folder has the name, ignoring case: the folder named here.
    Taken(String),
}

impl NameProblem {
    fn message(&self, cx: &App) -> SharedString {
        match self {
            Self::Empty => t!(cx, "connection-folder-name-missing"),
            Self::ControlCharacter => t!(cx, "connection-folder-name-invalid"),
            Self::Taken(name) => t!(cx, "connection-folder-exists", name = name.as_str()),
        }
    }
}

/// The folder a name typed for `purpose` gives, or why it can't be used. `folders` are the
/// folders that exist.
///
/// A new folder for a connection may have the name of a folder that exists: the connection then
/// goes into that folder.
pub fn check_name(
    text: &str,
    purpose: &FolderPurpose,
    folders: &[FolderPath],
) -> Result<FolderPath, NameProblem> {
    let folder = FolderPath::new(text).map_err(|err| match err {
        FolderError::ControlCharacter => NameProblem::ControlCharacter,
        FolderError::EmptyName | FolderError::Depth => NameProblem::Empty,
    })?;
    let taken = folders.iter().find(|other| other.same_name(&folder));
    match (purpose, taken) {
        (FolderPurpose::New { then_move: Some(_) }, Some(existing)) => Ok(existing.clone()),
        (FolderPurpose::Rename(from), Some(existing)) if existing == from => Ok(folder),
        (_, Some(existing)) => Err(NameProblem::Taken(existing.name().to_owned())),
        (_, None) => Ok(folder),
    }
}

/// The dialog's state.
pub struct FolderDialog {
    purpose: FolderPurpose,
    name: Entity<InputState>,
    problem: Option<NameProblem>,
    focus_handle: FocusHandle,
    _name_changes: Subscription,
}

impl FolderDialog {
    fn new(purpose: FolderPurpose, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let current = match &purpose {
            FolderPurpose::New { .. } => String::new(),
            FolderPurpose::Rename(folder) => folder.name().to_owned(),
        };
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!(cx, "connection-folder-name-placeholder"))
                .default_value(current)
        });
        let name_changes = cx.subscribe(&name, |this: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && this.problem.take().is_some() {
                cx.notify();
            }
        });
        Self {
            purpose,
            name,
            problem: None,
            focus_handle: cx.focus_handle(),
            _name_changes: name_changes,
        }
    }

    /// What the dialog is for.
    pub fn purpose(&self) -> &FolderPurpose {
        &self.purpose
    }

    /// Why the name couldn't be saved, after "Save" was pressed.
    pub fn problem(&self) -> Option<&NameProblem> {
        self.problem.as_ref()
    }

    /// Saves the folder with the name typed and closes the dialog. With a name that can't be
    /// used, it stays open and says why. Returns whether it saved.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let manager = manager(cx);
        let text = self.name.read(cx).value().to_string();
        let folder = match check_name(&text, &self.purpose, manager.read(cx).folders()) {
            Ok(folder) => folder,
            Err(problem) => {
                self.problem = Some(problem);
                cx.notify();
                return false;
            }
        };
        let saving = manager.update(cx, |manager, cx| match self.purpose.clone() {
            FolderPurpose::New { then_move: None } => manager.create_folder(folder, cx),
            FolderPurpose::New {
                then_move: Some(id),
            } => manager.move_to_folder(id, Some(folder), cx),
            FolderPurpose::Rename(from) => manager.rename_folder(from, folder, cx),
        });
        window.close_dialog(cx);
        cx.spawn_in(window, async move |_, cx| {
            if let Err(failure) = saving.await {
                cx.update(|window, cx| {
                    let message = failure.message(cx);
                    super::editor::notify_error(message, window, cx);
                })
                .ok();
            }
        })
        .detach();
        true
    }
}

impl Focusable for FolderDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for FolderDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let problem = self.problem.as_ref().map(|problem| problem.message(cx));
        v_flex()
            .id("folder-dialog")
            .test_support()
            .track_focus(&self.focus_handle)
            .gap(scale::SPACE_MD)
            .child(
                v_flex()
                    .gap(scale::SPACE_XS)
                    .child(
                        div()
                            .text_color(tokens.text_muted)
                            .child(t!(cx, "connection-folder-name")),
                    )
                    .child(
                        Input::new(&self.name)
                            .id("folder-name")
                            .aria_label(t!(cx, "connection-folder-name")),
                    ),
            )
            .children(problem.map(|message| {
                div()
                    .id("folder-name-problem")
                    .test_support()
                    .role(Role::Alert)
                    .aria_label(message.clone())
                    .text_color(tokens.status_danger)
                    .child(message)
            }))
            .child(
                h_flex()
                    .gap(scale::SPACE_SM)
                    .justify_end()
                    .child(
                        Button::new("folder-cancel")
                            .label(t!(cx, "connection-cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("folder-save")
                            .primary()
                            .label(t!(cx, "connection-folder-save"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save(window, cx);
                            })),
                    ),
            )
    }
}

/// Opens the dialog for `purpose` over `window`, with the name field focused and selected.
pub fn open(purpose: FolderPurpose, window: &mut Window, cx: &mut App) -> Entity<FolderDialog> {
    let title = match &purpose {
        FolderPurpose::New { .. } => t!(cx, "connection-folder-new-title"),
        FolderPurpose::Rename(folder) => {
            t!(cx, "connection-folder-rename-title", name = folder.name())
        }
    };
    let dialog = cx.new(|cx| FolderDialog::new(purpose, window, cx));
    let focus_first = Cell::new(true);
    let shown = dialog.clone();
    window.open_dialog(cx, move |modal, window, cx| {
        if focus_first.replace(false) {
            let name = shown.read(cx).name.clone();
            name.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
        let saving = shown.clone();
        modal
            .w(scale::SIZE_DIALOG_PROMPT)
            .title(title.clone())
            .child(shown.clone())
            // Enter saves; with a name that can't be used the dialog stays open.
            .on_ok(move |_, window, cx| {
                saving.update(cx, |dialog, cx| dialog.save(window, cx));
                false
            })
    });
    dialog
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> FolderPath {
        FolderPath::new(name).unwrap()
    }

    #[test]
    fn names_are_checked_against_the_other_folders() {
        let folders = [folder("Clients"), folder("Internal")];
        let new = FolderPurpose::New { then_move: None };
        assert_eq!(check_name(" Shop ", &new, &folders), Ok(folder("Shop")));
        assert_eq!(check_name("  ", &new, &folders), Err(NameProblem::Empty));
        assert_eq!(
            check_name("a\nb", &new, &folders),
            Err(NameProblem::ControlCharacter)
        );
        assert_eq!(
            check_name("clients", &new, &folders),
            Err(NameProblem::Taken("Clients".into()))
        );

        // A connection's new folder may be one that exists: it goes there.
        let for_connection = FolderPurpose::New {
            then_move: Some(ProfileId::new("a")),
        };
        assert_eq!(
            check_name("CLIENTS", &for_connection, &folders),
            Ok(folder("Clients"))
        );

        // Renaming may change only the case, but not take another folder's name.
        let rename = FolderPurpose::Rename(folder("Clients"));
        assert_eq!(
            check_name("clients", &rename, &folders),
            Ok(folder("clients"))
        );
        assert_eq!(
            check_name("internal", &rename, &folders),
            Err(NameProblem::Taken("Internal".into()))
        );
    }
}
