//! UI tests for the SQL editor: they drive a real main window headlessly, through the keyboard,
//! the command palette and the system's (simulated) file dialogs and prompts.

use std::fs;
use std::path::PathBuf;

use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, TestAppContext, px};

use super::*;
use crate::keymap::{self, KeymapProblem, POLL_INTERVAL};

struct Harness {
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
}

impl Harness {
    async fn open(cx: &mut TestAppContext) -> Self {
        cx.update(crate::init);
        let (window, workspace) = cx.update(crate::open_main_window).await.unwrap();
        let harness = Self { window, workspace };
        harness.render(cx);
        harness
    }

    fn render(&self, cx: &mut TestAppContext) {
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
                .ok();
        }
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        cx.simulate_keystrokes(self.window, keys);
        self.render(cx);
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        cx.simulate_input(self.window, text);
        self.render(cx);
    }

    /// Runs the command whose label best matches `query` from the command palette.
    fn run_from_palette(&self, cx: &mut TestAppContext, query: &str) {
        self.press(cx, "secondary-shift-p");
        self.type_text(cx, query);
        self.press(cx, "enter");
    }

    /// The names of the commands the palette offers right now.
    fn palette_commands(&self, cx: &mut TestAppContext) -> Vec<&'static str> {
        self.press(cx, "secondary-shift-p");
        let workspace = self.workspace.clone();
        let names = cx
            .update_window(self.window, |_, _, cx| {
                workspace
                    .read(cx)
                    .command_palette()
                    .map(|palette| palette.read(cx).names())
            })
            .unwrap()
            .expect("the palette opened");
        self.press(cx, "escape");
        names
    }

    /// Opens a new editor with its shortcut and returns it.
    fn new_editor(&self, cx: &mut TestAppContext) -> Entity<SqlEditor> {
        self.press(cx, "secondary-n");
        self.editors(cx).pop().expect("an editor opened")
    }

    /// The open SQL editors, in tab order.
    fn editors(&self, cx: &mut TestAppContext) -> Vec<Entity<SqlEditor>> {
        self.workspace.read_with(cx, |workspace, _| {
            workspace.tabs_of::<SqlEditor>().collect()
        })
    }

    fn text(&self, cx: &mut TestAppContext, editor: &Entity<SqlEditor>) -> String {
        editor.read_with(cx, |editor, cx| editor.text(cx))
    }

    fn titles(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.workspace.read_with(cx, |workspace, cx| {
            workspace
                .tab_titles(cx)
                .into_iter()
                .map(|title| title.to_string())
                .collect()
        })
    }

    /// How many tabs show the unsaved-changes mark.
    fn unsaved_marks(&self, cx: &mut TestAppContext) -> usize {
        cx.update_window(self.window, |_, window, _| {
            window
                .elements()
                .into_iter()
                .filter(|element| element.label() == Some("Unsaved changes"))
                .count()
        })
        .unwrap()
    }

    fn editor_has_focus(&self, cx: &mut TestAppContext, editor: &Entity<SqlEditor>) -> bool {
        cx.update_window(self.window, |_, window, cx| {
            editor.read(cx).focus_handle(cx).is_focused(window)
        })
        .unwrap()
    }

    /// Sets the editor's text and puts the caret at `caret`, as if typed.
    fn set_text(
        &self,
        cx: &mut TestAppContext,
        editor: &Entity<SqlEditor>,
        text: &str,
        caret: usize,
    ) {
        let state = editor.read_with(cx, |editor, _| editor.editor().clone());
        cx.update_window(self.window, |_, window, cx| {
            state.update(cx, |state, cx| {
                state.set_value(text.to_owned(), window, cx);
                state.set_selected_range(caret..caret, cx);
            });
        })
        .unwrap();
        self.render(cx);
    }

    /// Runs "Open SQL file" and answers the system's file dialog with `paths`.
    fn open_paths(&self, cx: &mut TestAppContext, paths: Vec<PathBuf>) {
        self.run_from_palette(cx, "open sql file");
        assert!(cx.did_prompt_for_paths(), "the open dialog was shown");
        cx.simulate_path_prompt_response(|_| Some(paths));
        self.render(cx);
    }
}

/// The details of the errors the editor shows in `window`.
fn errors(cx: &mut TestAppContext, window: AnyWindowHandle) -> Vec<String> {
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window
            .find_all(ERROR_ID)
            .into_iter()
            .filter_map(|error| error.label().map(String::from))
            .collect()
    })
    .unwrap()
}

#[gpui_kit::test]
async fn a_new_editor_opens_focused_and_tracks_unsaved_changes(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let editor = ws.new_editor(cx);
    assert!(ws.editor_has_focus(cx, &editor));
    assert_eq!(ws.titles(cx), ["Untitled-1"]);
    assert_eq!(ws.unsaved_marks(cx), 0);

    ws.type_text(cx, "SELECT 1;");
    assert_eq!(ws.text(cx, &editor), "SELECT 1;");
    assert!(editor.read_with(cx, |editor, _| editor.is_dirty()));
    assert_eq!(ws.unsaved_marks(cx), 1);

    // Undoing back to what was saved (nothing) makes it clean again; redo brings it back.
    ws.press(cx, "secondary-z");
    assert_eq!(ws.text(cx, &editor), "");
    assert_eq!(ws.unsaved_marks(cx), 0);
    ws.press(cx, "secondary-shift-z");
    assert_eq!(ws.text(cx, &editor), "SELECT 1;");
    assert_eq!(ws.unsaved_marks(cx), 1);

    // Each new editor gets the next number.
    ws.new_editor(cx);
    assert_eq!(ws.titles(cx), ["Untitled-1", "Untitled-2"]);
}

#[gpui_kit::test]
async fn editing_actions_are_commands_in_the_palette(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    // Without an editor, the editing commands that need one aren't offered.
    let commands = ws.palette_commands(cx);
    assert!(commands.contains(&"sql_editor::NewSqlEditor"));
    assert!(commands.contains(&"sql_editor::OpenSqlFile"));
    assert!(!commands.contains(&"sql_editor::Save"));
    assert!(!commands.contains(&"input::Undo"));

    ws.new_editor(cx);
    let commands = ws.palette_commands(cx);
    for name in [
        "sql_editor::Save",
        "sql_editor::SaveAs",
        "sql_editor::ToggleComment",
        "input::Undo",
        "input::Redo",
        "input::Cut",
        "input::Copy",
        "input::Paste",
        "input::SelectAll",
        "input::Search",
        "input::Replace",
        "input::AddCursorAbove",
        "input::AddCursorBelow",
        "input::Indent",
        "input::Outdent",
    ] {
        assert!(commands.contains(&name), "{name} is in the palette");
    }
}

#[gpui_kit::test]
async fn editing_commands_run_from_the_palette_and_shortcuts(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let editor = ws.new_editor(cx);
    ws.set_text(cx, &editor, "SELECT 1;\nSELECT 2;", 0);

    ws.run_from_palette(cx, "toggle line comment");
    assert_eq!(ws.text(cx, &editor), "-- SELECT 1;\nSELECT 2;");
    assert!(
        ws.editor_has_focus(cx, &editor),
        "focus returns to the editor"
    );
    ws.press(cx, "secondary-/");
    assert_eq!(ws.text(cx, &editor), "SELECT 1;\nSELECT 2;");

    // Select all, then comment every line as one undoable change.
    ws.press(cx, "secondary-a secondary-/");
    assert_eq!(ws.text(cx, &editor), "-- SELECT 1;\n-- SELECT 2;");
    ws.press(cx, "secondary-z");
    assert_eq!(ws.text(cx, &editor), "SELECT 1;\nSELECT 2;");

    // A second cursor on the next line types on both.
    ws.set_text(cx, &editor, "a\nb", 0);
    ws.press(cx, "secondary-alt-down");
    ws.type_text(cx, "x");
    assert_eq!(ws.text(cx, &editor), "xa\nxb");
}

#[gpui_kit::test]
async fn editing_commands_can_be_rebound(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(sextant_store::keymap::KEYMAP_FILE);
    let ws = Harness::open(cx).await;
    cx.update(|cx| keymap::watch(path.clone(), cx));
    fs::write(
        &path,
        "[bindings]\n\"sql_editor::ToggleComment\" = \"alt-c\"\n\"input::Undo\" = \"alt-u\"\n",
    )
    .unwrap();
    cx.executor().advance_clock(POLL_INTERVAL);
    ws.render(cx);
    assert_eq!(
        cx.update(|cx| keymap::problems(cx).to_vec()),
        Vec::<KeymapProblem>::new()
    );

    let editor = ws.new_editor(cx);
    ws.set_text(cx, &editor, "SELECT 1;", 0);
    ws.press(cx, "alt-c");
    assert_eq!(ws.text(cx, &editor), "-- SELECT 1;");
    // The old shortcuts are gone: they neither undo nor comment.
    ws.press(cx, "secondary-z");
    assert_eq!(ws.text(cx, &editor), "-- SELECT 1;");
    ws.press(cx, "alt-u");
    assert_eq!(ws.text(cx, &editor), "SELECT 1;");
}

#[gpui_kit::test]
async fn saving_writes_the_file_and_names_the_tab_after_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("report.sql");
    let ws = Harness::open(cx).await;
    let editor = ws.new_editor(cx);
    ws.type_text(cx, "SELECT 1;");

    // A new script asks where to save it.
    ws.press(cx, "secondary-s");
    assert!(cx.did_prompt_for_new_path());
    cx.simulate_new_path_selection(|_| Some(file.clone()));
    ws.render(cx);
    assert_eq!(fs::read_to_string(&file).unwrap(), "SELECT 1;");
    assert_eq!(ws.titles(cx), ["report.sql"]);
    assert_eq!(ws.unsaved_marks(cx), 0);
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.file().map(Path::to_path_buf)),
        Some(file.clone())
    );

    // Saving again writes to the same file without asking.
    ws.type_text(cx, "\n");
    assert_eq!(ws.unsaved_marks(cx), 1);
    ws.press(cx, "secondary-s");
    assert!(!cx.did_prompt_for_new_path());
    assert_eq!(fs::read_to_string(&file).unwrap(), "SELECT 1;\n");
    assert_eq!(ws.unsaved_marks(cx), 0);

    // Save as asks again, starting from the file's directory, and the editor follows the
    // new file.
    let copy = dir.path().join("copy.sql");
    ws.run_from_palette(cx, "save as");
    assert!(cx.did_prompt_for_new_path());
    cx.simulate_new_path_selection(|start| {
        assert_eq!(start, dir.path());
        Some(copy.clone())
    });
    ws.render(cx);
    assert_eq!(fs::read_to_string(&copy).unwrap(), "SELECT 1;\n");
    assert_eq!(ws.titles(cx), ["copy.sql"]);
}

#[gpui_kit::test]
async fn cancelling_the_save_dialog_keeps_the_changes_unsaved(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.new_editor(cx);
    ws.type_text(cx, "SELECT 1;");
    ws.press(cx, "secondary-s");
    cx.simulate_new_path_selection(|_| None);
    ws.render(cx);
    assert_eq!(ws.titles(cx), ["Untitled-1"]);
    assert_eq!(ws.unsaved_marks(cx), 1);
}

#[gpui_kit::test]
async fn a_failed_save_is_reported_and_keeps_the_changes_unsaved(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let ws = Harness::open(cx).await;
    ws.new_editor(cx);
    ws.type_text(cx, "SELECT 1;");
    ws.press(cx, "secondary-s");
    // A directory can't be replaced by a file.
    cx.simulate_new_path_selection(|_| Some(dir.path().to_path_buf()));
    ws.render(cx);
    assert_eq!(ws.titles(cx), ["Untitled-1"]);
    assert_eq!(ws.unsaved_marks(cx), 1);
    assert_eq!(errors(cx, ws.window).len(), 1);
}

#[gpui_kit::test]
async fn files_open_in_editors_and_keep_their_line_endings(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let windows = dir.path().join("windows.sql");
    let plain = dir.path().join("plain.sql");
    fs::write(&windows, b"\xEF\xBB\xBFSELECT 1;\r\nSELECT 2;\r\n").unwrap();
    fs::write(&plain, "SELECT 3;\n").unwrap();
    let ws = Harness::open(cx).await;

    ws.open_paths(cx, vec![windows.clone(), plain.clone()]);
    assert_eq!(ws.titles(cx), ["windows.sql", "plain.sql"]);
    let editors = ws.editors(cx);
    assert_eq!(ws.text(cx, &editors[0]), "SELECT 1;\nSELECT 2;\n");
    assert_eq!(ws.text(cx, &editors[1]), "SELECT 3;\n");
    assert!(ws.editor_has_focus(cx, &editors[1]));
    assert_eq!(ws.unsaved_marks(cx), 0);

    // Opening a file that is already open activates its editor.
    ws.open_paths(cx, vec![windows.clone()]);
    assert_eq!(ws.editors(cx).len(), 2);
    assert!(ws.editor_has_focus(cx, &editors[0]));

    // Saving writes the line endings and byte order mark the file had.
    ws.type_text(cx, "-- ");
    ws.press(cx, "secondary-s");
    assert_eq!(
        fs::read(&windows).unwrap(),
        b"\xEF\xBB\xBF-- SELECT 1;\r\nSELECT 2;\r\n"
    );
}

#[gpui_kit::test]
async fn a_file_that_cannot_be_opened_is_reported(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("binary.sql");
    fs::write(&binary, [0xFF, 0xFE, 0x00]).unwrap();
    let ws = Harness::open(cx).await;

    ws.open_paths(cx, vec![binary, dir.path().join("missing.sql")]);
    assert!(ws.editors(cx).is_empty());
    let errors = errors(cx, ws.window);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors.contains(
            &"The file is not UTF-8 text, the only encoding the editor reads.".to_owned()
        )
    );
}

#[gpui_kit::test]
async fn cancelling_the_open_dialog_opens_nothing(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.press(cx, "secondary-o");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| None);
    ws.render(cx);
    assert!(ws.editors(cx).is_empty());
}

#[gpui_kit::test]
async fn closing_an_unsaved_editor_asks_first(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("kept.sql");
    let ws = Harness::open(cx).await;
    ws.new_editor(cx);
    ws.type_text(cx, "SELECT 1;");

    // Cancel keeps it open.
    ws.press(cx, "secondary-w");
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    ws.render(cx);
    assert_eq!(ws.titles(cx), ["Untitled-1"]);

    // Save asks where, saves, then closes.
    ws.press(cx, "secondary-w");
    cx.simulate_prompt_answer("Save");
    ws.render(cx);
    cx.simulate_new_path_selection(|_| Some(file.clone()));
    ws.render(cx);
    assert_eq!(fs::read_to_string(&file).unwrap(), "SELECT 1;");
    assert!(ws.titles(cx).is_empty());

    // Save that is then cancelled keeps the editor open.
    ws.new_editor(cx);
    ws.type_text(cx, "SELECT 2;");
    ws.press(cx, "secondary-w");
    cx.simulate_prompt_answer("Save");
    ws.render(cx);
    cx.simulate_new_path_selection(|_| None);
    ws.render(cx);
    assert_eq!(ws.titles(cx), ["Untitled-2"]);

    // Don't save closes it, losing the changes.
    ws.press(cx, "secondary-w");
    cx.simulate_prompt_answer("Don't save");
    ws.render(cx);
    assert!(ws.titles(cx).is_empty());

    // A clean editor closes without asking.
    ws.new_editor(cx);
    ws.press(cx, "secondary-w");
    assert!(!cx.has_pending_prompt());
    assert!(ws.titles(cx).is_empty());
}

#[gpui_kit::test]
async fn closing_the_window_with_unsaved_editors_asks_first(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.new_editor(cx);
    ws.type_text(cx, "SELECT 1;");
    ws.new_editor(cx);
    ws.type_text(cx, "SELECT 2;");

    ws.press(cx, "secondary-shift-w");
    assert_eq!(
        cx.pending_prompt().map(|(message, _)| message),
        Some("2 tabs have unsaved changes.".to_owned())
    );
    cx.simulate_prompt_answer("Cancel");
    ws.render(cx);
    assert_eq!(cx.windows().len(), 1);

    ws.press(cx, "secondary-shift-w");
    cx.simulate_prompt_answer("Close without saving");
    ws.render(cx);
    assert!(cx.windows().is_empty());
}

#[gpui_kit::test]
async fn the_window_close_button_asks_about_unsaved_editors(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.new_editor(cx);
    ws.type_text(cx, "SELECT 1;");
    let mut window = gpui_kit::VisualTestContext::from_window(ws.window, cx);
    assert!(
        !window.simulate_close(),
        "the window stays open while it asks"
    );
    assert_eq!(
        cx.pending_prompt().map(|(message, _)| message),
        Some("A tab has unsaved changes.".to_owned())
    );
    cx.simulate_prompt_answer("Close without saving");
    ws.render(cx);
    assert!(cx.windows().is_empty());
}

#[gpui_kit::test]
async fn the_window_close_button_closes_a_window_without_changes(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.new_editor(cx);
    let mut window = gpui_kit::VisualTestContext::from_window(ws.window, cx);
    assert!(window.simulate_close());
    assert!(!cx.has_pending_prompt());
}

#[gpui_kit::test]
async fn quitting_with_unsaved_editors_asks_first(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.new_editor(cx);
    ws.type_text(cx, "SELECT 1;");
    ws.press(cx, "secondary-q");
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    ws.render(cx);
    assert_eq!(cx.windows().len(), 1);
    ws.press(cx, "secondary-q");
    assert_eq!(
        cx.pending_prompt().map(|(message, _)| message),
        Some("A tab has unsaved changes.".to_owned())
    );
    // The test platform can't quit; that the answer was taken is what can be checked.
    cx.simulate_prompt_answer("Quit without saving");
    ws.render(cx);
    assert!(!cx.has_pending_prompt());
}

#[gpui_kit::test]
async fn quitting_goes_ahead_only_once_unsaved_changes_are_let_go(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.new_editor(cx);
    ws.type_text(cx, "SELECT 1;");
    let quit = std::rc::Rc::new(std::cell::Cell::new(0));
    let ask = |cx: &mut TestAppContext| {
        let counted = quit.clone();
        cx.update(|cx| crate::confirm_quit(cx, move |_| counted.set(counted.get() + 1)));
        ws.render(cx);
    };

    ask(cx);
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    ws.render(cx);
    assert_eq!(quit.get(), 0, "cancelled: the app stays");

    ask(cx);
    cx.simulate_prompt_answer("Quit without saving");
    ws.render(cx);
    assert_eq!(quit.get(), 1, "no transaction is open, so it quits at once");
}

#[gpui_kit::test]
async fn quitting_without_unsaved_changes_asks_nothing(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.new_editor(cx);
    ws.press(cx, "secondary-q");
    assert!(!cx.has_pending_prompt());
}

#[gpui_kit::test]
async fn highlighting_follows_the_theme(cx: &mut TestAppContext) {
    use gpui_kit::component::ActiveTheme as _;

    let ws = Harness::open(cx).await;
    ws.new_editor(cx);
    let resolved = cx.update(|cx| {
        cx.theme()
            .highlight_theme
            .style(Highlight::Keyword.name())
            .and_then(|style| style.color)
    });
    assert!(resolved.is_some(), "the theme has a keyword color");
}

#[gpui_kit::test]
async fn open_editors_follow_the_font_size_setting(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let first = ws.new_editor(cx);
    let second = ws.new_editor(cx);
    let default = sextant_store::settings::DEFAULT_EDITOR_FONT_SIZE;
    for editor in [&first, &second] {
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.font_size()),
            px(default as f32)
        );
    }

    cx.update(|cx| settings::update(cx, |settings| settings.editor_font_size = default + 4));
    ws.render(cx);
    for editor in [&first, &second] {
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.font_size()),
            px((default + 4) as f32)
        );
    }
    // The editor draws its text at that size: its rows grow with it.
    let row = |cx: &mut TestAppContext| {
        cx.update_window(ws.window, |_, _, cx| {
            let state = second.read(cx).editor().clone();
            state.read(cx).line_height()
        })
        .unwrap()
    };
    let larger = row(cx);
    cx.update(|cx| settings::update(cx, |settings| settings.editor_font_size = default));
    ws.render(cx);
    assert!(row(cx).unwrap() < larger.unwrap());
}
