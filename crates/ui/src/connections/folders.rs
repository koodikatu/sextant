//! Which connection folders are collapsed in the sidebar, remembered between runs in the state
//! file ([`crate::app_state`]).
//!
//! The collapsed folders are app-wide, so every window's list shows the same. A change is saved
//! at once. Renaming a folder keeps it collapsed, and deleting it forgets it.

use std::collections::BTreeSet;

use gpui_kit::{App, Global};
use sextant_core::folder::FolderPath;

/// The collapsed folders.
#[derive(Default)]
pub(crate) struct CollapsedFolders {
    folders: BTreeSet<FolderPath>,
    /// Whether a folder was collapsed or expanded since startup, so the state file's list
    /// doesn't replace this run's.
    changed: bool,
}

impl Global for CollapsedFolders {}

/// The folders collapsed in the sidebar.
pub fn collapsed(cx: &App) -> BTreeSet<FolderPath> {
    cx.try_global::<CollapsedFolders>()
        .map(|state| state.folders.clone())
        .unwrap_or_default()
}

/// Collapses `folder`, or expands it, and saves the change in the background.
pub fn set_collapsed(folder: &FolderPath, collapsed: bool, cx: &mut App) {
    let state = cx.default_global::<CollapsedFolders>();
    let changed = if collapsed {
        state.folders.insert(folder.clone())
    } else {
        state.folders.remove(folder)
    };
    if changed {
        state.changed = true;
        crate::app_state::save(cx);
    }
}

/// Keeps the folder `from`, renamed to `to`, collapsed if it was.
pub(crate) fn renamed(from: &FolderPath, to: FolderPath, cx: &mut App) {
    let state = cx.default_global::<CollapsedFolders>();
    if state.folders.remove(from) {
        state.folders.insert(to);
        state.changed = true;
        crate::app_state::save(cx);
    }
}

/// Forgets the deleted folder `folder`.
pub(crate) fn forget(folder: &FolderPath, cx: &mut App) {
    set_collapsed(folder, false, cx);
}

/// Takes in the folders the state file remembers as collapsed. Folders collapsed or expanded in
/// this run before the file was read win; returns whether that makes the list differ from the
/// file's, so the file needs saving.
pub(crate) fn restore(stored: &BTreeSet<FolderPath>, cx: &mut App) -> bool {
    let state = cx.default_global::<CollapsedFolders>();
    if state.changed {
        return state.folders != *stored;
    }
    state.folders = stored.clone();
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    fn folder(name: &str) -> FolderPath {
        FolderPath::new(name).unwrap()
    }

    #[gpui_kit::test]
    fn collapsing_renaming_and_forgetting_folders(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert!(collapsed(cx).is_empty());
            assert!(!restore(&BTreeSet::from([folder("Stored")]), cx));
            assert_eq!(collapsed(cx), BTreeSet::from([folder("Stored")]));

            set_collapsed(&folder("Clients"), true, cx);
            renamed(&folder("Clients"), folder("Customers"), cx);
            renamed(&folder("Missing"), folder("Other"), cx);
            assert_eq!(
                collapsed(cx),
                BTreeSet::from([folder("Customers"), folder("Stored")])
            );
            forget(&folder("Stored"), cx);
            assert_eq!(collapsed(cx), BTreeSet::from([folder("Customers")]));
        });
    }

    #[gpui_kit::test]
    fn changes_before_the_file_is_read_win(cx: &mut TestAppContext) {
        cx.update(|cx| {
            set_collapsed(&folder("Clients"), true, cx);
            assert!(restore(&BTreeSet::from([folder("Stored")]), cx));
            assert_eq!(collapsed(cx), BTreeSet::from([folder("Clients")]));
            // When the file already holds the same, it needs no saving.
            assert!(!restore(&BTreeSet::from([folder("Clients")]), cx));
        });
    }
}
