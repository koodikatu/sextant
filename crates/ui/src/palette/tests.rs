use std::fs;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, TestAppContext};
use sextant_store::state::{self, STATE_FILE};

use super::*;
use crate::keymap::{self, KeymapProblem, POLL_INTERVAL};
use crate::workspace::{Area, Workspace};

fn candidates(labels: &[(&'static str, &'static str)]) -> Vec<Candidate> {
    labels
        .iter()
        .map(|(name, label)| Candidate::new(name, *label))
        .collect()
}

fn ranked_names(candidates: &[Candidate], query: &str, recent: &[&str]) -> Vec<&'static str> {
    rank(candidates, query, recent)
        .iter()
        .map(|ranked| candidates[ranked.index()].name)
        .collect()
}

const COMMANDS: &[(&str, &str)] = &[
    ("a::ToggleSidebar", "Show or hide the sidebar"),
    ("a::FocusSidebar", "Focus the sidebar"),
    ("a::CloseTab", "Close tab"),
    ("a::CloseWindow", "Close window"),
    ("a::NextTab", "Next tab"),
];

#[test]
fn an_empty_query_lists_recent_commands_first_then_the_rest_by_label() {
    let candidates = candidates(COMMANDS);
    assert_eq!(
        ranked_names(&candidates, "", &[]),
        [
            "a::CloseTab",
            "a::CloseWindow",
            "a::FocusSidebar",
            "a::NextTab",
            "a::ToggleSidebar"
        ]
    );
    assert_eq!(
        ranked_names(
            &candidates,
            "  ",
            &["a::NextTab", "a::FocusSidebar", "a::Gone"]
        ),
        [
            "a::NextTab",
            "a::FocusSidebar",
            "a::CloseTab",
            "a::CloseWindow",
            "a::ToggleSidebar"
        ]
    );
}

#[test]
fn a_query_keeps_only_matches_best_first() {
    let candidates = candidates(COMMANDS);
    assert_eq!(
        ranked_names(&candidates, "side", &[]),
        ["a::FocusSidebar", "a::ToggleSidebar"]
    );
    assert_eq!(
        ranked_names(&candidates, "ct", &[]),
        ["a::CloseTab", "a::FocusSidebar"]
    );
    assert_eq!(
        ranked_names(&candidates, "clo", &[]),
        ["a::CloseTab", "a::CloseWindow"]
    );
    assert!(ranked_names(&candidates, "zzz", &[]).is_empty());

    let ranked = rank(&candidates, "nt", &[]);
    assert_eq!(candidates[ranked[0].index()].name, "a::NextTab");
    assert_eq!(ranked[0].highlights(), [0..1, 5..6]);
}

#[test]
fn recent_use_breaks_near_ties_but_not_clear_wins() {
    let candidates = candidates(COMMANDS);
    // The two "Close" commands match "clo" equally well: the recent one leads.
    assert_eq!(
        ranked_names(&candidates, "clo", &["a::CloseWindow"]),
        ["a::CloseWindow", "a::CloseTab"]
    );
    // "ct" is a clear match for "Close tab" only; recent use doesn't change that.
    assert_eq!(
        ranked_names(&candidates, "clt", &["a::CloseWindow"]),
        ["a::CloseTab"]
    );
    // A recent command far down the list gets no bonus.
    let old: Vec<&str> = std::iter::repeat_n("a::Other", RECENT_LIMIT)
        .chain(["a::CloseWindow"])
        .collect();
    assert_eq!(
        ranked_names(&candidates, "clo", &old),
        ["a::CloseTab", "a::CloseWindow"]
    );
}

#[gpui_kit::test]
fn recent_commands_are_remembered_most_recent_first(cx: &mut TestAppContext) {
    cx.update(|cx| {
        assert!(recent(cx).is_empty());
        remember("a::One", cx);
        remember("a::Two", cx);
        remember("a::One", cx);
        assert_eq!(recent(cx), ["a::One", "a::Two"]);
        for _ in 0..RECENT_LIMIT {
            remember("a::Three", cx);
            remember("a::Four", cx);
        }
        assert_eq!(recent(cx).len(), 4);
    });
}

// UI tests: the palette in the main window.

struct Harness {
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
}

impl Harness {
    async fn open(cx: &mut TestAppContext) -> Self {
        cx.update(crate::init);
        Self::open_window(cx).await
    }

    /// Starts the app the way `main` does, keeping the recently run commands in the state file
    /// at `path`, and waits until the file has been read.
    async fn open_with_state(cx: &mut TestAppContext, path: &Path) -> Self {
        cx.update(crate::init);
        let loaded = cx.update(|cx| crate::app_state::load(path.to_path_buf(), cx));
        cx.run_until_parked();
        loaded.await;
        Self::open_window(cx).await
    }

    async fn open_window(cx: &mut TestAppContext) -> Self {
        let (window, workspace) = cx.update(crate::open_main_window).await.unwrap();
        let harness = Self { window, workspace };
        harness.render(cx);
        harness
    }

    fn render(&self, cx: &mut TestAppContext) {
        cx.run_until_parked();
        cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
        cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        cx.simulate_keystrokes(self.window, keys);
        self.render(cx);
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        cx.simulate_input(self.window, text);
        self.render(cx);
    }

    /// Opens the palette with its shortcut and returns it.
    fn open_palette(&self, cx: &mut TestAppContext) -> Entity<CommandPalette> {
        self.press(cx, "secondary-shift-p");
        self.palette(cx).expect("the palette opened")
    }

    /// The open palette, if any.
    fn palette(&self, cx: &mut TestAppContext) -> Option<Entity<CommandPalette>> {
        let workspace = self.workspace.clone();
        cx.update_window(self.window, |_, window, cx| {
            if !window.has_active_dialog(cx) {
                return None;
            }
            workspace.read(cx).command_palette()
        })
        .unwrap()
    }

    fn focused(&self, cx: &mut TestAppContext) -> Option<Area> {
        let workspace = self.workspace.clone();
        cx.update_window(self.window, |_, window, cx| {
            workspace.read(cx).focused_area(window, cx)
        })
        .unwrap()
    }

    fn is_visible(&self, cx: &mut TestAppContext, area: Area) -> bool {
        self.workspace
            .read_with(cx, |workspace, _| workspace.is_visible(area))
    }

    /// The accessible labels in the window.
    fn labels(&self, cx: &mut TestAppContext) -> Vec<String> {
        cx.update_window(self.window, |_, window, _| {
            window
                .elements()
                .into_iter()
                .filter_map(|element| element.label().map(String::from))
                .collect()
        })
        .unwrap()
    }
}

#[gpui_kit::test]
async fn both_shortcuts_open_the_palette_with_focus_in_the_search_field(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    for shortcut in ["secondary-shift-p", "secondary-k"] {
        ws.press(cx, shortcut);
        let palette = ws.palette(cx).expect("the palette opened");
        let query_focused = cx
            .update_window(ws.window, |_, window, cx| {
                palette.read(cx).state.focus_handle(cx).is_focused(window)
            })
            .unwrap();
        assert!(query_focused, "{shortcut}: typing goes to the search field");
        ws.press(cx, "escape");
        assert!(ws.palette(cx).is_none(), "{shortcut}: escape closes it");
        assert_eq!(ws.focused(cx), Some(Area::Editor), "focus came back");
    }
}

#[gpui_kit::test]
async fn every_command_that_applies_is_listed_with_its_shortcut(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let palette = ws.open_palette(cx);

    let listed: Vec<&str> = palette.read_with(cx, |palette, _| palette.names());
    let expected: Vec<&str> = cx.update(|cx| {
        crate::commands::commands(cx)
            .iter()
            // The shortcut list's commands apply only while it has focus, and a question's only
            // while it is open.
            .filter(|command| {
                !matches!(
                    command.key_context(),
                    Some(keymap::SHORTCUTS_KEY_CONTEXT | crate::prompts::KEY_CONTEXT)
                )
            })
            .map(|command| command.name())
            // The palette doesn't list itself, the keymap file can only be opened once the app
            // watches one, the connection commands apply in the connection list, the form and a
            // connection's tab, not in the empty editor, except "reconnect", which applies to the
            // active tab's connection from anywhere, like commit and "go to error", which goes to
            // the error of the editor worked in last, editing commands (other than Copy,
            // which applies everywhere) need an editor, and the schema browser's commands apply
            // in a schema browser, except "go to object" and "show databases", which apply
            // everywhere.
            .filter(|name| {
                !matches!(
                    *name,
                    "workspace::OpenCommandPalette"
                        | "sextant::OpenKeymapFile"
                        | "sql_editor::Save"
                        | "sql_editor::SaveAs"
                        | "sql_editor::ToggleComment"
                        | "sql_editor::RefreshCompletions"
                        | "sql_editor::RunStatement"
                        | "sql_editor::RunScript"
                        | "sql_editor::CancelRun"
                        | "sql_editor::DismissError"
                        | "sql_editor::ChooseConnection"
                        // An editor's, and the query lists'.
                        | "queries::SaveQuery"
                        | "queries::OpenQueryInNewEditor"
                        | "queries::DeleteQuery"
                        | "queries::SaveEntryAsQuery"
                        | "queries::EditSavedQuery"
                ) && (!name.starts_with("connections::")
                    || matches!(*name, "connections::Disconnect" | "connections::Reconnect"))
                    && (!name.starts_with("input::") || *name == "input::Copy")
                    && (!name.starts_with("schema_browser::")
                        || matches!(
                            *name,
                            "schema_browser::GoToObject" | "schema_browser::ShowDatabases"
                        ))
            })
            // The results grid's commands apply only while it has focus, not in the editor,
            // except exporting, which applies everywhere.
            .filter(|name| {
                !name.starts_with("results::")
                    || matches!(*name, "results::ExportResults" | "results::CancelExport")
            })
            // The tour's steps apply only while it runs.
            .filter(|name| !name.starts_with("tour::") || *name == "tour::StartProductTour")
            .collect()
    });
    let mut sorted = listed.clone();
    sorted.sort_unstable();
    let mut expected_sorted = expected.clone();
    expected_sorted.sort_unstable();
    assert_eq!(sorted, expected_sorted);

    // Labels come from the catalog and are listed alphabetically before anything is run.
    let labels = palette.read_with(cx, |palette, _| palette.labels());
    assert_eq!(
        labels.first().map(AsRef::as_ref),
        Some("Clear query history")
    );
    let mut sorted_labels = labels.clone();
    sorted_labels.sort_by_key(|label| label.to_lowercase());
    assert_eq!(labels, sorted_labels);

    // Each row is named after its command. The list is virtualized: the first rows are drawn.
    let shown = ws.labels(cx);
    for label in &labels[..5] {
        assert!(shown.iter().any(|shown| shown == label.as_ref()), "{label}");
    }
    // A row shows the shortcut that runs its command where focus was.
    ws.type_text(cx, "hide the side");
    let shown = ws.labels(cx);
    assert!(
        shown
            .iter()
            .any(|label| label == "Show or hide the sidebar")
    );
    let modifier = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl"
    };
    assert!(
        shown
            .iter()
            .any(|label| label.contains(modifier) && label.contains('B')),
        "the sidebar shortcut is shown: {shown:?}"
    );
}

#[gpui_kit::test]
async fn typing_filters_and_enter_runs_the_best_match_where_focus_was(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.press(cx, "secondary-1");
    assert_eq!(ws.focused(cx), Some(Area::Sidebar));

    let palette = ws.open_palette(cx);
    ws.type_text(cx, "hide side");
    assert_eq!(
        palette.read_with(cx, |palette, _| (
            palette.query().to_string(),
            palette.labels()
        )),
        (
            "hide side".to_owned(),
            vec!["Show or hide the sidebar".into()]
        )
    );

    ws.press(cx, "enter");
    assert!(
        ws.palette(cx).is_none(),
        "running a command closes the palette"
    );
    // The action ran with focus back in the sidebar: hiding the focused sidebar moves focus
    // to the editor, as its shortcut would.
    assert!(!ws.is_visible(cx, Area::Sidebar));
    assert_eq!(ws.focused(cx), Some(Area::Editor));
}

#[gpui_kit::test]
async fn the_palette_hides_and_shows_the_editor(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    for visible in [false, true] {
        let palette = ws.open_palette(cx);
        ws.type_text(cx, "hide the editor");
        let best = palette.read_with(cx, |palette, _| {
            palette.labels().first().map(ToString::to_string)
        });
        assert_eq!(best.as_deref(), Some("Show or hide the editor"));
        ws.press(cx, "enter");
        assert_eq!(ws.is_visible(cx, Area::Editor), visible);
        assert!(ws.is_visible(cx, Area::Results));
    }
    // The editor had focus when it was hidden: the results took it, and kept it.
    assert_eq!(ws.focused(cx), Some(Area::Results));
}

#[gpui_kit::test]
async fn arrows_pick_a_command_and_recent_ones_come_first(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let palette = ws.open_palette(cx);
    ws.type_text(cx, "focus");
    let labels = palette.read_with(cx, |palette, _| palette.labels());
    assert_eq!(labels.len(), 5, "{labels:?}");
    let second = labels[1].clone();
    ws.press(cx, "down");
    ws.press(cx, "enter");
    assert_eq!(
        cx.update(|cx| recent(cx).to_vec()).len(),
        1,
        "{second} was remembered"
    );

    let palette = ws.open_palette(cx);
    let labels = palette.read_with(cx, |palette, _| palette.labels());
    assert_eq!(labels[0], second);
}

#[gpui_kit::test]
async fn a_query_without_matches_shows_a_message(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let palette = ws.open_palette(cx);
    ws.type_text(cx, "qqqq");
    assert!(
        palette
            .read_with(cx, |palette, _| palette.labels())
            .is_empty()
    );
    let message = cx
        .update_window(ws.window, |_, window, _| {
            window
                .try_find("palette-no-match")
                .and_then(|element| element.label().map(String::from))
        })
        .unwrap();
    assert_eq!(message.as_deref(), Some("No matching commands"));
    // Enter with nothing to run does nothing; escape clears the query, then closes.
    ws.press(cx, "enter");
    assert!(ws.palette(cx).is_some());
    ws.press(cx, "escape");
    assert_eq!(
        palette.read_with(cx, |palette, _| palette.query().to_string()),
        ""
    );
    ws.press(cx, "escape");
    assert!(ws.palette(cx).is_none());
}

#[gpui_kit::test]
async fn a_rebound_shortcut_shows_in_the_palette_and_works(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(sextant_store::keymap::KEYMAP_FILE);
    let ws = Harness::open(cx).await;
    cx.update(|cx| keymap::watch(path.clone(), cx));
    ws.render(cx);

    fs::write(
        &path,
        "[bindings]\n\"workspace::ToggleSidebar\" = \"alt-shift-s\"\n\"workspace::OpenCommandPalette\" = \"f1\"\n",
    )
    .unwrap();
    cx.executor().advance_clock(POLL_INTERVAL);
    ws.render(cx);
    assert_eq!(
        cx.update(|cx| keymap::problems(cx).to_vec()),
        Vec::<KeymapProblem>::new()
    );

    // The old palette shortcut no longer opens it; the new one does.
    ws.press(cx, "secondary-shift-p");
    assert!(ws.palette(cx).is_none());
    ws.press(cx, "f1");
    let palette = ws.palette(cx).expect("f1 opens the palette");
    ws.type_text(cx, "hide the side");
    assert_eq!(
        palette.read_with(cx, |palette, _| palette.labels()),
        ["Show or hide the sidebar"]
    );
    let shown = ws.labels(cx);
    let alt = if cfg!(target_os = "macos") {
        "⌥"
    } else {
        "Alt"
    };
    assert!(
        shown
            .iter()
            .any(|label| label.contains(alt) && label.contains('S')),
        "the new shortcut is shown: {shown:?}"
    );
    ws.press(cx, "escape");
    ws.press(cx, "escape");

    ws.press(cx, "alt-shift-s");
    assert!(!ws.is_visible(cx, Area::Sidebar));

    // Watching a keymap file makes it possible to open it from the palette.
    let palette = ws.open_palette_with(cx, "f1");
    assert!(
        palette
            .read_with(cx, |palette, _| palette.names())
            .contains(&"sextant::OpenKeymapFile")
    );
}

impl Harness {
    fn open_palette_with(&self, cx: &mut TestAppContext, keys: &str) -> Entity<CommandPalette> {
        self.press(cx, keys);
        self.palette(cx).expect("the palette opened")
    }
}

#[gpui_kit::test]
async fn nothing_opens_without_focus(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let opened = cx
        .update_window(ws.window, |_, window, cx| {
            window.blur(cx);
            open(window, cx).is_some()
        })
        .unwrap();
    assert!(!opened);
}

#[gpui_kit::test]
fn every_action_in_the_app_is_a_registered_command(cx: &mut TestAppContext) {
    cx.update(crate::init);
    cx.update(|cx| {
        let ours = ["sextant::", "theme::", "workspace::"];
        for name in cx.all_action_names() {
            if ours.iter().any(|prefix| name.starts_with(prefix)) {
                assert!(
                    crate::commands::find(cx, name).is_some(),
                    "{name} is not registered, so the palette can't list it"
                );
            }
        }
    });
}

// The recently run commands across restarts.

/// What was logged while a [`Logs::capture`] guard was held, on this thread.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Logs {
    fn capture(&self) -> tracing::subscriber::DefaultGuard {
        let subscriber = tracing_subscriber::fmt()
            .with_writer(self.clone())
            .with_max_level(tracing::Level::DEBUG)
            .finish();
        tracing::subscriber::set_default(subscriber)
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl io::Write for Logs {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Logs {
    type Writer = Self;

    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

impl Harness {
    /// Runs the command labeled `label` from the palette.
    fn run_command(&self, cx: &mut TestAppContext, label: &str) {
        let palette = self.open_palette(cx);
        self.type_text(cx, label);
        assert_eq!(
            palette
                .read_with(cx, |palette, _| palette.labels())
                .first()
                .map(AsRef::as_ref),
            Some(label)
        );
        self.press(cx, "enter");
        assert!(self.palette(cx).is_none());
    }

    /// Whether a notification or a dialog is shown.
    fn shows_anything(&self, cx: &mut TestAppContext) -> bool {
        cx.update_window(self.window, |_, window, cx| {
            window.has_active_dialog(cx) || !window.notifications(cx).is_empty()
        })
        .unwrap()
    }
}

#[gpui_kit::test]
async fn a_command_run_from_the_palette_is_still_first_after_a_restart(
    first_run: &mut TestAppContext,
    second_run: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state").join(STATE_FILE);

    let ws = Harness::open_with_state(first_run, &path).await;
    assert!(!path.exists(), "nothing is written until a command runs");
    ws.run_command(first_run, "Focus the results");
    ws.run_command(first_run, "Show or hide the sidebar");
    let text = fs::read_to_string(&path).unwrap();
    let saved = state::parse(&text);
    assert_eq!(saved.problems, []);
    assert_eq!(
        saved.state.recent_commands(),
        ["workspace::ToggleSidebar", "workspace::FocusResults"]
    );
    // Only the actions' names, below the header.
    assert!(
        text.starts_with("# What Sextant remembers between runs"),
        "{text}"
    );

    // The second run starts from the same file.
    let ws = Harness::open_with_state(second_run, &path).await;
    let palette = ws.open_palette(second_run);
    let names = palette.read_with(second_run, |palette, _| palette.names());
    assert_eq!(
        names[..2],
        ["workspace::ToggleSidebar", "workspace::FocusResults"]
    );
    let labels = palette.read_with(second_run, |palette, _| palette.labels());
    assert_eq!(labels[0].as_ref(), "Show or hide the sidebar");
}

#[gpui_kit::test]
async fn a_corrupted_state_file_gives_an_empty_list_and_is_logged(cx: &mut TestAppContext) {
    let logs = Logs::default();
    let _capture = logs.capture();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(STATE_FILE);
    fs::write(
        &path,
        "version = 1\n[palette\nrecent = [\"workspace::ToggleSidebar\"\n",
    )
    .unwrap();

    let ws = Harness::open_with_state(cx, &path).await;
    assert!(cx.update(|cx| recent(cx).is_empty()));
    assert!(!ws.shows_anything(cx), "no warning is shown");
    let logged = logs.text();
    assert!(
        logged.contains("state not restored") && logged.contains("isn't valid TOML"),
        "{logged}"
    );
    // Nothing from the file reaches the log.
    assert!(!logged.contains("workspace::ToggleSidebar"), "{logged}");

    // The palette works as before, and the next command replaces the file.
    let palette = ws.open_palette(cx);
    let labels = palette.read_with(cx, |palette, _| palette.labels());
    assert_eq!(labels[0].as_ref(), "Clear query history");
    ws.press(cx, "escape");
    ws.run_command(cx, "Focus the results");
    let saved = state::parse(&fs::read_to_string(&path).unwrap());
    assert_eq!(saved.problems, []);
    assert_eq!(saved.state.recent_commands(), ["workspace::FocusResults"]);
}

#[gpui_kit::test]
async fn an_unreadable_state_file_gives_an_empty_list_and_is_logged(cx: &mut TestAppContext) {
    let logs = Logs::default();
    let _capture = logs.capture();
    let dir = tempfile::tempdir().unwrap();
    // A directory where the file should be: reading it fails on every platform.
    let path = dir.path().join(STATE_FILE);
    fs::create_dir(&path).unwrap();

    let ws = Harness::open_with_state(cx, &path).await;
    assert!(cx.update(|cx| recent(cx).is_empty()));
    assert!(!ws.shows_anything(cx));
    assert!(
        logs.text().contains("the state file can't be read"),
        "{}",
        logs.text()
    );

    // Saving fails too: it is logged, and the command is still remembered for the session.
    ws.run_command(cx, "Focus the results");
    assert_eq!(
        cx.update(|cx| recent(cx).to_vec()),
        ["workspace::FocusResults"]
    );
    assert!(!ws.shows_anything(cx));
    assert!(
        logs.text().contains("cannot save the state file"),
        "{}",
        logs.text()
    );
}

#[gpui_kit::test]
async fn commands_that_no_longer_exist_are_dropped(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(STATE_FILE);
    fs::write(
        &path,
        "version = 1\n[palette]\nrecent = [\"workspace::Removed\", \"workspace::ToggleSidebar\", \"workspace::FocusResults\"]\n",
    )
    .unwrap();

    let ws = Harness::open_with_state(cx, &path).await;
    assert_eq!(
        cx.update(|cx| recent(cx).to_vec()),
        ["workspace::ToggleSidebar", "workspace::FocusResults"]
    );
    assert!(!ws.shows_anything(cx));
}

#[gpui_kit::test]
async fn the_file_is_written_in_the_background(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(STATE_FILE);
    Harness::open_with_state(cx, &path).await;

    cx.update(|cx| remember("workspace::ToggleSidebar", cx));
    assert!(
        !path.exists(),
        "running a command doesn't wait for the file"
    );
    cx.update(|cx| remember("workspace::FocusResults", cx));
    cx.run_until_parked();
    // Writes land in order: the last list wins.
    let saved = state::parse(&fs::read_to_string(&path).unwrap());
    assert_eq!(
        saved.state.recent_commands(),
        ["workspace::FocusResults", "workspace::ToggleSidebar"]
    );
}

#[gpui_kit::test]
async fn commands_run_before_the_file_is_read_stay_first(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(STATE_FILE);
    fs::write(
        &path,
        "version = 1\n[palette]\nrecent = [\"workspace::FocusResults\", \"workspace::ToggleSidebar\"]\n",
    )
    .unwrap();
    cx.update(crate::init);

    let loaded = cx.update(|cx| crate::app_state::load(path.clone(), cx));
    // Not read yet: this command is neither saved nor lost.
    cx.update(|cx| remember("workspace::ToggleSidebar", cx));
    cx.run_until_parked();
    loaded.await;
    cx.run_until_parked();

    let expected = ["workspace::ToggleSidebar", "workspace::FocusResults"];
    assert_eq!(cx.update(|cx| recent(cx).to_vec()), expected);
    let saved = state::parse(&fs::read_to_string(&path).unwrap());
    assert_eq!(saved.state.recent_commands(), expected);
}

#[gpui_kit::test]
async fn a_state_file_from_a_newer_build_is_kept(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(STATE_FILE);
    let newer = "version = 99\n[palette]\nrecent = [\"workspace::ToggleSidebar\"]\n";
    fs::write(&path, newer).unwrap();

    let ws = Harness::open_with_state(cx, &path).await;
    assert!(cx.update(|cx| recent(cx).is_empty()));
    ws.run_command(cx, "Focus the results");
    assert_eq!(
        cx.update(|cx| recent(cx).to_vec()),
        ["workspace::FocusResults"]
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), newer);
}

#[gpui_kit::test]
fn without_a_state_file_commands_are_remembered_for_the_session(cx: &mut TestAppContext) {
    cx.update(crate::init);
    cx.update(|cx| remember("workspace::ToggleSidebar", cx));
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| recent(cx).to_vec()),
        ["workspace::ToggleSidebar"]
    );
}

#[gpui_kit::test]
async fn the_scrollbar_leaves_the_shortcuts_readable(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.open_palette(cx);
    cx.update_window(ws.window, |_, window, _| {
        let elements = window.elements();
        let rows = elements
            .iter()
            .filter(|element| {
                element.label().is_some() && element.role() == Some(Role::ListBoxOption)
            })
            .collect::<Vec<_>>();
        assert!(
            rows.iter().any(|row| !row.visible()),
            "the list is long enough to scroll"
        );

        let checked = crate::list_gutter::assert_rows_clear_the_scrollbar(
            window,
            "command-palette",
            "command",
        );
        assert!(checked > 5, "{checked} rows checked");

        // The shortcuts, at the end of the rows, are where the scrollbar would cover them.
        let list = window.within("command-palette").find("command").bounds();
        let shortcuts: Vec<_> = elements
            .iter()
            .filter(|element| {
                element.visible()
                    && element
                        .path()
                        .last()
                        .is_some_and(|id| format!("{id:?}").contains("palette-shortcut-"))
            })
            .collect();
        assert!(shortcuts.len() > 5, "{} shortcuts shown", shortcuts.len());
        for shortcut in shortcuts {
            assert!(
                shortcut.bounds().right() <= list.right() - scale::SIZE_SCROLLBAR,
                "{:?} ends under the scrollbar",
                shortcut.label()
            );
        }
    })
    .unwrap();
}
