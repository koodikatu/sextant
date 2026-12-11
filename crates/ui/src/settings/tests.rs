use std::fs;

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, Entity, Focusable as _, Pixels, TestAppContext, px};
use sextant_store::settings::{DEFAULT_SIDEBAR_WIDTH, PANEL_SIZE_RANGE};

use super::*;
use crate::theme::{ActiveTokens as _, Appearance, scale};
use crate::workspace::{Area, Workspace};

/// The app with a settings file in a temporary directory, and its main window.
struct Harness {
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
    dir: tempfile::TempDir,
}

impl Harness {
    /// Starts the app the way `main` does: the settings file is read before the window opens.
    /// `file` is written as the settings file first, if given.
    async fn open(cx: &mut TestAppContext, file: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self::open_in(cx, dir, file).await
    }

    async fn open_in(cx: &mut TestAppContext, dir: tempfile::TempDir, file: Option<&str>) -> Self {
        let path = dir.path().join(SETTINGS_FILE);
        if let Some(text) = file {
            fs::write(&path, text).unwrap();
        }
        cx.update(crate::init);
        let loaded = cx.update(|cx| watch(path, cx));
        cx.run_until_parked();
        loaded.await;
        let (window, workspace) = cx.update(crate::open_main_window).await.unwrap();
        // Focus events only reach an active window, as they do on screen.
        cx.update_window(window, |_, window, _| window.activate_window())
            .unwrap();
        let harness = Self {
            window,
            workspace,
            dir,
        };
        harness.render(cx);
        harness
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join(SETTINGS_FILE)
    }

    fn file(&self) -> Option<String> {
        fs::read_to_string(self.path()).ok()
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

    fn click(&self, cx: &mut TestAppContext, id: impl Into<gpui_kit::ElementId>) {
        let id = id.into();
        cx.update_window(self.window, |_, window, cx| window.click(id, cx))
            .unwrap();
        self.render(cx);
    }

    /// Saves the settings file from outside the app and lets the watcher see it.
    fn save(&self, cx: &mut TestAppContext, text: &str) {
        fs::write(self.path(), text).unwrap();
        cx.executor().advance_clock(POLL_INTERVAL);
        self.render(cx);
    }

    /// Opens the settings view with its shortcut and returns it.
    fn open_settings(&self, cx: &mut TestAppContext) -> Entity<SettingsView> {
        self.press(cx, "secondary-,");
        self.view(cx).expect("the settings view opened")
    }

    fn view(&self, cx: &mut TestAppContext) -> Option<Entity<SettingsView>> {
        self.workspace
            .read_with(cx, |workspace, _| workspace.settings_view())
    }

    /// Types `query` into the settings view's search field, replacing what was there.
    fn search(&self, cx: &mut TestAppContext, view: &Entity<SettingsView>, query: &str) {
        let search = view.read_with(cx, |view, _| view.search().clone());
        self.focus(cx, &search);
        self.press(cx, "secondary-a backspace");
        self.type_text(cx, query);
    }

    fn focus(
        &self,
        cx: &mut TestAppContext,
        input: &Entity<gpui_kit::component::input::InputState>,
    ) {
        cx.update_window(self.window, |_, window, cx| {
            input.update(cx, |input, cx| input.focus(window, cx))
        })
        .unwrap();
        self.render(cx);
    }

    fn visible(&self, cx: &mut TestAppContext, view: &Entity<SettingsView>) -> Vec<SettingKey> {
        view.read_with(cx, |view, cx| view.visible(cx))
    }

    fn exists(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        cx.update_window(self.window, |_, window, _| window.try_find(id).is_some())
            .unwrap()
    }

    /// The accessible label of the element `id`, if it is drawn.
    fn label(&self, cx: &mut TestAppContext, id: &'static str) -> Option<String> {
        cx.update_window(self.window, |_, window, _| {
            window
                .try_find(id)
                .and_then(|element| element.label().map(String::from))
        })
        .unwrap()
    }

    fn sidebar_width(&self, cx: &mut TestAppContext) -> Pixels {
        self.workspace
            .read_with(cx, |workspace, cx| workspace.sidebar_width(cx))
            .unwrap_or_default()
    }

    fn results_height(&self, cx: &mut TestAppContext) -> Pixels {
        self.workspace
            .read_with(cx, |workspace, cx| workspace.results_height(cx))
            .unwrap_or_default()
    }
}

#[gpui_kit::test]
fn the_defaults_apply_before_the_file_is_read(cx: &mut TestAppContext) {
    // Before anything is initialized, the defaults are there and changes are ignored.
    cx.update(|cx| {
        assert_eq!(get(cx), Settings::default());
        update(cx, |settings| settings.fetch_size = 5);
        assert_eq!(get(cx), Settings::default());
    });
    cx.update(crate::init);
    cx.update(|cx| {
        assert_eq!(get(cx), Settings::default());
        assert!(problems(cx).is_empty());
        assert!(!can_save(cx));
        assert_eq!(path(cx), None);
        // Without a file, changes apply but nothing is saved.
        update(cx, |settings| settings.fetch_size = 5);
        assert_eq!(get(cx).fetch_size, 5);
    });
}

#[gpui_kit::test]
fn the_default_path_is_the_settings_file_in_the_config_directory() {
    if let Some(path) = default_path() {
        assert!(path.ends_with(SETTINGS_FILE));
        assert!(path.is_absolute());
    }
}

#[gpui_kit::test]
async fn settings_survive_a_restart(cx: &mut TestAppContext, restarted: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    assert_eq!(
        app.file(),
        None,
        "nothing is written until a setting changes"
    );
    cx.update(|cx| {
        update(cx, |settings| {
            settings.theme = ThemePreference::Dark;
            settings.fetch_size = 250;
            settings.sidebar_width = 300;
        })
    });
    app.render(cx);
    let text = app.file().expect("the change was saved");
    assert!(text.contains("theme = \"dark\""), "{text}");
    assert!(text.contains("fetch_size = 250"), "{text}");
    // The file explains itself, in the user's language.
    assert!(text.starts_with("# Sextant settings."), "{text}");
    assert!(
        text.contains("# Result fetch size: How many rows"),
        "{text}"
    );

    // The next run starts with the saved settings: theme, layout and all.
    let dir = app.dir;
    let app = Harness::open_in(restarted, dir, None).await;
    let cx = restarted;
    cx.update(|cx| {
        assert_eq!(get(cx).theme, ThemePreference::Dark);
        assert_eq!(get(cx).fetch_size, 250);
        assert_eq!(cx.tokens().appearance, Appearance::Dark);
    });
    assert!((app.sidebar_width(cx) - px(300.)).abs() < px(0.5));
}

#[gpui_kit::test]
async fn a_corrupted_file_falls_back_to_defaults_with_a_visible_warning(cx: &mut TestAppContext) {
    let broken = "version = 1\n[editor\nfont_size = 20\n";
    let app = Harness::open(cx, Some(broken)).await;
    cx.update(|cx| {
        assert_eq!(get(cx), Settings::default());
        assert!(matches!(
            problems(cx),
            [SettingsProblem::Syntax { line: Some(2), .. }]
        ));
        assert!(!can_save(cx));
    });
    let warning = app
        .label(cx, "settings-problems")
        .expect("a warning is shown");
    assert!(
        warning.contains("settings.toml has an error on line 2"),
        "{warning}"
    );
    assert!(
        warning.contains("is not changed while it has problems"),
        "{warning}"
    );

    // Changing a setting applies it but never overwrites the broken file.
    cx.update(|cx| update(cx, |settings| settings.fetch_size = 42));
    app.render(cx);
    assert_eq!(cx.update(|cx| get(cx).fetch_size), 42);
    assert_eq!(app.file().as_deref(), Some(broken));

    // The settings view shows the same problems at the top.
    app.open_settings(cx);
    assert!(
        app.exists(cx, "settings-problems-banner"),
        "the view shows the problems"
    );

    // Fixing the file reads it again and removes the warning.
    app.save(cx, "version = 1\n[editor]\nfont_size = 20\n");
    cx.update(|cx| {
        assert_eq!(get(cx).editor_font_size, 20);
        assert!(problems(cx).is_empty());
        assert!(can_save(cx));
    });
    cx.executor().advance_clock(Duration::from_millis(500));
    app.render(cx);
    assert_eq!(app.label(cx, "settings-problems"), None);
    assert!(!app.exists(cx, "settings-problems-banner"));
}

#[gpui_kit::test]
async fn every_problem_has_a_message(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let all = [
        SettingsProblem::Unreadable {
            detail: "denied".into(),
        },
        SettingsProblem::Syntax {
            line: Some(3),
            detail: "bad".into(),
        },
        SettingsProblem::Syntax {
            line: None,
            detail: "bad".into(),
        },
        SettingsProblem::MissingVersion,
        SettingsProblem::UnknownVersion { found: 0 },
        SettingsProblem::NewerVersion { found: 7 },
        SettingsProblem::MigrationFailed {
            from: 1,
            detail: "nope".into(),
        },
        SettingsProblem::NotASection {
            key: "editor".into(),
        },
        SettingsProblem::UnknownSetting {
            key: "editor.wrap".into(),
        },
        SettingsProblem::InvalidValue {
            key: SettingKey::Theme,
        },
        SettingsProblem::InvalidValue {
            key: SettingKey::EditorFontSize,
        },
        SettingsProblem::InvalidValue {
            key: SettingKey::ConfirmDestructiveStatements,
        },
        SettingsProblem::WriteFailed {
            detail: "disk full".into(),
        },
    ];
    let messages: Vec<String> = cx.update(|cx| {
        all.iter()
            .map(|problem| problem_message(problem, cx).to_string())
            .collect()
    });
    for message in &messages {
        assert!(!message.contains("missing message"), "{message}");
    }
    assert!(messages[3].contains("\"version = 1\""), "{}", messages[3]);
    assert!(
        messages[5].contains("newer version of Sextant"),
        "{}",
        messages[5]
    );
    assert!(
        messages[10].contains("editor.font_size must be a whole number from 6 to 72"),
        "{}",
        messages[10]
    );
    assert!(
        messages[10].contains("The default, 13, is used"),
        "{}",
        messages[10]
    );
    assert!(
        messages[9].contains("The default, \"system\""),
        "{}",
        messages[9]
    );
    assert!(messages[11].contains("true or false"), "{}", messages[11]);
}

#[gpui_kit::test]
async fn a_file_changed_outside_the_app_applies_without_a_restart(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    cx.update(|cx| {
        Theme::change(ThemeMode::Light, None, cx);
    });
    app.save(cx, "version = 1\n[appearance]\ntheme = \"dark\"\n");
    cx.update(|cx| {
        assert_eq!(get(cx).theme, ThemePreference::Dark);
        assert_eq!(cx.tokens().appearance, Appearance::Dark);
    });
    app.save(cx, "version = 1\n[appearance]\ntheme = \"light\"\n");
    cx.update(|cx| assert_eq!(cx.tokens().appearance, Appearance::Light));

    // A layout size from the file resizes the panel.
    app.save(cx, "version = 1\n[layout]\nsidebar_width = 333\n");
    assert_eq!(app.sidebar_width(cx), px(333.));

    // Deleting the file brings the defaults back.
    fs::remove_file(app.path()).unwrap();
    cx.executor().advance_clock(POLL_INTERVAL);
    app.render(cx);
    cx.update(|cx| assert_eq!(get(cx), Settings::default()));
    assert_eq!(app.sidebar_width(cx), scale::SIZE_SIDEBAR);
}

#[gpui_kit::test]
async fn resizing_a_panel_saves_its_size(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    app.press(cx, "secondary-alt-r right");
    let width = scale::SIZE_SIDEBAR + scale::SIZE_RESIZE_STEP;
    assert_eq!(app.sidebar_width(cx), width);
    assert_eq!(
        cx.update(|cx| get(cx).sidebar_width),
        DEFAULT_SIDEBAR_WIDTH + 32
    );
    let text = app.file().unwrap();
    assert!(text.contains("sidebar_width = 292"), "{text}");

    app.press(cx, "secondary-alt-r down");
    assert_eq!(
        cx.update(|cx| get(cx).results_height),
        f32::from(scale::SIZE_RESULTS - scale::SIZE_RESIZE_STEP) as u32
    );

    // Resetting the size resets the setting, and the file shows the default as a comment.
    app.press(cx, "secondary-alt-r b");
    app.press(cx, "secondary-alt-r j");
    cx.update(|cx| assert_eq!(get(cx), Settings::default()));
    let text = app.file().unwrap();
    assert!(text.contains("# sidebar_width = 260"), "{text}");

    // A hidden panel's size isn't saved.
    app.press(cx, "secondary-b");
    cx.update(|cx| assert_eq!(get(cx).sidebar_width, DEFAULT_SIDEBAR_WIDTH));
}

#[gpui_kit::test]
async fn the_settings_view_opens_from_the_command_palette(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    app.press(cx, "secondary-shift-p");
    app.type_text(cx, "open settings");
    let names = app.workspace.read_with(cx, |workspace, cx| {
        workspace
            .command_palette()
            .map(|palette| palette.read(cx).names())
    });
    assert_eq!(
        names.as_deref().and_then(<[_]>::first),
        Some(&"sextant::OpenSettings")
    );
    app.press(cx, "enter");

    let view = app.view(cx).expect("the settings view opened");
    let titles = app
        .workspace
        .read_with(cx, |workspace, cx| workspace.tab_titles(cx));
    assert_eq!(titles, ["Settings"]);
    // Focus is in the search field, ready to type.
    let search_focused = cx
        .update_window(app.window, |_, window, cx| {
            view.read(cx)
                .search()
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        })
        .unwrap();
    assert!(search_focused);
    assert_eq!(app.visible(cx, &view), SettingKey::ALL);

    // Opening it again activates the same tab.
    app.press(cx, "secondary-1");
    let again = app.open_settings(cx);
    assert_eq!(again.entity_id(), view.entity_id());
    let (count, focused) = app.workspace.read_with(cx, |workspace, _| {
        (workspace.tab_count(), workspace.active_tab_index())
    });
    assert_eq!((count, focused), (1, Some(0)));
    let area = cx
        .update_window(app.window, |_, window, cx| {
            app.workspace.read(cx).focused_area(window, cx)
        })
        .unwrap();
    assert_eq!(area, Some(Area::Editor));
}

#[gpui_kit::test]
async fn searching_finds_a_setting_by_any_word_of_its_name_or_description(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    let view = app.open_settings(cx);

    app.type_text(cx, "fetch");
    assert_eq!(
        view.read_with(cx, |view, _| view.query().to_string()),
        "fetch"
    );
    assert_eq!(
        app.visible(cx, &view),
        [SettingKey::FetchSize, SettingKey::FetchLimit]
    );
    assert!(app.exists(cx, "setting-row-results.fetch_size"));
    assert!(app.exists(cx, "setting-row-results.fetch_limit"));
    assert!(!app.exists(cx, "setting-row-appearance.theme"));

    // A word of the description.
    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "pixels");
    assert_eq!(
        app.visible(cx, &view),
        [
            SettingKey::EditorFontSize,
            SettingKey::SidebarWidth,
            SettingKey::ResultsHeight
        ]
    );
    // Several words narrow it down; a keyword or the key in the file works too.
    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "pix results");
    assert_eq!(app.visible(cx, &view), [SettingKey::ResultsHeight]);
    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "TRUNCATE");
    assert_eq!(
        app.visible(cx, &view),
        [SettingKey::ConfirmDestructiveStatements]
    );
    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "font_size");
    assert_eq!(app.visible(cx, &view), [SettingKey::EditorFontSize]);

    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "zzz");
    assert!(app.visible(cx, &view).is_empty());
    let message = app.label(cx, "settings-no-match").unwrap();
    assert_eq!(message, "No setting matches \"zzz\".");

    // Escape clears the search.
    app.press(cx, "escape");
    assert_eq!(app.visible(cx, &view), SettingKey::ALL);
}

#[gpui_kit::test]
async fn settings_are_edited_and_reset_in_the_view(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    let view = app.open_settings(cx);
    assert!(app.label(cx, "setting-row-results.fetch_size").is_some());

    // A switch.
    app.search(cx, &view, "destructive");
    app.click(cx, "setting-switch-safety.confirm_destructive_statements");
    assert!(!cx.update(|cx| get(cx).confirm_destructive_statements));
    assert!(
        app.file()
            .unwrap()
            .contains("confirm_destructive_statements = false")
    );

    // A choice.
    app.search(cx, &view, "theme");
    app.click(cx, "setting-theme-dark");
    cx.update(|cx| {
        assert_eq!(get(cx).theme, ThemePreference::Dark);
        assert_eq!(cx.tokens().appearance, Appearance::Dark);
    });

    // A number, typed: applied at once when valid.
    app.search(cx, &view, "fetch");
    let input = view.read_with(cx, |view, _| {
        view.number_input(SettingKey::FetchSize).unwrap().clone()
    });
    app.focus(cx, &input);
    app.press(cx, "secondary-a backspace");
    assert!(view.read_with(cx, |view, _| view.is_invalid(SettingKey::FetchSize)));
    assert!(app.exists(cx, "setting-error-results.fetch_size"));
    app.type_text(cx, "2500");
    assert_eq!(cx.update(|cx| get(cx).fetch_size), 2500);
    assert!(!view.read_with(cx, |view, _| view.is_invalid(SettingKey::FetchSize)));

    // Out of range: marked and not applied; leaving the field puts the value back. (A number
    // typed digit by digit is applied as soon as it is valid, so test a value with no valid
    // beginning.)
    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "0");
    assert_eq!(cx.update(|cx| get(cx).fetch_size), 2500);
    let error = app.label(cx, "setting-error-results.fetch_size").unwrap();
    assert_eq!(error, "Enter a whole number from 1 to 100000.");
    app.press(cx, "secondary-1");
    assert_eq!(
        input.read_with(cx, |input, _| input.value().to_string()),
        "2500"
    );
    assert!(!app.exists(cx, "setting-error-results.fetch_size"));

    // The arrow keys step the value.
    app.focus(cx, &input);
    app.press(cx, "up");
    assert_eq!(cx.update(|cx| get(cx).fetch_size), 2600);

    // Reset gives the default back, in the setting and in the field.
    app.click(cx, "setting-reset-results.fetch_size");
    assert_eq!(cx.update(|cx| get(cx).fetch_size), 1000);
    assert_eq!(
        input.read_with(cx, |input, _| input.value().to_string()),
        "1000"
    );
    app.search(cx, &view, "theme");
    app.click(cx, "setting-reset-appearance.theme");
    app.search(cx, &view, "destructive");
    app.click(cx, "setting-reset-safety.confirm_destructive_statements");
    cx.update(|cx| assert_eq!(get(cx), Settings::default()));
    let text = app.file().unwrap();
    assert!(text.contains("# fetch_size = 1000"), "{text}");
}

#[gpui_kit::test]
async fn a_panel_size_set_in_the_view_resizes_the_panel(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    let view = app.open_settings(cx);
    app.search(cx, &view, "results height");
    let input = view.read_with(cx, |view, _| {
        view.number_input(SettingKey::ResultsHeight)
            .unwrap()
            .clone()
    });
    app.focus(cx, &input);
    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "200");
    assert_eq!(app.results_height(cx), px(200.));

    // A size the panel can't have is brought within its limits, and the field shows that once
    // it is left.
    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "10");
    assert_eq!(app.results_height(cx), scale::SIZE_RESULTS_MIN);
    app.press(cx, "secondary-1");
    let min = f32::from(scale::SIZE_RESULTS_MIN) as u32;
    assert_eq!(cx.update(|cx| get(cx).results_height), min);
    assert_eq!(
        input.read_with(cx, |input, _| input.value().to_string()),
        min.to_string()
    );
    assert!(PANEL_SIZE_RANGE.contains(&min));
}

#[gpui_kit::test]
async fn an_editor_font_size_set_in_the_view_resizes_open_editors_at_once(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    app.press(cx, "secondary-n");
    let editor = app
        .workspace
        .read_with(cx, |workspace, _| {
            workspace.tabs_of::<crate::sql_editor::SqlEditor>().last()
        })
        .unwrap();
    let font_size = |cx: &mut TestAppContext| editor.read_with(cx, |editor, _| editor.font_size());
    let default = sextant_store::settings::DEFAULT_EDITOR_FONT_SIZE;
    assert_eq!(font_size(cx), px(default as f32));

    let view = app.open_settings(cx);
    app.search(cx, &view, "font");
    let input = view.read_with(cx, |view, _| {
        view.number_input(SettingKey::EditorFontSize)
            .unwrap()
            .clone()
    });
    app.focus(cx, &input);
    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "20");
    assert_eq!(font_size(cx), px(20.));
    // The arrow keys step it, and reset gives the default back, each applied at once.
    app.press(cx, "up");
    assert_eq!(font_size(cx), px(21.));
    app.click(cx, "setting-reset-editor.font_size");
    assert_eq!(font_size(cx), px(default as f32));
}

#[gpui_kit::test]
async fn a_fetch_limit_set_in_the_view_applies_to_the_next_query(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    let panel = app
        .workspace
        .read_with(cx, |workspace, _| workspace.results().clone());
    let limit = |cx: &mut TestAppContext| panel.read_with(cx, |panel, cx| panel.fetch_limit(cx));
    assert_eq!(limit(cx), 100_000, "the default");

    let view = app.open_settings(cx);
    // Its own words find it, and not the fetch size.
    for query in ["fetch limit", "results.fetch_limit", "pauses"] {
        app.search(cx, &view, query);
        assert_eq!(app.visible(cx, &view), [SettingKey::FetchLimit], "{query}");
    }
    assert_eq!(
        app.label(cx, "setting-row-results.fetch_limit").as_deref(),
        Some("Result fetch limit")
    );
    let input = view.read_with(cx, |view, _| {
        view.number_input(SettingKey::FetchLimit).unwrap().clone()
    });
    app.focus(cx, &input);
    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "2500");
    assert_eq!(cx.update(|cx| get(cx).fetch_limit), 2500);
    assert_eq!(limit(cx), 2500, "the next query pauses at the new limit");
    let text = app.file().unwrap();
    assert!(text.contains("\nfetch_limit = 2500\n"), "{text}");

    // Below the range: marked, not applied. (No beginning of "999" is valid either.)
    app.press(cx, "secondary-a backspace");
    app.type_text(cx, "999");
    assert_eq!(limit(cx), 2500);
    let error = app.label(cx, "setting-error-results.fetch_limit").unwrap();
    assert_eq!(error, "Enter a whole number from 1000 to 10000000.");

    app.click(cx, "setting-reset-results.fetch_limit");
    assert_eq!(limit(cx), 100_000);
    let text = app.file().unwrap();
    assert!(text.contains("# fetch_limit = 100000"), "{text}");
}

#[gpui_kit::test]
async fn an_out_of_range_fetch_limit_in_the_file_is_reported_and_the_default_applies(
    cx: &mut TestAppContext,
) {
    let file = "version = 1\n[results]\nfetch_limit = 50\n";
    let app = Harness::open(cx, Some(file)).await;
    cx.update(|cx| {
        assert_eq!(
            get(cx).fetch_limit,
            sextant_store::settings::DEFAULT_FETCH_LIMIT
        );
        assert_eq!(
            problems(cx),
            [SettingsProblem::InvalidValue {
                key: SettingKey::FetchLimit
            }]
        );
    });
    let warning = app
        .label(cx, "settings-problems")
        .expect("a warning is shown");
    assert!(
        warning.contains("results.fetch_limit must be a whole number from 1000 to 10000000"),
        "{warning}"
    );
    assert!(
        warning.contains("The default, 100000, is used"),
        "{warning}"
    );
    let panel = app
        .workspace
        .read_with(cx, |workspace, _| workspace.results().clone());
    assert_eq!(
        panel.read_with(cx, |panel, cx| panel.fetch_limit(cx)),
        100_000
    );
}

#[gpui_kit::test]
async fn opening_the_settings_file_creates_it_with_every_setting(cx: &mut TestAppContext) {
    let app = Harness::open(cx, None).await;
    cx.dispatch_action(app.window, OpenSettingsFile);
    app.render(cx);
    assert_eq!(cx.opened_path(), Some(app.path()));
    let text = app.file().unwrap();
    for key in SettingKey::ALL {
        assert!(
            text.contains(&format!("# {} = ", key.name())),
            "{key:?}: {text}"
        );
    }
    assert_eq!(
        sextant_store::settings::parse(&text).settings,
        Settings::default()
    );

    // An existing file is opened as it is, never overwritten.
    fs::write(app.path(), "# mine\n").unwrap();
    cx.dispatch_action(app.window, OpenSettingsFile);
    app.render(cx);
    assert_eq!(fs::read_to_string(app.path()).unwrap(), "# mine\n");

    // The button in the settings view does the same.
    app.open_settings(cx);
    fs::remove_file(app.path()).unwrap();
    app.click(cx, "settings-open-file");
    assert!(app.file().is_some());
}

/// A failed write is reported, and the change still applies until the app quits. The directory
/// is made read-only, so the file can be read but not replaced.
#[cfg(unix)]
#[gpui_kit::test]
async fn a_settings_file_that_cannot_be_written_is_reported(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;
    let app = Harness::open(cx, Some("version = 1\n")).await;
    fs::set_permissions(app.dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
    if fs::write(app.dir.path().join("probe"), "").is_ok() {
        // Permissions don't apply (running as root): nothing to test here.
        return;
    }

    cx.update(|cx| update(cx, |settings| settings.fetch_size = 7));
    app.render(cx);
    cx.update(|cx| {
        assert_eq!(get(cx).fetch_size, 7, "the change applies anyway");
        assert!(matches!(
            problems(cx),
            [SettingsProblem::WriteFailed { .. }]
        ));
        assert!(can_save(cx), "the next change tries again");
    });
    let warning = app
        .label(cx, "settings-problems")
        .expect("a warning is shown");
    assert!(warning.contains("Settings could not be saved"), "{warning}");
    assert!(
        !warning.contains("is not changed while it has problems"),
        "{warning}"
    );

    // The next poll doesn't take the unchanged file for a change and undo the setting.
    cx.executor().advance_clock(POLL_INTERVAL);
    app.render(cx);
    cx.update(|cx| assert_eq!(get(cx).fetch_size, 7));

    // Once the file can be written again, the next change is saved and the warning goes.
    fs::set_permissions(app.dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    cx.update(|cx| update(cx, |settings| settings.fetch_size = 8));
    app.render(cx);
    cx.update(|cx| assert!(problems(cx).is_empty()));
    assert!(app.file().unwrap().contains("fetch_size = 8"));
}

#[gpui_kit::test]
async fn a_settings_file_that_cannot_be_read_or_created_is_reported(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    // The parent of the settings file is a regular file: the file can't be read or created.
    let blocker = dir.path().join("not-a-dir");
    fs::write(&blocker, "").unwrap();
    cx.update(crate::init);
    let loaded = cx.update(|cx| watch(blocker.join(SETTINGS_FILE), cx));
    cx.run_until_parked();
    loaded.await;
    let (window, _) = cx.update(crate::open_main_window).await.unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(matches!(problems(cx), [SettingsProblem::Unreadable { .. }]));
        assert!(!can_save(cx));
        assert!(problem_lines(cx)[0].contains("could not be read"));
    });

    cx.dispatch_action(window, OpenSettingsFile);
    cx.run_until_parked();
    assert_eq!(cx.opened_path(), None);
    let shown = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window
                .try_find("settings-create-failed")
                .and_then(|notice| notice.label().map(String::from))
        })
        .unwrap()
        .expect("an error is shown");
    assert!(!shown.is_empty());
}

/// The palette's theme commands and the theme setting are one preference: a command is saved
/// in the settings, and a setting changed in the view or the file sets the theme.
#[gpui_kit::test]
async fn the_theme_commands_and_the_theme_setting_agree(cx: &mut TestAppContext) {
    let app = Harness::open(cx, Some("version = 1\n[appearance]\ntheme = \"light\"\n")).await;
    cx.update(|cx| {
        assert_eq!(crate::theme::preference(cx), ThemePreference::Light);
        assert!(!cx.theme().is_dark());
    });

    cx.dispatch_action(app.window, crate::theme::UseDarkTheme);
    app.render(cx);
    cx.update(|cx| {
        assert_eq!(get(cx).theme, ThemePreference::Dark);
        assert!(cx.theme().is_dark());
    });
    let file = app.file().unwrap();
    assert!(file.contains("theme = \"dark\""), "{file}");

    cx.update(|cx| update(cx, |settings| settings.theme = ThemePreference::System));
    app.render(cx);
    cx.update(|cx| assert_eq!(crate::theme::preference(cx), ThemePreference::System));

    // Choosing what is already set changes nothing and writes nothing.
    let before = app.file().unwrap();
    cx.dispatch_action(app.window, crate::theme::FollowSystemTheme);
    app.render(cx);
    assert_eq!(app.file().unwrap(), before);
}

#[gpui_kit::test]
fn every_setting_has_a_name_a_description_and_keywords(cx: &mut TestAppContext) {
    cx.update(crate::init);
    cx.update(|cx| {
        for key in SettingKey::ALL {
            for text in [label(key, cx), description(key, cx), keywords(key, cx)] {
                assert!(!text.is_empty() && !text.contains("missing"), "{key:?}");
            }
        }
        for choice in ThemePreference::ALL {
            assert!(!theme_label(choice, cx).is_empty());
        }
    });
}

#[gpui_kit::test]
async fn the_results_height_over_a_hidden_editor_is_never_saved_or_replaced(
    cx: &mut TestAppContext,
) {
    let app = Harness::open(cx, None).await;
    app.press(cx, "secondary-shift-j");
    cx.update(|cx| assert_eq!(get(cx), Settings::default()));

    // A height from the file waits, like one for a hidden panel: the results keep filling the
    // column, and come back at the height they had.
    app.save(cx, "version = 1\n[layout]\nresults_height = 333\n");
    assert_eq!(app.results_height(cx), scale::SIZE_RESULTS);
    app.press(cx, "secondary-shift-j");
    assert_eq!(app.results_height(cx), scale::SIZE_RESULTS);
    assert_eq!(cx.update(|cx| get(cx).results_height), 333);
}
