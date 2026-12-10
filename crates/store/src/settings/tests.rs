use std::fs;

use proptest::prelude::*;

use super::*;
use crate::fs::{read_optional, write_atomic};

fn comments() -> FileComments {
    FileComments::new("Test settings.\n\nSecond paragraph.")
        .setting(SettingKey::Theme, "Which theme to show.")
}

fn custom() -> Settings {
    Settings {
        theme: ThemePreference::Dark,
        editor_font_size: 16,
        fetch_size: 250,
        fetch_limit: 20_000,
        confirm_destructive_statements: false,
        history_max_entries: 1_000,
        history_max_age_days: 30,
        sidebar_width: 300,
        results_height: 200,
        assistant_access: true,
    }
}

/// Reads `text` into a new document and returns it.
fn document_from(text: &str) -> SettingsDocument {
    let mut document = SettingsDocument::new(comments());
    document.read(Ok(Some(text.to_owned())));
    document
}

#[test]
fn defaults() {
    let settings = Settings::default();
    assert_eq!(settings.theme, ThemePreference::System);
    assert_eq!(settings.editor_font_size, DEFAULT_EDITOR_FONT_SIZE);
    assert_eq!(settings.fetch_size, DEFAULT_FETCH_SIZE);
    assert_eq!(settings.fetch_limit, DEFAULT_FETCH_LIMIT);
    assert!(settings.confirm_destructive_statements);
    assert_eq!(settings.history_max_entries, DEFAULT_HISTORY_MAX_ENTRIES);
    assert_eq!(settings.history_max_age_days, DEFAULT_HISTORY_MAX_AGE_DAYS);
    assert_eq!(settings.sidebar_width, DEFAULT_SIDEBAR_WIDTH);
    assert_eq!(settings.results_height, DEFAULT_RESULTS_HEIGHT);
    for key in SettingKey::ALL {
        assert!(settings.is_default(key), "{key:?}");
    }
    // Every default is within its own range.
    for key in SettingKey::ALL {
        if let (SettingKind::Number(range), SettingValue::Number(value)) =
            (key.kind(), settings.get(key))
        {
            assert!(range.contains(&value), "{key:?}");
        }
    }
}

#[test]
fn theme_choices_have_keys() {
    for choice in ThemePreference::ALL {
        assert_eq!(ThemePreference::from_key(choice.key()), Some(choice));
    }
    assert_eq!(ThemePreference::from_key("Dark"), None);
    assert_eq!(ThemePreference::default(), ThemePreference::System);
}

#[test]
fn every_setting_has_a_unique_path() {
    let mut paths: Vec<String> = SettingKey::ALL.iter().map(|key| key.path()).collect();
    assert_eq!(paths[1], "editor.font_size");
    paths.sort();
    paths.dedup();
    assert_eq!(paths.len(), SettingKey::ALL.len());
}

#[test]
fn set_checks_the_kind_and_the_range() {
    let mut settings = Settings::default();
    settings
        .set(SettingKey::FetchSize, SettingValue::Number(5000))
        .unwrap();
    assert_eq!(settings.fetch_size, 5000);
    assert!(!settings.is_default(SettingKey::FetchSize));

    let err = settings
        .set(SettingKey::FetchSize, SettingValue::Number(0))
        .unwrap_err();
    assert_eq!(err.key, SettingKey::FetchSize);
    assert_eq!(err.to_string(), "not a valid value for results.fetch_size");
    assert!(
        settings
            .set(SettingKey::EditorFontSize, SettingValue::Number(73))
            .is_err()
    );
    assert!(
        settings
            .set(SettingKey::Theme, SettingValue::Number(1))
            .is_err()
    );
    assert!(
        settings
            .set(SettingKey::FetchSize, SettingValue::Switch(true))
            .is_err()
    );
    assert!(
        settings
            .set(
                SettingKey::ConfirmDestructiveStatements,
                SettingValue::Number(1)
            )
            .is_err()
    );
    assert_eq!(settings.fetch_size, 5000, "a failed set changes nothing");

    for key in SettingKey::ALL {
        let value = custom().get(key);
        settings.set(key, value).unwrap();
        assert_eq!(settings.get(key), value);
    }
    assert_eq!(settings, custom());
    settings.reset(SettingKey::Theme);
    assert_eq!(settings.theme, ThemePreference::System);
    for key in SettingKey::ALL {
        settings.reset(key);
    }
    assert_eq!(settings, Settings::default());
}

/// The exact text of a settings file: a snapshot of the format.
#[test]
fn writes_defaults_as_comments_and_changes_as_values() {
    let settings = Settings {
        theme: ThemePreference::Dark,
        sidebar_width: 312,
        ..Settings::default()
    };
    assert_eq!(
        to_toml(&settings, &comments()),
        "\
# Test settings.
#
# Second paragraph.

version = 1

[appearance]
# Which theme to show.
theme = \"dark\"

[editor]
# font_size = 13

[results]
# fetch_size = 1000
# fetch_limit = 100000

[safety]
# confirm_destructive_statements = true

[history]
# max_entries = 50000
# max_age_days = 180

[layout]
sidebar_width = 312
# results_height = 280

[assistants]
# access = false
"
    );
}

#[test]
fn without_comments_the_file_starts_with_the_version() {
    let text = to_toml(&Settings::default(), &FileComments::default());
    assert!(text.starts_with("version = 1\n"), "{text}");
}

#[test]
fn the_fetch_limit_is_a_number_of_rows_within_its_range() {
    assert_eq!(SettingKey::FetchLimit.path(), "results.fetch_limit");
    assert_eq!(
        SettingKey::FetchLimit.kind(),
        SettingKind::Number(1_000..=10_000_000)
    );
    assert_eq!(DEFAULT_FETCH_LIMIT, 100_000);

    let mut settings = Settings::default();
    for limit in [1_000, 250_000, 10_000_000] {
        settings
            .set(SettingKey::FetchLimit, SettingValue::Number(limit))
            .unwrap();
        assert_eq!(settings.fetch_limit, limit);
    }
    for limit in [0, 999, 10_000_001, u32::MAX] {
        let err = settings
            .set(SettingKey::FetchLimit, SettingValue::Number(limit))
            .unwrap_err();
        assert_eq!(err.to_string(), "not a valid value for results.fetch_limit");
    }
    assert_eq!(
        settings.fetch_limit, 10_000_000,
        "a failed set changes nothing"
    );
    settings.reset(SettingKey::FetchLimit);
    assert!(settings.is_default(SettingKey::FetchLimit));
}

#[test]
fn a_fetch_limit_in_the_file_applies() {
    let parsed = parse("version = 1\n[results]\nfetch_limit = 2500\n");
    assert_eq!(parsed.settings.fetch_limit, 2500);
    assert_eq!(parsed.problems, []);
    let written = to_toml(&parsed.settings, &FileComments::default());
    assert!(written.contains("\nfetch_limit = 2500\n"), "{written}");
}

#[test]
fn an_out_of_range_fetch_limit_in_the_file_is_a_problem_and_the_default_applies() {
    for value in ["0", "999", "10000001", "-5", "1e9", "\"lots\"", "true"] {
        let parsed = parse(&format!(
            "version = 1\n[results]\nfetch_size = 50\nfetch_limit = {value}\n"
        ));
        assert_eq!(parsed.settings.fetch_limit, DEFAULT_FETCH_LIMIT, "{value}");
        assert_eq!(
            parsed.settings.fetch_size, 50,
            "the other entries still apply"
        );
        assert_eq!(
            parsed.problems,
            [SettingsProblem::InvalidValue {
                key: SettingKey::FetchLimit
            }],
            "{value}"
        );
    }
}

#[test]
fn reads_what_it_writes() {
    let parsed = parse(&to_toml(&custom(), &comments()));
    assert_eq!(parsed.settings, custom());
    assert_eq!(parsed.problems, []);
    assert!(!parsed.upgraded);
}

#[test]
fn a_minimal_file_has_defaults() {
    let parsed = parse("version = 1\n");
    assert_eq!(parsed.settings, Settings::default());
    assert_eq!(parsed.problems, []);
}

#[test]
fn a_file_that_is_not_toml_gives_defaults() {
    let parsed = parse("version = 1\n[editor]\nfont_size = \n");
    assert_eq!(parsed.settings, Settings::default());
    match parsed.problems.as_slice() {
        [SettingsProblem::Syntax { line, detail }] => {
            assert_eq!(*line, Some(3));
            assert!(!detail.is_empty());
        }
        other => panic!("unexpected problems: {other:?}"),
    }

    // Binary garbage too.
    let parsed = parse("\u{0}\u{1}garbage[[[");
    assert_eq!(parsed.settings, Settings::default());
    assert!(matches!(
        parsed.problems.as_slice(),
        [SettingsProblem::Syntax { .. }]
    ));
}

#[test]
fn the_version_is_required() {
    for text in ["", "[editor]\nfont_size = 20\n", "version = \"1\"\n"] {
        let parsed = parse(text);
        assert_eq!(parsed.settings, Settings::default(), "{text:?}");
        assert_eq!(
            parsed.problems,
            [SettingsProblem::MissingVersion],
            "{text:?}"
        );
    }
}

#[test]
fn unknown_and_newer_versions_give_defaults() {
    let parsed = parse("version = 2\n[editor]\nfont_size = 20\n");
    assert_eq!(parsed.settings, Settings::default());
    assert_eq!(
        parsed.problems,
        [SettingsProblem::NewerVersion { found: 2 }]
    );
    for version in [0, -3] {
        let parsed = parse(&format!("version = {version}\n"));
        assert_eq!(
            parsed.problems,
            [SettingsProblem::UnknownVersion { found: version }]
        );
    }
}

#[test]
fn invalid_entries_reset_only_themselves() {
    let parsed = parse(
        r#"
        version = 1
        results = 5
        colors = "pink"
        [appearance]
        theme = "neon"
        [editor]
        font_size = 99
        font_sise = 12
        [safety]
        confirm_destructive_statements = "yes"
        [layout]
        results_height = -1
        sidebar_width = 333
        "#,
    );
    let expected = Settings {
        sidebar_width: 333,
        ..Settings::default()
    };
    assert_eq!(parsed.settings, expected);
    assert_eq!(
        parsed.problems,
        [
            SettingsProblem::NotASection {
                key: "results".into()
            },
            SettingsProblem::UnknownSetting {
                key: "colors".into()
            },
            SettingsProblem::UnknownSetting {
                key: "editor.font_sise".into()
            },
            SettingsProblem::InvalidValue {
                key: SettingKey::Theme
            },
            SettingsProblem::InvalidValue {
                key: SettingKey::EditorFontSize
            },
            SettingsProblem::InvalidValue {
                key: SettingKey::ConfirmDestructiveStatements
            },
            SettingsProblem::InvalidValue {
                key: SettingKey::ResultsHeight
            },
        ]
    );
    assert!(parsed.problems.iter().all(SettingsProblem::prevents_saving));
}

/// Version 1 of a made-up history, where the fetch size was `[grid] batch`.
fn rename_batch(table: &mut Table) -> Result<(), String> {
    let Some(Value::Table(mut grid)) = table.remove("grid") else {
        return Ok(());
    };
    let batch = grid
        .remove("batch")
        .ok_or_else(|| String::from("[grid] has no batch"))?;
    let mut results = Table::new();
    results.insert("fetch_size".into(), batch);
    table.insert("results".into(), Value::Table(results));
    Ok(())
}

/// Version 2 of the made-up history, where the theme was `[appearance] dark = true`.
fn dark_flag_to_theme(table: &mut Table) -> Result<(), String> {
    if let Some(Value::Table(appearance)) = table.get_mut("appearance")
        && let Some(dark) = appearance.remove("dark")
    {
        let theme = match dark {
            Value::Boolean(true) => "dark",
            Value::Boolean(false) => "light",
            _ => return Err(String::from("`dark` is not true or false")),
        };
        appearance.insert("theme".into(), Value::from(theme));
    }
    Ok(())
}

const HISTORY: &[Migration] = &[rename_batch, dark_flag_to_theme];

#[test]
fn older_files_are_upgraded_step_by_step() {
    let v1 = "version = 1\n[grid]\nbatch = 50\n[appearance]\ndark = true\n";
    let parsed = parse_with(v1, HISTORY);
    let expected = Settings {
        fetch_size: 50,
        theme: ThemePreference::Dark,
        ..Settings::default()
    };
    assert_eq!(parsed.settings, expected);
    assert_eq!(parsed.problems, []);
    assert!(parsed.upgraded);

    // A file of version 2 only goes through the second migration: its `grid` is not renamed.
    let v2 = "version = 2\n[results]\nfetch_size = 70\n[appearance]\ndark = false\n";
    let parsed = parse_with(v2, HISTORY);
    assert_eq!(parsed.settings.fetch_size, 70);
    assert_eq!(parsed.settings.theme, ThemePreference::Light);
    assert!(parsed.upgraded);

    // The current version goes through none.
    let v3 = "version = 3\n[appearance]\ntheme = \"light\"\n";
    let parsed = parse_with(v3, HISTORY);
    assert_eq!(parsed.settings.theme, ThemePreference::Light);
    assert!(!parsed.upgraded);
    assert_eq!(parsed.problems, []);

    assert_eq!(
        parse_with("version = 4\n", HISTORY).problems,
        [SettingsProblem::NewerVersion { found: 4 }]
    );
}

#[test]
fn a_failed_migration_gives_defaults() {
    let parsed = parse_with("version = 2\n[appearance]\ndark = 1\n", HISTORY);
    assert_eq!(parsed.settings, Settings::default());
    assert_eq!(
        parsed.problems,
        [SettingsProblem::MigrationFailed {
            from: 2,
            detail: "`dark` is not true or false".into()
        }]
    );
    assert!(!parsed.upgraded);
}

#[test]
fn the_format_version_follows_the_migrations() {
    assert_eq!(FORMAT_VERSION as usize, MIGRATIONS.len() + 1);
    assert!(
        to_toml(&Settings::default(), &FileComments::default())
            .contains(&format!("version = {FORMAT_VERSION}\n"))
    );
}

#[test]
fn a_new_document_has_defaults_and_does_not_save_before_reading() {
    let mut document = SettingsDocument::new(comments());
    assert_eq!(document.settings(), &Settings::default());
    assert_eq!(document.problems(), []);
    assert!(!document.can_save());
    assert_eq!(document.set(custom()), None);
    assert_eq!(document.settings(), &custom());
}

#[test]
fn a_missing_file_gives_defaults_and_is_created_on_the_first_change() {
    let mut document = SettingsDocument::new(comments());
    let outcome = document.read(Ok(None));
    assert_eq!(outcome, ReadOutcome::default());
    assert!(document.can_save());

    let write = document.set(custom()).unwrap();
    assert_eq!(write.text(), to_toml(&custom(), &comments()));
    assert!(!document.write_finished(write.clone(), Ok(())));

    // Setting the same settings again writes nothing.
    assert_eq!(document.set(custom()), None);
    // Reading back what was written is not a change.
    assert_eq!(
        document.read(Ok(Some(write.text().to_owned()))),
        ReadOutcome::default()
    );
    assert_eq!(document.settings(), &custom());
}

#[test]
fn a_changed_file_is_read_again() {
    let mut document = document_from("version = 1\n");
    let outcome = document.read(Ok(Some(
        "version = 1\n[editor]\nfont_size = 20\n".to_owned(),
    )));
    assert!(outcome.changed);
    assert_eq!(outcome.write, None);
    assert_eq!(document.settings().editor_font_size, 20);

    // A change that keeps the same settings (a comment) is not a change.
    let outcome = document.read(Ok(Some(
        "# hello\nversion = 1\n[editor]\nfont_size = 20\n".to_owned(),
    )));
    assert!(!outcome.changed);

    // The file was deleted: back to the defaults.
    let outcome = document.read(Ok(None));
    assert!(outcome.changed);
    assert_eq!(document.settings(), &Settings::default());
}

#[test]
fn a_corrupted_file_gives_defaults_and_is_never_overwritten() {
    let mut document = document_from("version = 1\n[editor\nfont_size = 20\n");
    assert_eq!(document.settings(), &Settings::default());
    assert!(matches!(
        document.problems(),
        [SettingsProblem::Syntax { line: Some(2), .. }]
    ));
    assert!(!document.can_save());

    // Changes apply, but nothing is written.
    assert_eq!(document.set(custom()), None);
    assert_eq!(document.settings(), &custom());

    // Once the file is fixed, it is read again and saving resumes.
    let outcome = document.read(Ok(Some(
        "version = 1\n[editor]\nfont_size = 20\n".to_owned(),
    )));
    assert!(outcome.changed);
    assert_eq!(document.problems(), []);
    assert_eq!(document.settings().editor_font_size, 20);
    assert!(document.can_save());
    assert!(document.set(custom()).is_some());
}

#[test]
fn a_file_with_an_unknown_setting_is_not_overwritten() {
    let mut document = document_from("version = 1\n[editor]\nfont_size = 20\nwrap = true\n");
    assert_eq!(document.settings().editor_font_size, 20);
    assert_eq!(
        document.problems(),
        [SettingsProblem::UnknownSetting {
            key: "editor.wrap".into()
        }]
    );
    assert!(!document.can_save());
    assert_eq!(document.set(custom()), None);
}

#[test]
fn a_newer_file_is_not_overwritten() {
    let mut document = document_from("version = 99\n");
    assert!(!document.can_save());
    assert_eq!(document.set(custom()), None);
}

#[test]
fn an_unreadable_file_keeps_the_settings_in_effect() {
    let mut document = document_from("version = 1\n[editor]\nfont_size = 20\n");
    let outcome = document.read(Err("permission denied".into()));
    assert!(outcome.changed);
    assert_eq!(document.settings().editor_font_size, 20);
    assert_eq!(
        document.problems(),
        [SettingsProblem::Unreadable {
            detail: "permission denied".into()
        }]
    );
    assert!(!document.can_save());
    // The same error again is not a change.
    assert!(!document.read(Err("permission denied".into())).changed);
}

#[test]
fn an_upgraded_file_is_saved_in_the_current_format() {
    let mut document = SettingsDocument::new(comments());
    document.migrations = HISTORY;
    let v1 = "version = 1\n[grid]\nbatch = 50\n";
    let outcome = document.read(Ok(Some(v1.to_owned())));
    assert!(outcome.changed);
    assert_eq!(document.settings().fetch_size, 50);
    let write = outcome.write.unwrap();
    assert!(write.text().contains("version = 3\n"), "{}", write.text());
    assert!(
        write.text().contains("fetch_size = 50\n"),
        "{}",
        write.text()
    );
    assert_eq!(write.before, Some(Ok(Some(v1.to_owned()))));
    // The upgraded text reads back unchanged.
    assert_eq!(
        parse_with(write.text(), HISTORY).settings,
        *document.settings()
    );
    assert!(!document.read(Ok(Some(write.text().to_owned()))).changed);

    // A file that is upgraded but has another problem is not rewritten.
    let mut document = SettingsDocument::new(comments());
    document.migrations = HISTORY;
    let outcome = document.read(Ok(Some("version = 1\n[grid]\nbatch = 0\n".to_owned())));
    assert_eq!(outcome.write, None);
    assert_eq!(
        document.problems(),
        [SettingsProblem::InvalidValue {
            key: SettingKey::FetchSize
        }]
    );
}

#[test]
fn a_failed_write_is_reported_and_keeps_the_change() {
    let mut document = SettingsDocument::new(comments());
    document.read(Ok(None));
    let write = document.set(custom()).unwrap();
    assert!(document.write_finished(write, Err("disk full".into())));
    assert_eq!(
        document.problems(),
        [SettingsProblem::WriteFailed {
            detail: "disk full".into()
        }]
    );
    assert_eq!(document.settings(), &custom());
    // The file still doesn't exist: reading that is not a change, so the change stays.
    assert!(!document.read(Ok(None)).changed);
    assert_eq!(document.settings(), &custom());

    // A failed write doesn't stop the next one, and a successful one clears the problem.
    assert!(document.can_save());
    let mut next = custom();
    next.fetch_size = 77;
    let write = document.set(next).unwrap();
    assert!(document.write_finished(write, Ok(())));
    assert_eq!(document.problems(), []);
}

#[test]
fn a_failed_write_followed_by_another_keeps_the_newer_text() {
    let mut document = SettingsDocument::new(comments());
    document.read(Ok(None));
    let first = document.set(custom()).unwrap();
    let mut next = custom();
    next.fetch_size = 77;
    let second = document.set(next).unwrap();
    document.write_finished(first, Err("busy".into()));
    document.write_finished(second.clone(), Ok(()));
    // The newer write is what the file holds.
    assert_eq!(
        document.read(Ok(Some(second.text().to_owned()))),
        ReadOutcome::default()
    );
    assert_eq!(document.settings(), &next);
}

/// Settings survive a restart: what one run writes, the next one reads.
#[test]
fn settings_survive_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("config").join(SETTINGS_FILE);

    let mut first_run = SettingsDocument::new(comments());
    first_run.read(read_optional(&path).map_err(|err| err.to_string()));
    let write = first_run.set(custom()).unwrap();
    let result = write_atomic(&path, write.text().as_bytes()).map_err(|err| err.to_string());
    first_run.write_finished(write, result);
    assert_eq!(first_run.problems(), []);

    let mut second_run = SettingsDocument::new(comments());
    second_run.read(read_optional(&path).map_err(|err| err.to_string()));
    assert_eq!(second_run.settings(), &custom());
    assert_eq!(second_run.problems(), []);
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("theme = \"dark\"")
    );
}

fn any_theme() -> impl Strategy<Value = ThemePreference> {
    prop::sample::select(ThemePreference::ALL.to_vec())
}

prop_compose! {
    fn any_settings()(
        theme in any_theme(),
        editor_font_size in EDITOR_FONT_SIZE_RANGE,
        fetch_size in FETCH_SIZE_RANGE,
        fetch_limit in FETCH_LIMIT_RANGE,
        confirm_destructive_statements in any::<bool>(),
        history_max_entries in HISTORY_MAX_ENTRIES_RANGE,
        history_max_age_days in HISTORY_MAX_AGE_DAYS_RANGE,
        sidebar_width in PANEL_SIZE_RANGE,
        results_height in PANEL_SIZE_RANGE,
        assistant_access in any::<bool>(),
    ) -> Settings {
        Settings {
            theme,
            editor_font_size,
            fetch_size,
            fetch_limit,
            confirm_destructive_statements,
            history_max_entries,
            history_max_age_days,
            sidebar_width,
            results_height,
            assistant_access,
        }
    }
}

proptest! {
    /// Whatever the settings, writing and reading them gives them back, with any comments.
    #[test]
    fn settings_round_trip(settings in any_settings(), header in ".{0,80}", note in ".{0,40}") {
        let comments = FileComments::new(header).setting(SettingKey::FetchSize, note);
        let parsed = parse(&to_toml(&settings, &comments));
        prop_assert_eq!(parsed.settings, settings);
        prop_assert_eq!(parsed.problems, vec![]);
    }

    /// No input makes the parser panic, and every value it gives is valid.
    #[test]
    fn parsing_never_panics(text in ".{0,200}") {
        let parsed = parse(&text);
        let mut copy = Settings::default();
        for key in SettingKey::ALL {
            prop_assert!(copy.set(key, parsed.settings.get(key)).is_ok());
        }
    }

    /// Numbers out of range are reported and never applied.
    #[test]
    fn out_of_range_numbers_are_refused(font_size in any::<i64>()) {
        let parsed = parse(&format!("version = 1\n[editor]\nfont_size = {font_size}\n"));
        let valid = u32::try_from(font_size).is_ok_and(|size| EDITOR_FONT_SIZE_RANGE.contains(&size));
        if valid {
            prop_assert_eq!(i64::from(parsed.settings.editor_font_size), font_size);
            prop_assert!(parsed.problems.is_empty());
        } else {
            prop_assert_eq!(parsed.settings.editor_font_size, DEFAULT_EDITOR_FONT_SIZE);
            prop_assert_eq!(
                parsed.problems,
                vec![SettingsProblem::InvalidValue { key: SettingKey::EditorFontSize }]
            );
        }
    }
}
