//! The folder picker: moves a connection into a folder, out of one, or into a new one, without
//! a form.
//!
//! It lists "Top level", the folders and "New folder…", filtered as the user types. When what is
//! typed names no folder, the last choice creates a folder with that name at once; with nothing
//! typed, it asks for a name. Choosing closes the picker and gives focus back to the list.

use std::cell::Cell;

use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::{Icon, IconName, Sizable as _, WindowExt as _, h_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, IntoElement, Render, Role,
    SharedString, TestSupportExt as _, Window, div, prelude::*,
};
use sextant_core::connection::ProfileId;
use sextant_core::folder::FolderPath;

use super::folder_dialog::{self, FolderPurpose};
use super::manager::manager;
use crate::t;
use crate::theme::{ActiveTokens as _, scale};

/// A choice in the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderChoice {
    /// Out of any folder.
    TopLevel,
    /// Into this folder.
    Folder(FolderPath),
    /// Into a new folder: with this name, or with a name asked for when `None`.
    NewFolder(Option<FolderPath>),
}

/// The choices for what is typed, `query`, among `folders`. `top_level` is the name of the top
/// level in the user's language, so it can be searched for too.
///
/// With nothing typed: the top level, every folder and "New folder…". Otherwise the choices
/// whose name has every word typed, then a new folder named as typed when no folder has that
/// name.
pub fn choices(folders: &[FolderPath], query: &str, top_level: &str) -> Vec<FolderChoice> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let matches = |name: &str| {
        let name = name.to_lowercase();
        words.iter().all(|word| name.contains(word.as_str()))
    };
    let mut choices = Vec::new();
    if matches(top_level) {
        choices.push(FolderChoice::TopLevel);
    }
    choices.extend(
        folders
            .iter()
            .filter(|folder| matches(folder.name()))
            .cloned()
            .map(FolderChoice::Folder),
    );
    if words.is_empty() {
        choices.push(FolderChoice::NewFolder(None));
    } else if let Ok(typed) = FolderPath::new(query)
        && !folders.iter().any(|folder| folder.same_name(&typed))
    {
        choices.push(FolderChoice::NewFolder(Some(typed)));
    }
    choices
}

/// The folder picker for one connection, while it is open.
pub struct FolderPicker {
    state: Entity<CommandState>,
    /// The connection to move.
    id: ProfileId,
    /// The folder it is in now.
    current: Option<FolderPath>,
    /// The choices shown, in order, as of the last render.
    shown: Vec<FolderChoice>,
    /// Where focus goes back to once the picker closes.
    restore_focus: Option<FocusHandle>,
}

impl FolderPicker {
    fn new(
        id: ProfileId,
        restore_focus: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let current = manager(cx)
            .read(cx)
            .profile(&id)
            .and_then(|profile| profile.folder.clone());
        let mut picker = Self {
            state: cx.new(|cx| CommandState::new(window, cx)),
            id,
            current,
            shown: Vec::new(),
            restore_focus,
        };
        picker.shown = picker.choices(cx);
        picker
    }

    fn choices(&self, cx: &App) -> Vec<FolderChoice> {
        let query = self.state.read(cx).query(cx);
        choices(
            manager(cx).read(cx).folders(),
            &query,
            &t!(cx, "connection-folder-top-level"),
        )
    }

    /// The names of the choices shown, in order.
    pub fn names(&self, cx: &App) -> Vec<String> {
        self.shown
            .iter()
            .map(|choice| choice_label(choice, cx).to_string())
            .collect()
    }

    /// Takes the choice at `index`: moves the connection, or asks for the new folder's name.
    pub fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(choice) = self.shown.get(index).cloned() else {
            return;
        };
        window.close_dialog(cx);
        if let Some(focus) = &self.restore_focus {
            focus.focus(window, cx);
        }
        let folder = match choice {
            FolderChoice::TopLevel => None,
            FolderChoice::Folder(folder) | FolderChoice::NewFolder(Some(folder)) => Some(folder),
            FolderChoice::NewFolder(None) => {
                folder_dialog::open(
                    FolderPurpose::New {
                        then_move: Some(self.id.clone()),
                    },
                    window,
                    cx,
                );
                return;
            }
        };
        if folder == self.current {
            return;
        }
        let moving = manager(cx).update(cx, |manager, cx| {
            manager.move_to_folder(self.id.clone(), folder, cx)
        });
        cx.spawn_in(window, async move |_, cx| {
            if let Err(failure) = moving.await {
                cx.update(|window, cx| {
                    let message = failure.message(cx);
                    super::editor::notify_error(message, window, cx);
                })
                .ok();
            }
        })
        .detach();
    }
}

/// The text of a choice.
fn choice_label(choice: &FolderChoice, cx: &App) -> SharedString {
    match choice {
        FolderChoice::TopLevel => t!(cx, "connection-folder-top-level"),
        FolderChoice::Folder(folder) => folder.name().to_owned().into(),
        FolderChoice::NewFolder(None) => t!(cx, "connection-folder-new-choice"),
        FolderChoice::NewFolder(Some(folder)) => {
            t!(cx, "connection-folder-new-named", name = folder.name())
        }
    }
}

impl Render for FolderPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.shown = self.choices(cx);
        let tokens = *cx.tokens();
        let items: Vec<CommandItem> = self
            .shown
            .iter()
            .map(|choice| {
                let label = choice_label(choice, cx);
                let icon = match choice {
                    FolderChoice::TopLevel => IconName::ArrowUp,
                    FolderChoice::Folder(_) => IconName::Folder,
                    FolderChoice::NewFolder(_) => IconName::Plus,
                };
                let checked = match choice {
                    FolderChoice::TopLevel => self.current.is_none(),
                    FolderChoice::Folder(folder) => self.current.as_ref() == Some(folder),
                    FolderChoice::NewFolder(_) => false,
                };
                let row_label = label.clone();
                CommandItem::new()
                    .label(label)
                    .checked(checked)
                    .child(move |_, _| {
                        h_flex()
                            .flex_1()
                            .gap(scale::SPACE_SM)
                            .child(
                                Icon::new(icon.clone())
                                    .small()
                                    .text_color(tokens.text_muted),
                            )
                            .child(div().flex_1().truncate().child(row_label.clone()))
                    })
            })
            .collect();
        let on_confirm = cx.entity().downgrade();
        let on_query = cx.entity().downgrade();
        div().id("folder-picker").test_support().child(
            Command::new(&self.state)
                .large()
                .bordered(false)
                .filterable(false)
                .max_h(scale::SIZE_PALETTE_LIST)
                .placeholder(t!(cx, "connection-folder-picker-placeholder"))
                .aria_label(t!(cx, "connection-folder-picker-label"))
                .items(items)
                .empty(|_, _, cx| {
                    let message = t!(cx, "connection-folder-picker-empty");
                    div()
                        .id("folder-picker-empty")
                        .role(Role::Status)
                        .aria_label(message.clone())
                        .test_support()
                        .p(scale::SPACE_MD)
                        .text_color(cx.tokens().text_muted)
                        .child(message)
                })
                .on_query(move |_, _, cx| {
                    on_query.update(cx, |_, cx| cx.notify()).ok();
                })
                .on_confirm(move |index, window, cx| {
                    on_confirm
                        .update(cx, |picker, cx| picker.choose(index.row, window, cx))
                        .ok();
                }),
        )
    }
}

/// Opens the folder picker for the connection `id` over `window`, and returns it. Focus goes
/// back to `restore_focus` once a choice is taken.
pub fn open(
    id: ProfileId,
    restore_focus: Option<FocusHandle>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<FolderPicker> {
    let picker = cx.new(|cx| FolderPicker::new(id, restore_focus, window, cx));
    let focus_query = Cell::new(true);
    let shown = picker.clone();
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus_query.replace(false) {
            let query = shown.read(cx).state.focus_handle(cx);
            query.focus(window, cx);
        }
        dialog
            .w(scale::SIZE_PALETTE_WIDTH)
            .close_button(false)
            .child(shown.clone())
    });
    picker
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> FolderPath {
        FolderPath::new(name).unwrap()
    }

    #[test]
    fn the_choices_follow_what_is_typed() {
        let folders = [folder("Clients"), folder("Internal tools")];
        assert_eq!(
            choices(&folders, "", "Top level"),
            [
                FolderChoice::TopLevel,
                FolderChoice::Folder(folder("Clients")),
                FolderChoice::Folder(folder("Internal tools")),
                FolderChoice::NewFolder(None),
            ]
        );
        assert_eq!(
            choices(&folders, "TOOLS int", "Top level"),
            [
                FolderChoice::Folder(folder("Internal tools")),
                FolderChoice::NewFolder(Some(folder("TOOLS int"))),
            ]
        );
        // A folder that has the name typed: no new one is offered.
        assert_eq!(
            choices(&folders, "clients", "Top level"),
            [FolderChoice::Folder(folder("Clients"))]
        );
        assert_eq!(
            choices(&folders, "top", "Top level"),
            [
                FolderChoice::TopLevel,
                FolderChoice::NewFolder(Some(folder("top")))
            ]
        );
        assert_eq!(
            choices(&[], " Shop ", "Top level"),
            [FolderChoice::NewFolder(Some(folder("Shop")))]
        );
    }
}
