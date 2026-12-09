use std::fs;
use std::path::PathBuf;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext};
use sextant_store::keymap::KeymapFile;

use super::*;
use crate::keymap::{POLL_INTERVAL, watch};
use crate::workspace::{CloseTab, ToggleResults, Workspace};

/// The app with a keymap file in a temporary directory, and its main window.
struct Harness {
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
    dir: tempfile::TempDir,
}

impl Harness {
    /// Starts the app the way `main` does. `file` is written as the keymap file first, if given.
    async fn open(cx: &mut TestAppContext, file: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(KEYMAP_FILE);
        if let Some(text) = file {
            fs::write(&path, text).unwrap();
        }
        cx.update(crate::init);
        cx.update(|cx| watch(path, cx));
        cx.run_until_parked();
        let (window, workspace) = cx.update(crate::open_main_window).await.unwrap();
        // Focus events only reach an active window, as they do on screen.
        cx.update_window(window, |_, window, _| window.activate_window())
            .unwrap();
        let app = Self {
            window,
            workspace,
            dir,
        };
        app.render(cx);
        app
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join(KEYMAP_FILE)
    }

    fn file(&self) -> Option<String> {
        fs::read_to_string(self.path()).ok()
    }

    /// The keys the file sets for `action`, or `None` when it doesn't name it.
    fn file_keys(&self, action: &str) -> Option<Vec<String>> {
        let file = KeymapFile::parse(&self.file()?).unwrap();
        file.get(action).map(|entry| entry.keys().to_vec())
    }

    fn render(&self, cx: &mut TestAppContext) {
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        cx.run_until_parked();
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        cx.simulate_keystrokes(self.window, keys);
        self.render(cx);
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        cx.simulate_input(self.window, text);
        self.render(cx);
    }

    fn click(&self, cx: &mut TestAppContext, id: impl Into<ElementId>) {
        let id = id.into();
        cx.update_window(self.window, |_, window, cx| window.click(id, cx))
            .unwrap();
        self.render(cx);
    }

    /// Saves the keymap file from outside the app and lets the watcher see it.
    fn save(&self, cx: &mut TestAppContext, text: &str) {
        fs::write(self.path(), text).unwrap();
        cx.executor().advance_clock(POLL_INTERVAL);
        self.render(cx);
    }

    /// Opens the shortcuts view with its default shortcut and returns it.
    fn open_view(&self, cx: &mut TestAppContext) -> Entity<ShortcutsView> {
        self.press(cx, "secondary-shift-k");
        self.view(cx).expect("the shortcuts view opened")
    }

    fn view(&self, cx: &mut TestAppContext) -> Option<Entity<ShortcutsView>> {
        self.workspace
            .read_with(cx, |workspace, _| workspace.shortcuts_view())
    }

    /// Searches for `query` from the search field and moves to the list, keyboard only.
    fn find(&self, cx: &mut TestAppContext, view: &Entity<ShortcutsView>, query: &str) {
        self.press(cx, "secondary-f");
        assert!(self.search_focused(cx, view));
        self.press(cx, "secondary-a backspace");
        self.type_text(cx, query);
        self.press(cx, "enter");
        assert!(self.list_focused(cx, view));
    }

    fn search_focused(&self, cx: &mut TestAppContext, view: &Entity<ShortcutsView>) -> bool {
        let search = view.read_with(cx, |view, cx| view.search().read(cx).focus_handle(cx));
        cx.update_window(self.window, |_, window, _| search.is_focused(window))
            .unwrap()
    }

    fn list_focused(&self, cx: &mut TestAppContext, view: &Entity<ShortcutsView>) -> bool {
        let list = view.read_with(cx, |view, _| view.list_focus().clone());
        cx.update_window(self.window, |_, window, _| list.is_focused(window))
            .unwrap()
    }

    fn visible(&self, cx: &mut TestAppContext, view: &Entity<ShortcutsView>) -> Vec<&'static str> {
        view.read_with(cx, |view, cx| {
            view.visible(cx).iter().map(ShortcutRow::name).collect()
        })
    }

    fn selected(
        &self,
        cx: &mut TestAppContext,
        view: &Entity<ShortcutsView>,
    ) -> Option<&'static str> {
        view.read_with(cx, |view, cx| view.selected(cx))
    }

    /// The accessible label of the element `id`, if it is drawn.
    fn label(&self, cx: &mut TestAppContext, id: impl Into<ElementId>) -> Option<String> {
        let id = id.into();
        cx.update_window(self.window, |_, window, _| {
            window
                .try_find(id)
                .and_then(|element| element.label().map(String::from))
        })
        .unwrap()
    }

    /// What the row of `action` says its shortcuts are.
    fn shown_keys(&self, cx: &mut TestAppContext, action: &str) -> Option<String> {
        self.label(cx, part_id("keys", action))
    }
}

/// The keystrokes bound to `action`, as gpui sees them.
fn bound_keys(cx: &mut TestAppContext, action: &dyn Action) -> Vec<String> {
    cx.update(|cx| {
        cx.key_bindings()
            .borrow()
            .bindings_for_action(action)
            .map(|binding| {
                binding
                    .keystrokes()
                    .iter()
                    .map(|k| k.inner().unparse(cx.platform_info().os))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    })
}

/// `key` with the platform's main modifier, as gpui writes it.
fn main_key(key: &str) -> String {
    let modifier = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    format!("{modifier}-{key}")
}

/// `keys`, written as in the keymap file, the way the view names them on this platform.
fn spoken(cx: &mut TestAppContext, keys: &str) -> String {
    cx.update(|cx| {
        let strokes = parse_keys(keys, cx.platform_info().os).unwrap();
        spoken_keys(&strokes)
    })
}

#[gpui_kit::test]
async fn opens_from_its_shortcut_the_palette_and_the_settings(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    let view = app.open_view(cx);
    assert!(app.search_focused(cx, &view), "focus starts in the search");
    let titles = app
        .workspace
        .read_with(cx, |workspace, cx| workspace.tab_titles(cx));
    assert_eq!(titles, ["Keyboard shortcuts"]);
    // Every command is listed, ordered by name.
    let listed = app.visible(cx, &view).len();
    assert_eq!(listed, cx.update(|cx| commands::commands(cx).len()));
    assert_eq!(
        app.label(cx, "shortcuts-list").as_deref(),
        Some("Keyboard shortcuts")
    );

    drop(view);
    app.press(cx, "secondary-w");
    assert!(app.view(cx).is_none(), "closing the tab drops the view");

    // From the command palette.
    app.press(cx, "secondary-shift-p");
    app.type_text(cx, "keyboard shortcuts");
    app.press(cx, "enter");
    assert!(app.view(cx).is_some(), "the palette opened it");
    app.press(cx, "secondary-w");

    // From the settings view.
    app.press(cx, "secondary-,");
    app.click(cx, "settings-open-shortcuts");
    assert!(app.view(cx).is_some(), "the settings view opened it");
    let count = app
        .workspace
        .read_with(cx, |workspace, _| workspace.tab_count());
    assert_eq!(count, 2);
    app.press(cx, "secondary-shift-k");
    let count = app
        .workspace
        .read_with(cx, |workspace, _| workspace.tab_count());
    assert_eq!(count, 2, "an open view isn't opened twice");
}

#[gpui_kit::test]
async fn search_finds_commands_by_name_and_by_key(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    let view = app.open_view(cx);

    app.type_text(cx, "sidebar");
    let found = app.visible(cx, &view);
    assert!(found.contains(&"workspace::ToggleSidebar"), "{found:?}");
    assert!(found.contains(&"workspace::FocusSidebar"), "{found:?}");
    assert!(!found.contains(&"workspace::CloseTab"), "{found:?}");
    assert_eq!(
        view.read_with(cx, |view, _| view.query().to_string()),
        "sidebar"
    );

    // By key, written the way the platform shows it or the way the keymap file takes it.
    app.press(cx, "secondary-a backspace");
    let typed = if cfg!(target_os = "macos") {
        "Cmd+W"
    } else {
        "Ctrl+W"
    };
    app.type_text(cx, typed);
    assert_eq!(app.visible(cx, &view), ["workspace::CloseTab"]);
    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "secondary-alt-r");
    let found = app.visible(cx, &view);
    assert_eq!(
        found.len(),
        7,
        "every resize chord starts with it: {found:?}"
    );

    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "nothing like this");
    assert!(app.visible(cx, &view).is_empty());
    assert_eq!(app.selected(cx, &view), None);
    let message = app.label(cx, "shortcuts-no-match").unwrap();
    assert!(message.contains("nothing like this"), "{message}");
}

#[gpui_kit::test]
async fn the_keyboard_moves_through_the_list(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    let view = app.open_view(cx);
    app.type_text(cx, "tab");
    let found = app.visible(cx, &view);
    assert!(found.len() >= 3, "{found:?}");

    // Enter moves from the search to the list, on the first match.
    app.press(cx, "enter");
    assert!(app.list_focused(cx, &view));
    assert_eq!(app.selected(cx, &view), Some(found[0]));
    let row = app.label(cx, part_id("row", found[0])).unwrap();
    assert!(!row.is_empty());

    app.press(cx, "down");
    assert_eq!(app.selected(cx, &view), Some(found[1]));
    for _ in 0..found.len() {
        app.press(cx, "down");
    }
    assert_eq!(
        app.selected(cx, &view),
        found.last().copied(),
        "stays on the last"
    );
    for _ in 1..found.len() {
        app.press(cx, "up");
    }
    assert_eq!(app.selected(cx, &view), Some(found[0]));
    // Up from the first row goes back to the search.
    app.press(cx, "up");
    assert!(app.search_focused(cx, &view));

    // The mouse selects a row too.
    app.click(cx, part_id("row", found[2]));
    assert_eq!(app.selected(cx, &view), Some(found[2]));
    assert!(app.list_focused(cx, &view));
}

#[gpui_kit::test]
async fn a_shortcut_recorded_with_the_keyboard_applies_at_once(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    let view = app.open_view(cx);
    app.find(cx, &view, "close tab");
    assert_eq!(app.selected(cx, &view), Some("workspace::CloseTab"));

    app.press(cx, "enter");
    let recording = view.read_with(cx, |view, _| view.recording().cloned());
    assert_eq!(
        recording.map(|recording| (recording.action(), recording.mode())),
        Some(("workspace::CloseTab", RecordMode::Replace))
    );
    let prompt = app.label(cx, "shortcut-recording").unwrap();
    assert_eq!(prompt, "Press the new shortcut");

    // Keys that would do something else are recorded instead.
    app.press(cx, "secondary-shift-x");
    let prompt = app.label(cx, "shortcut-recording").unwrap();
    let pressed = spoken(cx, "secondary-shift-x");
    assert_eq!(prompt, format!("Press the new shortcut {pressed}"));
    assert!(app.view(cx).is_some(), "secondary-shift-x did nothing else");
    assert_eq!(app.file(), None, "nothing is saved before Enter");

    app.press(cx, "enter");
    assert!(view.read_with(cx, |view, _| view.recording().is_none()));
    assert_eq!(
        app.file_keys("workspace::CloseTab"),
        Some(vec!["secondary-shift-x".to_owned()])
    );
    // The new file explains itself: it is the template with the change.
    let text = app.file().unwrap();
    assert!(
        text.contains("# \"workspace::ToggleSidebar\" = \"secondary-b\""),
        "{text}"
    );
    assert_eq!(bound_keys(cx, &CloseTab), [main_key("shift-x")]);
    assert_eq!(app.shown_keys(cx, "workspace::CloseTab"), Some(pressed));
    assert_eq!(
        app.label(cx, part_id("customized", "workspace::CloseTab"))
            .as_deref(),
        Some("Changed")
    );
    assert!(cx.update(|cx| crate::keymap::problems(cx).is_empty()));

    // It works right away: the new shortcut closes the active tab, this view.
    app.press(cx, "secondary-shift-x");
    let count = app
        .workspace
        .read_with(cx, |workspace, _| workspace.tab_count());
    assert_eq!(count, 0);
}

#[gpui_kit::test]
async fn a_sequence_can_be_recorded_and_added(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    let view = app.open_view(cx);
    app.find(cx, &view, "hide results");
    assert_eq!(app.selected(cx, &view), Some("workspace::ToggleResults"));

    app.press(cx, "shift-enter");
    assert_eq!(
        app.label(cx, "shortcut-recording").as_deref(),
        Some("Press the shortcut to add")
    );
    app.press(cx, "secondary-k");
    app.press(cx, "j");
    app.press(cx, "enter");
    assert_eq!(
        app.file_keys("workspace::ToggleResults"),
        Some(vec!["secondary-j".to_owned(), "secondary-k j".to_owned()])
    );
    assert_eq!(
        bound_keys(cx, &ToggleResults),
        [main_key("j"), format!("{} j", main_key("k"))]
    );
}

#[gpui_kit::test]
async fn a_conflict_is_shown_before_saving(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    let view = app.open_view(cx);
    app.find(cx, &view, "hide results");

    app.press(cx, "enter");
    // The sidebar's shortcut.
    app.press(cx, "secondary-b");
    let problems = view.read_with(cx, |view, _| view.recording_problems().to_vec());
    assert_eq!(
        problems,
        [KeymapProblem::Conflict {
            keys: "secondary-b".into(),
            first: "workspace::ToggleSidebar",
            second: "workspace::ToggleResults",
        }]
    );
    let warning = app.label(cx, "shortcut-recording-problems").unwrap();
    assert!(
        warning.contains("\"Show or hide the sidebar\" and \"Show or hide the results\""),
        "{warning}"
    );
    assert_eq!(
        app.file(),
        None,
        "the conflict is shown before anything is saved"
    );

    // Escape cancels: nothing changes.
    app.press(cx, "escape");
    assert!(view.read_with(cx, |view, _| view.recording().is_none()));
    assert_eq!(app.label(cx, "shortcut-recording-problems"), None);
    assert_eq!(app.file(), None);
    assert_eq!(bound_keys(cx, &ToggleResults), [main_key("j")]);
    assert!(
        app.list_focused(cx, &view),
        "escape leaves focus in the list"
    );

    // Saving anyway keeps both bindings, and both rows say so.
    app.press(cx, "enter");
    app.press(cx, "secondary-b");
    app.press(cx, "enter");
    assert_eq!(
        app.file_keys("workspace::ToggleResults"),
        Some(vec!["secondary-b".to_owned()])
    );
    let conflict = app
        .label(cx, part_id("conflict", "workspace::ToggleResults"))
        .unwrap();
    assert_eq!(
        conflict,
        "Shares a shortcut with \"Show or hide the sidebar\""
    );
    assert!(cx.update(|cx| !crate::keymap::problems(cx).is_empty()));
    let banner = app.label(cx, "shortcuts-problems-banner").unwrap();
    assert!(banner.contains("Only one of them will run"), "{banner}");
}

#[gpui_kit::test]
async fn keys_that_cannot_be_bound_are_rejected(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    let view = app.open_view(cx);
    app.find(cx, &view, "close tab");
    app.press(cx, "enter");
    // Enter with nothing recorded yet does nothing.
    app.press(cx, "enter");
    assert!(view.read_with(cx, |view, _| view.recording().is_some()));

    app.press(cx, "capslock");
    let warning = app.label(cx, "shortcut-recording-problems").unwrap();
    assert_eq!(warning, "capslock can't be used in a shortcut.");
    app.press(cx, "f8");
    assert_eq!(app.label(cx, "shortcut-recording-problems"), None);
    app.press(cx, "enter");
    assert_eq!(
        app.file_keys("workspace::CloseTab"),
        Some(vec!["f8".to_owned()])
    );
}

#[gpui_kit::test]
async fn shortcuts_can_be_removed_and_reset(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    let view = app.open_view(cx);
    app.find(cx, &view, "close tab");

    app.press(cx, "delete");
    assert_eq!(app.file_keys("workspace::CloseTab"), Some(Vec::new()));
    assert!(bound_keys(cx, &CloseTab).is_empty());
    assert_eq!(
        app.shown_keys(cx, "workspace::CloseTab").as_deref(),
        Some("No shortcut")
    );
    // Nothing more to remove.
    let before = app.file();
    app.press(cx, "backspace");
    assert_eq!(app.file(), before);

    app.press(cx, "secondary-backspace");
    assert_eq!(app.file_keys("workspace::CloseTab"), None);
    assert_eq!(bound_keys(cx, &CloseTab), [main_key("w")]);
    assert_eq!(
        app.shown_keys(cx, "workspace::CloseTab"),
        Some(spoken(cx, "secondary-w"))
    );
    assert_eq!(
        app.label(cx, part_id("customized", "workspace::CloseTab")),
        None
    );
    // Nothing more to reset.
    let before = app.file();
    app.press(cx, "secondary-backspace");
    assert_eq!(app.file(), before);

    // Recording the defaults again is a reset too: the file doesn't pin them.
    app.press(cx, "enter");
    app.press(cx, "secondary-w");
    app.press(cx, "enter");
    assert_eq!(app.file_keys("workspace::CloseTab"), None);
}

#[gpui_kit::test]
async fn the_mouse_can_do_everything_too(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    let view = app.open_view(cx);
    // Narrowed down first, so the rows are on screen.
    app.type_text(cx, "connection");
    app.click(cx, part_id("row", "workspace::NewConnection"));
    assert_eq!(app.selected(cx, &view), Some("workspace::NewConnection"));
    assert_eq!(
        app.shown_keys(cx, "workspace::NewConnection").as_deref(),
        Some("No shortcut")
    );

    app.click(cx, part_id("change", "workspace::NewConnection"));
    assert!(view.read_with(cx, |view, _| view.recording().is_some()));
    app.press(cx, "secondary-shift-n");
    app.press(cx, "enter");
    assert_eq!(
        app.file_keys("workspace::NewConnection"),
        Some(vec!["secondary-shift-n".to_owned()])
    );

    app.click(cx, part_id("add", "workspace::NewConnection"));
    app.press(cx, "f4");
    app.press(cx, "enter");
    assert_eq!(
        app.file_keys("workspace::NewConnection"),
        Some(vec!["secondary-shift-n".to_owned(), "f4".to_owned()])
    );

    // Its defaults are empty: removing every shortcut is the same as the defaults.
    app.click(cx, part_id("remove", "workspace::NewConnection"));
    assert_eq!(app.file_keys("workspace::NewConnection"), None);

    app.click(cx, part_id("change", "workspace::NewConnection"));
    app.press(cx, "f4");
    app.press(cx, "enter");
    app.click(cx, part_id("reset", "workspace::NewConnection"));
    assert_eq!(app.file_keys("workspace::NewConnection"), None);

    // Clicking another row cancels a recording.
    app.press(cx, "secondary-f");
    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "close");
    app.click(cx, part_id("row", "workspace::CloseWindow"));
    app.click(cx, part_id("change", "workspace::CloseWindow"));
    assert!(view.read_with(cx, |view, _| view.recording().is_some()));
    app.click(cx, part_id("row", "workspace::CloseTab"));
    assert_eq!(app.selected(cx, &view), Some("workspace::CloseTab"));
    assert!(view.read_with(cx, |view, _| view.recording().is_none()));
    // Focus leaving the list cancels it too.
    app.press(cx, "enter");
    assert!(view.read_with(cx, |view, _| view.recording().is_some()));
    let workspace = app.workspace.clone();
    cx.update_window(app.window, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.focus_area(crate::workspace::Area::Sidebar, window, cx)
        })
    })
    .unwrap();
    app.render(cx);
    assert!(view.read_with(cx, |view, _| view.recording().is_none()));
}

#[gpui_kit::test]
async fn hand_edits_are_kept_and_still_apply(cx: &mut TestAppContext) {
    let original = "# My shortcuts.\n[bindings]\n# Muscle memory.\n\"workspace::ToggleSidebar\" = \"alt-b\" # old habit\n";
    let app = Harness::open(cx, Some(original)).await;
    let view = app.open_view(cx);
    let customized = app
        .label(cx, part_id("keys", "workspace::ToggleSidebar"))
        .unwrap();
    assert_eq!(customized, spoken(cx, "alt-b"));

    app.find(cx, &view, "close tab");
    app.press(cx, "enter");
    app.press(cx, "f3");
    app.press(cx, "enter");
    let text = app.file().unwrap();
    assert!(text.starts_with(original), "{text}");
    assert!(
        text.ends_with("\"workspace::CloseTab\" = \"f3\"\n"),
        "{text}"
    );

    // Edited by hand afterwards: the view and the bindings follow.
    app.save(cx, &text.replace("\"f3\"", "\"f4\""));
    assert_eq!(
        app.shown_keys(cx, "workspace::CloseTab"),
        Some(spoken(cx, "f4"))
    );
    assert_eq!(bound_keys(cx, &CloseTab), ["f4"]);

    // A reset removes only that entry, and the comments stay.
    app.press(cx, "secondary-backspace");
    assert_eq!(app.file().unwrap(), original);
}

#[gpui_kit::test]
async fn a_file_with_an_error_is_never_overwritten(cx: &mut TestAppContext) {
    let broken = "[bindings]\n\"workspace::CloseTab\" = \n";
    let app = Harness::open(cx, Some(broken)).await;
    let view = app.open_view(cx);
    let banner = app.label(cx, "shortcuts-problems-banner").unwrap();
    assert!(banner.contains("has an error on line 2"), "{banner}");

    app.find(cx, &view, "close tab");
    app.press(cx, "delete");
    assert_eq!(app.file().as_deref(), Some(broken));
    let error = app.label(cx, "keymap-change-failed").unwrap();
    assert!(
        error.contains("keymap.toml has an error on line 2"),
        "{error}"
    );
    assert!(error.contains("Fix the file"), "{error}");

    app.save(cx, "bindings = 1\n");
    app.press(cx, "delete");
    assert_eq!(app.file().as_deref(), Some("bindings = 1\n"));
    let error = app.label(cx, "keymap-change-failed").unwrap();
    assert!(error.contains("must be a table"), "{error}");
}

#[gpui_kit::test]
async fn a_file_that_cannot_be_written_is_reported(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    let view = app.open_view(cx);
    // A directory where the file should be can't be read or replaced.
    fs::create_dir(app.path()).unwrap();
    app.find(cx, &view, "close tab");
    app.press(cx, "delete");
    let error = app.label(cx, "keymap-change-failed").unwrap();
    assert!(!error.is_empty());
    assert_eq!(bound_keys(cx, &CloseTab), [main_key("w")]);
}

#[gpui_kit::test]
async fn changes_are_saved_in_order(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    cx.update(|cx| {
        crate::keymap::change(
            "workspace::CloseTab",
            BindingChange::Set(vec!["f2".into()]),
            cx,
        );
        crate::keymap::change(
            "workspace::NextTab",
            BindingChange::Set(vec!["f3".into()]),
            cx,
        );
        crate::keymap::change(
            "workspace::CloseTab",
            BindingChange::Set(vec!["f4".into()]),
            cx,
        );
    });
    // A read of the file started by the watcher meanwhile doesn't undo them.
    cx.executor().advance_clock(POLL_INTERVAL);
    app.render(cx);
    assert_eq!(
        app.file_keys("workspace::CloseTab"),
        Some(vec!["f4".to_owned()])
    );
    assert_eq!(
        app.file_keys("workspace::NextTab"),
        Some(vec!["f3".to_owned()])
    );
    assert_eq!(bound_keys(cx, &CloseTab), ["f4"]);
}
