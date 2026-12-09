use std::fs;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, Keystroke, TestAppContext, actions};
use proptest::prelude::*;

use super::*;
use crate::workspace::{CloseTab, ToggleResults, ToggleSidebar};

actions!(keymap_test, [Alpha, Beta, Gamma]);

fn label(_: &App) -> SharedString {
    "label".into()
}

/// Alpha and Beta apply in the workspace, Gamma everywhere.
fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new(Alpha, label)
            .context("Workspace")
            .default_keys(&["ctrl-a", "ctrl-k ctrl-a"]),
        CommandSpec::new(Beta, label)
            .context("Workspace")
            .default_keys(&["ctrl-b"]),
        CommandSpec::new(Gamma, label).default_keys(&["secondary-g"]),
    ]
}

fn user(text: &str) -> KeymapFile {
    KeymapFile::parse(text).unwrap()
}

fn bindings(resolution: &Resolution) -> Vec<(&str, &str)> {
    resolution
        .bindings()
        .iter()
        .map(|b| (b.action(), b.keys()))
        .collect()
}

#[test]
fn without_a_user_keymap_every_command_gets_its_defaults() {
    let resolution = resolve(&specs(), None, OperatingSystem::Linux);
    assert_eq!(
        bindings(&resolution),
        [
            ("keymap_test::Alpha", "ctrl-a"),
            ("keymap_test::Alpha", "ctrl-k ctrl-a"),
            ("keymap_test::Beta", "ctrl-b"),
            ("keymap_test::Gamma", "secondary-g"),
        ]
    );
    assert_eq!(resolution.problems(), []);
}

#[test]
fn user_bindings_replace_the_defaults_of_the_actions_they_name() {
    let file = user(
        r#"
        [bindings]
        "keymap_test::Alpha" = ["ctrl-1", "  ctrl-k   ctrl-2 "]
        "keymap_test::Gamma" = []
        "#,
    );
    let resolution = resolve(&specs(), Some(&file), OperatingSystem::Linux);
    assert_eq!(
        bindings(&resolution),
        [
            ("keymap_test::Alpha", "ctrl-1"),
            ("keymap_test::Alpha", "ctrl-k ctrl-2"),
            ("keymap_test::Beta", "ctrl-b"),
        ]
    );
    assert_eq!(resolution.problems(), []);
}

#[test]
fn unknown_actions_and_invalid_keys_are_reported_and_skipped() {
    let file = user(
        r#"
        [bindings]
        "keymap_test::Missing" = "ctrl-m"
        "keymap_test::Alpha" = ["ctrl-1", "ctrl-banana", "hyper-a", "", "ctrl-2"]
        "#,
    );
    let resolution = resolve(&specs(), Some(&file), OperatingSystem::Linux);
    assert_eq!(
        bindings(&resolution),
        [
            ("keymap_test::Alpha", "ctrl-1"),
            ("keymap_test::Alpha", "ctrl-2"),
            ("keymap_test::Beta", "ctrl-b"),
            ("keymap_test::Gamma", "secondary-g"),
        ]
    );
    assert_eq!(
        resolution.problems(),
        [
            KeymapProblem::UnknownAction {
                action: "keymap_test::Missing".into()
            },
            KeymapProblem::InvalidKeys {
                action: "keymap_test::Alpha".into(),
                keys: "ctrl-banana".into()
            },
            KeymapProblem::InvalidKeys {
                action: "keymap_test::Alpha".into(),
                keys: "hyper-a".into()
            },
            KeymapProblem::InvalidKeys {
                action: "keymap_test::Alpha".into(),
                keys: String::new()
            },
        ]
    );
}

#[test]
fn a_shortcut_shared_by_two_actions_in_the_same_place_is_a_conflict() {
    let file = user(
        r#"
        [bindings]
        "keymap_test::Beta" = "ctrl-a"
        "#,
    );
    let resolution = resolve(&specs(), Some(&file), OperatingSystem::Linux);
    assert_eq!(
        resolution.problems(),
        [KeymapProblem::Conflict {
            keys: "ctrl-a".into(),
            first: "keymap_test::Alpha",
            second: "keymap_test::Beta",
        }]
    );
    // Both stay bound: the warning tells the user to pick one.
    assert_eq!(bindings(&resolution).len(), 4);
}

#[test]
fn secondary_is_resolved_for_the_platform_before_comparing() {
    // On Linux `secondary-g` is `ctrl-g`; a global binding conflicts with the workspace's.
    let file = user(
        r#"
        [bindings]
        "keymap_test::Beta" = "ctrl-g"
        "#,
    );
    let linux = resolve(&specs(), Some(&file), OperatingSystem::Linux);
    assert_eq!(linux.problems().len(), 1);
    let mac = resolve(&specs(), Some(&file), OperatingSystem::Mac);
    assert_eq!(mac.problems(), []);
}

#[test]
fn separate_contexts_may_share_a_shortcut() {
    let specs = vec![
        CommandSpec::new(Alpha, label)
            .context("Editor")
            .default_keys(&["ctrl-a"]),
        CommandSpec::new(Beta, label)
            .context("Grid")
            .default_keys(&["ctrl-a"]),
    ];
    assert_eq!(resolve(&specs, None, OperatingSystem::Linux).problems(), []);
}

#[test]
fn a_repeated_shortcut_of_one_action_is_bound_once() {
    let file = user(
        r#"
        [bindings]
        "keymap_test::Alpha" = ["ctrl-1", "ctrl-1"]
        "#,
    );
    let resolution = resolve(&specs(), Some(&file), OperatingSystem::Linux);
    assert_eq!(
        bindings(&resolution)[..1],
        [("keymap_test::Alpha", "ctrl-1")]
    );
    assert_eq!(bindings(&resolution).len(), 3);
    assert_eq!(resolution.problems(), []);
}

proptest! {
    /// Whatever the user writes, every binding is for a registered action and parses, and each
    /// entry either is applied or is reported.
    #[test]
    fn resolving_any_keymap_yields_valid_bindings(
        entries in proptest::collection::btree_map(
            prop_oneof![
                Just("keymap_test::Alpha".to_owned()),
                Just("keymap_test::Beta".to_owned()),
                Just("keymap_test::Gamma".to_owned()),
                "[a-z]{1,6}::[A-Z][a-z]{0,6}",
            ],
            proptest::collection::vec(
                prop_oneof![
                    "(ctrl-|alt-|shift-|secondary-){0,3}[a-z0-9]",
                    "[a-z -]{0,10}",
                ],
                0..4,
            ),
            0..6,
        )
    ) {
        let file = KeymapFile::new_for_test(&entries);
        let specs = specs();
        let resolution = resolve(&specs, Some(&file), OperatingSystem::Linux);
        for binding in resolution.bindings() {
            prop_assert!(specs.iter().any(|s| s.name() == binding.action()));
            prop_assert!(parse_keys(binding.keys(), OperatingSystem::Linux).is_some());
        }
        for (action, keys) in &entries {
            let known = specs.iter().any(|s| s.name() == action);
            if !known {
                let unknown = KeymapProblem::UnknownAction {
                    action: action.clone(),
                };
                let reported = resolution.problems().contains(&unknown);
                prop_assert!(reported);
                continue;
            }
            for keys in keys {
                let applied = resolution.bindings().iter().any(|b| {
                    b.action() == action
                        && parse_keys(b.keys(), OperatingSystem::Linux)
                            == parse_keys(keys, OperatingSystem::Linux)
                });
                let reported = resolution.problems().contains(&KeymapProblem::InvalidKeys {
                    action: action.clone(),
                    keys: keys.clone(),
                });
                prop_assert!(applied || reported, "{keys:?} for {action} was dropped silently");
            }
        }
    }
}

/// Builds a keymap file from entries, through its text, as the user would write it.
trait NewForTest {
    fn new_for_test(entries: &std::collections::BTreeMap<String, Vec<String>>) -> Self;
}

impl NewForTest for KeymapFile {
    fn new_for_test(entries: &std::collections::BTreeMap<String, Vec<String>>) -> Self {
        let mut text = String::from("[bindings]\n");
        for (action, keys) in entries {
            let keys: Vec<String> = keys.iter().map(|k| format!("{k:?}")).collect();
            text.push_str(&format!("{action:?} = [{}]\n", keys.join(", ")));
        }
        KeymapFile::parse(&text).unwrap()
    }
}

// UI tests: the keymap applied to a running app.

/// The keystrokes bound to `action`, as gpui sees them.
fn bound_keys(cx: &mut TestAppContext, action: &dyn gpui_kit::Action) -> Vec<String> {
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

fn main_key(key: &str) -> String {
    let modifier = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    format!("{modifier}-{key}")
}

struct Harness {
    window: AnyWindowHandle,
    dir: tempfile::TempDir,
}

impl Harness {
    async fn open(cx: &mut TestAppContext, keymap: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        if let Some(text) = keymap {
            fs::write(dir.path().join(KEYMAP_FILE), text).unwrap();
        }
        cx.update(crate::init);
        let path = dir.path().join(KEYMAP_FILE);
        cx.update(|cx| watch(path, cx));
        cx.run_until_parked();
        let (window, _) = cx.update(crate::open_main_window).await.unwrap();
        cx.run_until_parked();
        Self { window, dir }
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join(KEYMAP_FILE)
    }

    /// Saves the keymap file and lets the watcher see it.
    fn save(&self, cx: &mut TestAppContext, text: &str) {
        fs::write(self.path(), text).unwrap();
        cx.executor().advance_clock(POLL_INTERVAL);
        cx.run_until_parked();
    }

    fn warning(&self, cx: &mut TestAppContext) -> Option<String> {
        shown_notice(cx, self.window, "keymap-problems")
    }
}

/// The text of the notice with element id `id` in `window`, if one is shown.
fn shown_notice(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    id: &'static str,
) -> Option<String> {
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window
            .try_find(id)
            .and_then(|notice| notice.label().map(String::from))
    })
    .unwrap()
}

#[gpui_kit::test]
fn the_defaults_apply_before_any_keymap_file_is_read(cx: &mut TestAppContext) {
    cx.update(crate::init);
    assert_eq!(bound_keys(cx, &ToggleSidebar), [main_key("b")]);
    assert_eq!(cx.update(|cx| problems(cx).len()), 0);
    assert_eq!(cx.update(|cx| path(cx).map(Path::to_path_buf)), None);
}

#[gpui_kit::test]
async fn the_user_keymap_is_read_at_startup(cx: &mut TestAppContext) {
    let app = Harness::open(
        cx,
        Some("[bindings]\n\"workspace::ToggleSidebar\" = \"secondary-shift-b\"\n"),
    )
    .await;
    assert_eq!(bound_keys(cx, &ToggleSidebar), [main_key("shift-b")]);
    assert_eq!(
        cx.update(|cx| path(cx).map(Path::to_path_buf)),
        Some(app.path())
    );

    // The new shortcut works, the old one no longer does.
    cx.simulate_keystrokes(app.window, "secondary-b");
    cx.run_until_parked();
    let visible = |cx: &mut TestAppContext| {
        cx.update_window(app.window, |root, window, cx| {
            window.render_frame(cx);
            let _ = root;
            use gpui_kit::test::TestWindowExt as _;
            window.try_find("workspace-sidebar").is_some()
        })
        .unwrap()
    };
    assert!(visible(cx));
    cx.simulate_keystrokes(app.window, "secondary-shift-b");
    cx.run_until_parked();
    assert!(!visible(cx));
}

#[gpui_kit::test]
async fn saving_the_keymap_rebinds_without_a_restart(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    assert_eq!(bound_keys(cx, &ToggleResults), [main_key("j")]);

    app.save(
        cx,
        "[bindings]\n\"workspace::ToggleResults\" = [\"alt-r\", \"ctrl-k r\"]\n",
    );
    assert_eq!(bound_keys(cx, &ToggleResults), ["alt-r", "ctrl-k r"]);
    // gpui-kit's own bindings survive the reload.
    let has_component_bindings = cx.update(|cx| {
        cx.key_bindings()
            .borrow()
            .bindings()
            .any(|binding| commands::find(cx, binding.action().name()).is_none())
    });
    assert!(has_component_bindings);

    // Deleting the file brings the defaults back.
    fs::remove_file(app.path()).unwrap();
    cx.executor().advance_clock(POLL_INTERVAL);
    cx.run_until_parked();
    assert_eq!(bound_keys(cx, &ToggleResults), [main_key("j")]);
}

#[gpui_kit::test]
async fn problems_show_a_warning_until_they_are_fixed(cx: &mut TestAppContext) {
    let app = Harness::open(cx, Some("[bindings]\n\"workspace::Nope\" = \"ctrl-n\"\n")).await;
    assert_eq!(
        cx.update(|cx| problems(cx).to_vec()),
        [KeymapProblem::UnknownAction {
            action: "workspace::Nope".into()
        }]
    );
    let warning = app.warning(cx).expect("a warning is shown at startup");
    assert!(
        warning.contains("workspace::Nope is not an action"),
        "{warning}"
    );

    // A conflict names both commands.
    app.save(
        cx,
        "[bindings]\n\"workspace::CloseTab\" = \"secondary-b\"\n",
    );
    let warning = app.warning(cx).expect("the conflict is shown");
    assert!(
        warning.contains("\"Close tab\" and \"Show or hide the sidebar\"")
            || warning.contains("\"Show or hide the sidebar\" and \"Close tab\""),
        "{warning}"
    );
    assert_eq!(bound_keys(cx, &CloseTab), [main_key("b")]);

    app.save(
        cx,
        "[bindings]\n\"workspace::CloseTab\" = \"secondary-shift-x\"\n",
    );
    assert_eq!(cx.update(|cx| problems(cx).len()), 0);
    // The warning leaves through its exit transition.
    cx.executor().advance_clock(Duration::from_millis(500));
    assert_eq!(app.warning(cx), None);
}

#[gpui_kit::test]
async fn a_broken_file_keeps_the_shortcuts_in_effect(cx: &mut TestAppContext) {
    let app = Harness::open(
        cx,
        Some("[bindings]\n\"workspace::CloseTab\" = \"alt-w\"\n"),
    )
    .await;
    app.save(cx, "[bindings]\n\"workspace::CloseTab\" = \n");
    assert_eq!(bound_keys(cx, &CloseTab), ["alt-w"]);
    let problems = cx.update(|cx| problems(cx).to_vec());
    assert!(
        matches!(
            problems.as_slice(),
            [KeymapProblem::Syntax { line: Some(2), .. }]
        ),
        "{problems:?}"
    );
    let warning = app.warning(cx).unwrap();
    assert!(
        warning.contains("keymap.toml has an error on line 2"),
        "{warning}"
    );
}

#[gpui_kit::test]
async fn an_unreadable_file_is_reported(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    // A directory where the file should be can't be read as text.
    fs::create_dir(app.path()).unwrap();
    cx.executor().advance_clock(POLL_INTERVAL);
    cx.run_until_parked();
    let problems = cx.update(|cx| problems(cx).to_vec());
    assert!(
        matches!(problems.as_slice(), [KeymapProblem::Unreadable { .. }]),
        "{problems:?}"
    );
    assert!(app.warning(cx).unwrap().contains("could not be read"));
}

#[gpui_kit::test]
async fn opening_the_keymap_file_creates_it_from_the_template(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    cx.dispatch_action(app.window, OpenKeymapFile);
    cx.run_until_parked();
    assert_eq!(cx.opened_path(), Some(app.path()));

    let text = fs::read_to_string(app.path()).unwrap();
    assert!(
        text.contains(
            "# \"workspace::ToggleSidebar\" = \"secondary-b\"  # Show or hide the sidebar"
        )
    );
    assert!(
        text.contains("# \"workspace::NextTab\" = [\"ctrl-tab\", \"ctrl-pagedown\"]  # Next tab")
    );
    assert!(
        text.contains("# \"workspace::NewConnection\" = \"secondary-shift-n\"  # New connection")
    );
    assert!(text.contains("# \"connections::Disconnect\" = []  # Disconnect"));
    // The template is valid and changes nothing until the user edits it.
    assert_eq!(KeymapFile::parse(&text).unwrap(), KeymapFile::default());

    // An existing file is opened as it is, never overwritten.
    fs::write(app.path(), "# mine\n").unwrap();
    cx.dispatch_action(app.window, OpenKeymapFile);
    cx.run_until_parked();
    assert_eq!(fs::read_to_string(app.path()).unwrap(), "# mine\n");
}

#[gpui_kit::test]
async fn a_keymap_file_that_cannot_be_created_is_reported(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    // The parent of the keymap file is a regular file, so the directory can't be created.
    let blocker = dir.path().join("not-a-dir");
    fs::write(&blocker, "").unwrap();
    cx.update(crate::init);
    cx.update(|cx| watch(blocker.join(KEYMAP_FILE), cx));
    let (window, _) = cx.update(crate::open_main_window).await.unwrap();
    cx.run_until_parked();

    cx.dispatch_action(window, OpenKeymapFile);
    cx.run_until_parked();
    assert_eq!(cx.opened_path(), None);
    let shown = shown_notice(cx, window, "keymap-create-failed").expect("an error is shown");
    assert!(!shown.is_empty());
}

#[gpui_kit::test]
fn every_default_shortcut_parses_and_none_conflict(cx: &mut TestAppContext) {
    cx.update(crate::init);
    cx.update(|cx| {
        for os in [OperatingSystem::Mac, OperatingSystem::Linux] {
            let resolution = resolve(commands::commands(cx), None, os);
            assert_eq!(resolution.problems(), [], "{os:?}");
        }
        let messages: Vec<_> = [
            KeymapProblem::Unreadable {
                detail: "denied".into(),
            },
            KeymapProblem::Syntax {
                line: None,
                detail: "bad".into(),
            },
            KeymapProblem::UnknownKey("theme".into()),
            KeymapProblem::BindingsNotATable,
            KeymapProblem::InvalidValue {
                action: "a::B".into(),
            },
        ]
        .iter()
        .map(|problem| problem.message(cx).to_string())
        .collect();
        assert_eq!(
            messages,
            [
                "keymap.toml could not be read: denied. The shortcuts in effect stay as they are.",
                "keymap.toml has an error: bad. The shortcuts in effect stay as they are.",
                "\"theme\" is not a keymap setting and was ignored. Shortcuts go under [bindings].",
                "\"bindings\" must be a table, written [bindings]. It was ignored.",
                "The shortcut for a::B must be a key combination in quotes, or a list of them. It was ignored.",
            ]
        );
        // A conflict with an action that isn't registered names the action.
        let conflict = KeymapProblem::Conflict {
            keys: "ctrl-x".into(),
            first: "a::Gone",
            second: "workspace::CloseTab",
        };
        assert_eq!(
            conflict.message(cx).as_ref(),
            "ctrl-x is the shortcut of both \"a::Gone\" and \"Close tab\". Only one of them will run."
        );
    });
}

#[test]
fn the_default_path_is_the_keymap_file_in_the_config_directory() {
    assert_eq!(
        default_path(),
        sextant_store::fs::default_config_dir().map(|dir| dir.join("keymap.toml"))
    );
}

#[test]
fn file_problems_convert_one_to_one() {
    let file = KeymapFile::parse("theme = 1\nbindings = 2\n").unwrap();
    let problems: Vec<KeymapProblem> = file.problems().iter().map(Into::into).collect();
    assert_eq!(
        problems,
        [
            KeymapProblem::UnknownKey("theme".into()),
            KeymapProblem::BindingsNotATable
        ]
    );
    let file = KeymapFile::parse("[bindings]\n\"a::B\" = 1\n").unwrap();
    let problem: KeymapProblem = (&file.problems()[0]).into();
    assert_eq!(
        problem,
        KeymapProblem::InvalidValue {
            action: "a::B".into()
        }
    );
    // Keystroke is re-exported for the tests that compare parsed shortcuts.
    let _ = Keystroke::default();
}
