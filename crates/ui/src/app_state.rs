//! The state file ([`sextant_store::state`]): what the app remembers between runs that isn't a
//! setting. It holds the commands recently run from the command palette ([`crate::palette`]),
//! whether the product tour was finished or dismissed ([`crate::tour`]) and which connection
//! folders are collapsed ([`crate::connections`]).
//!
//! [`load`] reads the file off the UI thread at startup and hands each feature its part. Each
//! feature keeps its part in memory and calls [`save`] when it changes; the whole file is then
//! written in the background, one write after another, so the last state always wins.
//!
//! A file that is missing or can't be understood gives an empty state; the problem is logged,
//! never shown. A file written by a newer build is never overwritten.

use std::path::PathBuf;

use gpui_kit::{App, AppContext as _, Global, Task};
use sextant_store::state::{self, AppState, LoadedState, STATE_FILE};

/// The state file and the writes to it.
#[derive(Default)]
struct StateFile {
    /// The file, once [`load`] is called.
    path: Option<PathBuf>,
    /// Whether the file has been read.
    read: bool,
    /// Whether changes are saved to the file: once it has been read, unless a newer build wrote
    /// it.
    can_save: bool,
    /// The last write started. The next one waits for it, so the last state always wins.
    writing: Option<Task<()>>,
}

impl Global for StateFile {}

/// Where the state file lives on this machine: [`STATE_FILE`] in the state directory. `None`
/// when the home directory is unknown.
pub fn default_path() -> Option<PathBuf> {
    sextant_store::fs::default_state_dir().map(|dir| dir.join(STATE_FILE))
}

/// Starts keeping the app's state in the file at `path`: reads it off the UI thread, gives each
/// feature what the file remembers for it, and saves there from now on. Call once, after
/// [`crate::init`].
///
/// What changes before the file is read wins over what the file holds, and is saved once it has
/// been read. The returned task finishes once the file has been read.
pub fn load(path: PathBuf, cx: &mut App) -> Task<()> {
    cx.default_global::<StateFile>().path = Some(path.clone());
    cx.spawn(async move |cx| {
        let loaded = cx
            .background_spawn(async move {
                state::load(sextant_store::fs::read_optional(&path).map_err(|err| err.to_string()))
            })
            .await;
        cx.update(|cx| restore(loaded, cx));
    })
}

/// Whether what the state file remembers is known: once it has been read, or at once when there
/// is no file to read. Until then, the app doesn't offer what the file may say was already done.
pub fn is_known(cx: &App) -> bool {
    cx.try_global::<StateFile>()
        .is_none_or(|file| file.path.is_none() || file.read)
}

/// Takes in the state read from the file and hands each feature its part.
fn restore(loaded: LoadedState, cx: &mut App) {
    for problem in &loaded.problems {
        tracing::warn!(%problem, "state not restored");
    }
    if let Some(version) = loaded.upgraded_from {
        tracing::info!(version, "the state file is upgraded at its next write");
    }
    let palette_changed = crate::palette::restore(loaded.state.recent_commands(), cx);
    let tour_changed = crate::tour::restore(loaded.state.tour(), cx);
    let folders_changed =
        crate::connections::folders::restore(loaded.state.collapsed_folders(), cx);
    let file = cx.default_global::<StateFile>();
    file.read = true;
    file.can_save = loaded.can_save();
    if palette_changed || tour_changed || folders_changed {
        save(cx);
    }
    // Views that depend on the state, such as the tour's offer, show what was read.
    cx.refresh_windows();
}

/// Writes the state in the background, once the writes before have finished. Does nothing
/// before the file has been read, or when it must be kept.
pub(crate) fn save(cx: &mut App) {
    let header = crate::t!(cx, "state-file-header", app = sextant_core::APP_NAME).to_string();
    let state = AppState::with_recent_commands(crate::palette::recent(cx).iter().copied())
        .with_tour(crate::tour::status(cx))
        .with_collapsed_folders(crate::connections::folders::collapsed(cx));
    let file = cx.default_global::<StateFile>();
    let Some(path) = file.path.clone().filter(|_| file.read && file.can_save) else {
        return;
    };
    let previous = file.writing.take();
    let task = cx.spawn(async move |cx| {
        if let Some(previous) = previous {
            previous.await;
        }
        let written = cx
            .background_spawn(async move {
                let text = state::to_toml(&state, &header);
                sextant_store::fs::write_atomic(&path, text.as_bytes())
            })
            .await;
        match written {
            Ok(()) => tracing::debug!("state saved"),
            Err(err) => tracing::warn!(%err, "cannot save the state file"),
        }
    });
    cx.global_mut::<StateFile>().writing = Some(task);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_file_lives_in_the_state_directory() {
        if let (Some(path), Some(dir)) = (default_path(), sextant_store::fs::default_state_dir()) {
            assert_eq!(path, dir.join(STATE_FILE));
        }
    }

    #[gpui_kit::test]
    fn without_a_file_the_state_is_known_at_once(cx: &mut gpui_kit::TestAppContext) {
        assert!(cx.update(|cx| is_known(cx)));
        cx.update(|cx| cx.default_global::<StateFile>().path = Some(PathBuf::from("state.toml")));
        assert!(!cx.update(|cx| is_known(cx)), "known once read");
    }
}
