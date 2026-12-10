//! The user's settings: a typed model, and the TOML file it is saved in.
//!
//! The file lives in the configuration directory as [`SETTINGS_FILE`]. It is meant to be read and
//! edited by hand as well as from the app:
//!
//! ```toml
//! version = 1
//!
//! [appearance]
//! theme = "dark"
//!
//! [editor]
//! # font_size = 13
//! ```
//!
//! Only settings that differ from their default are written as values; the others are written as
//! comments that show the default, so the file lists every setting and a reset setting follows a
//! later change of its default.
//!
//! [`SettingsDocument`] holds the settings in effect and decides what to write, without doing any
//! I/O itself: the caller reads and writes the file (off the UI thread) and reports back. The
//! rules it follows:
//!
//! - A file that can't be read, isn't valid TOML or has an unknown `version` gives the default
//!   settings. A single invalid or unknown entry only resets that entry. Each problem is listed
//!   in [`SettingsDocument::problems`], so the app can show it.
//! - A file with any problem is never overwritten: changes made in the app then apply until it
//!   quits, and are saved again once the file is fixed. What the user wrote is never destroyed.
//! - A file written in an older format is upgraded through [`MIGRATIONS`], and saved in the
//!   current format.

use std::fmt::Write as _;
use std::ops::RangeInclusive;

use toml::{Table, Value};

/// The name of the settings file inside the configuration directory.
pub const SETTINGS_FILE: &str = "settings.toml";

/// One step of the file format's history: turns a file of version `n` into version `n + 1`,
/// changing the table in place. The `version` key is updated by the caller.
pub type Migration = fn(&mut Table) -> Result<(), String>;

/// The migrations of the file format, in order: the first turns version 1 into version 2, and so
/// on. Version 1 is the first format, so there are none yet.
///
/// To change the format: add a migration here (which raises [`FORMAT_VERSION`]), write the new
/// format in [`SettingsDocument`], and test the upgrade from a file of the previous version.
pub const MIGRATIONS: &[Migration] = &[];

/// The version of the file format this build writes: one more than the number of
/// [`MIGRATIONS`]. Files with a newer version are read as defaults and never overwritten, so an
/// older build doesn't destroy a newer one's settings.
pub const FORMAT_VERSION: u32 = MIGRATIONS.len() as u32 + 1;

/// The default size of text in the SQL editor, in pixels.
pub const DEFAULT_EDITOR_FONT_SIZE: u32 = 13;
/// The sizes the SQL editor's text can have, in pixels.
pub const EDITOR_FONT_SIZE_RANGE: RangeInclusive<u32> = 6..=72;
/// The default number of rows fetched from the server at a time.
pub const DEFAULT_FETCH_SIZE: u32 = 1000;
/// The numbers of rows that can be fetched at a time.
pub const FETCH_SIZE_RANGE: RangeInclusive<u32> = 1..=100_000;
/// The default number of rows a result holds before fetching pauses.
pub const DEFAULT_FETCH_LIMIT: u32 = 100_000;
/// The numbers of rows a result can hold before fetching pauses.
pub const FETCH_LIMIT_RANGE: RangeInclusive<u32> = 1_000..=10_000_000;
/// The default number of statements the query history keeps.
pub const DEFAULT_HISTORY_MAX_ENTRIES: u32 = 50_000;
/// The numbers of statements the query history can keep.
pub const HISTORY_MAX_ENTRIES_RANGE: RangeInclusive<u32> = 100..=1_000_000;
/// The default number of days the query history keeps a statement.
pub const DEFAULT_HISTORY_MAX_AGE_DAYS: u32 = 180;
/// The numbers of days the query history can keep a statement.
pub const HISTORY_MAX_AGE_DAYS_RANGE: RangeInclusive<u32> = 1..=3650;
/// The default width of the sidebar, in pixels.
pub const DEFAULT_SIDEBAR_WIDTH: u32 = 260;
/// The default height of the results panel, in pixels.
pub const DEFAULT_RESULTS_HEIGHT: u32 = 280;
/// The panel sizes the file accepts, in pixels. The interface keeps panels within narrower limits
/// of its own.
pub const PANEL_SIZE_RANGE: RangeInclusive<u32> = 1..=10_000;

/// Which theme to show: the same preference the command palette's theme commands set.
pub use sextant_core::theme::ThemePreference;

/// Every setting, as the file and the interface name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SettingKey {
    /// [`Settings::theme`].
    Theme,
    /// [`Settings::editor_font_size`].
    EditorFontSize,
    /// [`Settings::fetch_size`].
    FetchSize,
    /// [`Settings::fetch_limit`].
    FetchLimit,
    /// [`Settings::confirm_destructive_statements`].
    ConfirmDestructiveStatements,
    /// [`Settings::history_max_entries`].
    HistoryMaxEntries,
    /// [`Settings::history_max_age_days`].
    HistoryMaxAgeDays,
    /// [`Settings::sidebar_width`].
    SidebarWidth,
    /// [`Settings::results_height`].
    ResultsHeight,
    /// [`Settings::assistant_access`].
    AssistantAccess,
}

impl SettingKey {
    /// Every setting, in the order of the file and the interface.
    pub const ALL: [Self; 10] = [
        Self::Theme,
        Self::EditorFontSize,
        Self::FetchSize,
        Self::FetchLimit,
        Self::ConfirmDestructiveStatements,
        Self::HistoryMaxEntries,
        Self::HistoryMaxAgeDays,
        Self::SidebarWidth,
        Self::ResultsHeight,
        Self::AssistantAccess,
    ];

    /// The table the setting is in, in the file.
    pub fn section(self) -> &'static str {
        match self {
            Self::Theme => "appearance",
            Self::EditorFontSize => "editor",
            Self::FetchSize | Self::FetchLimit => "results",
            Self::ConfirmDestructiveStatements => "safety",
            Self::HistoryMaxEntries | Self::HistoryMaxAgeDays => "history",
            Self::SidebarWidth | Self::ResultsHeight => "layout",
            Self::AssistantAccess => "assistants",
        }
    }

    /// The setting's key inside its table.
    pub fn name(self) -> &'static str {
        match self {
            Self::Theme => "theme",
            Self::EditorFontSize => "font_size",
            Self::FetchSize => "fetch_size",
            Self::FetchLimit => "fetch_limit",
            Self::ConfirmDestructiveStatements => "confirm_destructive_statements",
            Self::HistoryMaxEntries => "max_entries",
            Self::HistoryMaxAgeDays => "max_age_days",
            Self::SidebarWidth => "sidebar_width",
            Self::ResultsHeight => "results_height",
            Self::AssistantAccess => "access",
        }
    }

    /// The setting's full name in the file, such as `editor.font_size`.
    pub fn path(self) -> String {
        format!("{}.{}", self.section(), self.name())
    }

    /// The kind of value the setting holds.
    pub fn kind(self) -> SettingKind {
        match self {
            Self::Theme => SettingKind::Theme,
            Self::EditorFontSize => SettingKind::Number(EDITOR_FONT_SIZE_RANGE),
            Self::FetchSize => SettingKind::Number(FETCH_SIZE_RANGE),
            Self::FetchLimit => SettingKind::Number(FETCH_LIMIT_RANGE),
            Self::ConfirmDestructiveStatements | Self::AssistantAccess => SettingKind::Switch,
            Self::HistoryMaxEntries => SettingKind::Number(HISTORY_MAX_ENTRIES_RANGE),
            Self::HistoryMaxAgeDays => SettingKind::Number(HISTORY_MAX_AGE_DAYS_RANGE),
            Self::SidebarWidth | Self::ResultsHeight => SettingKind::Number(PANEL_SIZE_RANGE),
        }
    }

    fn find(section: &str, name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|key| key.section() == section && key.name() == name)
    }
}

/// The kind of value a setting holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingKind {
    /// One of the [`ThemePreference`]s.
    Theme,
    /// A whole number in this range.
    Number(RangeInclusive<u32>),
    /// On or off.
    Switch,
}

/// The value of one setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingValue {
    /// A [`SettingKind::Theme`] value.
    Theme(ThemePreference),
    /// A [`SettingKind::Number`] value.
    Number(u32),
    /// A [`SettingKind::Switch`] value.
    Switch(bool),
}

impl SettingValue {
    /// The value as it is written in the settings file.
    pub fn to_toml(self) -> String {
        match self {
            Self::Theme(choice) => Value::from(choice.key()).to_string(),
            Self::Number(number) => number.to_string(),
            Self::Switch(on) => on.to_string(),
        }
    }
}

/// The user's settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Which theme to show.
    pub theme: ThemePreference,
    /// The size of text in the SQL editor, in pixels, within [`EDITOR_FONT_SIZE_RANGE`].
    pub editor_font_size: u32,
    /// How many rows are fetched from the server at a time while results stream in, within
    /// [`FETCH_SIZE_RANGE`].
    pub fetch_size: u32,
    /// How many rows a result holds before fetching pauses, and how many more each "fetch more"
    /// adds, within [`FETCH_LIMIT_RANGE`].
    pub fetch_limit: u32,
    /// Whether destructive statements (`DROP`, `TRUNCATE`, `UPDATE` or `DELETE` without `WHERE`)
    /// need confirmation on protected connections.
    pub confirm_destructive_statements: bool,
    /// The most statements the query history keeps, within [`HISTORY_MAX_ENTRIES_RANGE`]. The
    /// oldest go first.
    pub history_max_entries: u32,
    /// How many days the query history keeps a statement, within
    /// [`HISTORY_MAX_AGE_DAYS_RANGE`].
    pub history_max_age_days: u32,
    /// The width of the sidebar, in pixels, as the user last left it.
    pub sidebar_width: u32,
    /// The height of the results panel, in pixels, as the user last left it.
    pub results_height: u32,
    /// Whether AI assistants may create, change and delete their scripts over MCP (ADR 0024).
    /// Off by default: while it is off, the app opens no socket.
    pub assistant_access: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemePreference::System,
            editor_font_size: DEFAULT_EDITOR_FONT_SIZE,
            fetch_size: DEFAULT_FETCH_SIZE,
            fetch_limit: DEFAULT_FETCH_LIMIT,
            confirm_destructive_statements: true,
            history_max_entries: DEFAULT_HISTORY_MAX_ENTRIES,
            history_max_age_days: DEFAULT_HISTORY_MAX_AGE_DAYS,
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            results_height: DEFAULT_RESULTS_HEIGHT,
            assistant_access: false,
        }
    }
}

impl Settings {
    /// The value of the setting `key`.
    pub fn get(&self, key: SettingKey) -> SettingValue {
        match key {
            SettingKey::Theme => SettingValue::Theme(self.theme),
            SettingKey::EditorFontSize => SettingValue::Number(self.editor_font_size),
            SettingKey::FetchSize => SettingValue::Number(self.fetch_size),
            SettingKey::FetchLimit => SettingValue::Number(self.fetch_limit),
            SettingKey::ConfirmDestructiveStatements => {
                SettingValue::Switch(self.confirm_destructive_statements)
            }
            SettingKey::HistoryMaxEntries => SettingValue::Number(self.history_max_entries),
            SettingKey::HistoryMaxAgeDays => SettingValue::Number(self.history_max_age_days),
            SettingKey::SidebarWidth => SettingValue::Number(self.sidebar_width),
            SettingKey::ResultsHeight => SettingValue::Number(self.results_height),
            SettingKey::AssistantAccess => SettingValue::Switch(self.assistant_access),
        }
    }

    /// Sets the setting `key` to `value`. Fails, changing nothing, when the value is of the wrong
    /// kind or out of the setting's range.
    pub fn set(&mut self, key: SettingKey, value: SettingValue) -> Result<(), InvalidValue> {
        let invalid = InvalidValue { key };
        match (key, value) {
            (SettingKey::Theme, SettingValue::Theme(choice)) => self.theme = choice,
            (SettingKey::ConfirmDestructiveStatements, SettingValue::Switch(on)) => {
                self.confirm_destructive_statements = on;
            }
            (SettingKey::AssistantAccess, SettingValue::Switch(on)) => {
                self.assistant_access = on;
            }
            (_, SettingValue::Number(number)) => {
                let SettingKind::Number(range) = key.kind() else {
                    return Err(invalid);
                };
                if !range.contains(&number) {
                    return Err(invalid);
                }
                match key {
                    SettingKey::EditorFontSize => self.editor_font_size = number,
                    SettingKey::FetchSize => self.fetch_size = number,
                    SettingKey::FetchLimit => self.fetch_limit = number,
                    SettingKey::HistoryMaxEntries => self.history_max_entries = number,
                    SettingKey::HistoryMaxAgeDays => self.history_max_age_days = number,
                    SettingKey::SidebarWidth => self.sidebar_width = number,
                    SettingKey::ResultsHeight => self.results_height = number,
                    SettingKey::Theme
                    | SettingKey::ConfirmDestructiveStatements
                    | SettingKey::AssistantAccess => {
                        return Err(invalid);
                    }
                }
            }
            _ => return Err(invalid),
        }
        Ok(())
    }

    /// Gives the setting `key` its default value.
    pub fn reset(&mut self, key: SettingKey) {
        let default = Self::default().get(key);
        // The default is always valid for its own key.
        let _always_ok = self.set(key, default);
    }

    /// Whether the setting `key` has its default value.
    pub fn is_default(&self, key: SettingKey) -> bool {
        self.get(key) == Self::default().get(key)
    }
}

/// A value of the wrong kind, or out of range, for the setting `key`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("not a valid value for {}", key.path())]
pub struct InvalidValue {
    /// The setting.
    pub key: SettingKey,
}

/// Something wrong with the settings file. The settings it concerns have their default value.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SettingsProblem {
    /// The file exists but couldn't be read.
    Unreadable {
        /// The error, as the operating system describes it.
        detail: String,
    },
    /// The file isn't valid TOML.
    Syntax {
        /// The line of the error, counted from 1, when known.
        line: Option<usize>,
        /// The error, as the TOML parser describes it.
        detail: String,
    },
    /// The file has no `version`, or it isn't a whole number.
    MissingVersion,
    /// The file's `version` is one no version of the app has written.
    UnknownVersion {
        /// The file's version.
        found: i64,
    },
    /// The file was written by a newer version of the app.
    NewerVersion {
        /// The file's version.
        found: i64,
    },
    /// The file is in an older format that couldn't be upgraded.
    MigrationFailed {
        /// The version the failed migration started from.
        from: u32,
        /// What went wrong.
        detail: String,
    },
    /// A top-level key that holds settings, such as `editor`, isn't a table.
    NotASection {
        /// The key.
        key: String,
    },
    /// A key that isn't a setting, such as `editor.font_sise`.
    UnknownSetting {
        /// The key, with its table, as written in the file.
        key: String,
    },
    /// A setting's value is of the wrong kind or out of range.
    InvalidValue {
        /// The setting.
        key: SettingKey,
    },
    /// The file couldn't be written. Changes apply until the app quits.
    WriteFailed {
        /// The error, as the operating system describes it.
        detail: String,
    },
}

impl SettingsProblem {
    /// Whether the problem keeps the file from being saved: true for every problem with what the
    /// file holds, so a file the app didn't fully understand is never overwritten.
    pub fn prevents_saving(&self) -> bool {
        !matches!(self, Self::WriteFailed { .. })
    }
}

/// The settings read from the text of a settings file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedSettings {
    /// The settings: defaults where the file has a problem.
    pub settings: Settings,
    /// What was wrong, in a stable order. Empty when the whole file was understood.
    pub problems: Vec<SettingsProblem>,
    /// Whether the file was in an older format and was upgraded.
    pub upgraded: bool,
}

/// Reads the settings from the text of a settings file, upgrading older formats with
/// [`MIGRATIONS`]. Never fails: problems are reported in the result.
pub fn parse(text: &str) -> ParsedSettings {
    parse_with(text, MIGRATIONS)
}

/// [`parse`] with the format history `migrations`: the current version is one more than their
/// number.
fn parse_with(text: &str, migrations: &[Migration]) -> ParsedSettings {
    let mut parsed = ParsedSettings {
        settings: Settings::default(),
        problems: Vec::new(),
        upgraded: false,
    };
    let mut table: Table = match text.parse() {
        Ok(table) => table,
        Err(err) => {
            let err: toml::de::Error = err;
            parsed.problems.push(SettingsProblem::Syntax {
                line: err.span().map(|span| line_of(text, span.start)),
                detail: err.message().trim().to_owned(),
            });
            return parsed;
        }
    };
    let current = i64::try_from(migrations.len()).unwrap_or(i64::MAX - 1) + 1;
    let version = match table.remove("version") {
        Some(Value::Integer(version)) => version,
        _ => {
            parsed.problems.push(SettingsProblem::MissingVersion);
            return parsed;
        }
    };
    if version > current {
        parsed
            .problems
            .push(SettingsProblem::NewerVersion { found: version });
        return parsed;
    }
    let Ok(start) = usize::try_from(version - 1) else {
        parsed
            .problems
            .push(SettingsProblem::UnknownVersion { found: version });
        return parsed;
    };
    for (index, migration) in migrations.iter().enumerate().skip(start) {
        if let Err(detail) = migration(&mut table) {
            parsed.problems.push(SettingsProblem::MigrationFailed {
                from: u32::try_from(index + 1).unwrap_or(u32::MAX),
                detail,
            });
            return parsed;
        }
        parsed.upgraded = true;
    }

    for (section, value) in table {
        let Value::Table(entries) = value else {
            let problem = if SettingKey::ALL.iter().any(|key| key.section() == section) {
                SettingsProblem::NotASection { key: section }
            } else {
                SettingsProblem::UnknownSetting { key: section }
            };
            parsed.problems.push(problem);
            continue;
        };
        for (name, value) in entries {
            let Some(key) = SettingKey::find(&section, &name) else {
                parsed.problems.push(SettingsProblem::UnknownSetting {
                    key: format!("{section}.{name}"),
                });
                continue;
            };
            let applied = value_of(key, &value)
                .ok_or(InvalidValue { key })
                .and_then(|value| parsed.settings.set(key, value));
            if applied.is_err() {
                parsed.problems.push(SettingsProblem::InvalidValue { key });
            }
        }
    }
    // TOML tables may keep the file's order or sort their keys, depending on the features other
    // crates enable; sort, so the result never depends on that.
    parsed.problems.sort();
    parsed
}

/// The value `value` holds for `key`, if it is of the right kind. Ranges are checked when it is
/// set.
fn value_of(key: SettingKey, value: &Value) -> Option<SettingValue> {
    match (key.kind(), value) {
        (SettingKind::Theme, Value::String(text)) => {
            ThemePreference::from_key(text).map(SettingValue::Theme)
        }
        (SettingKind::Number(_), Value::Integer(number)) => {
            u32::try_from(*number).ok().map(SettingValue::Number)
        }
        (SettingKind::Switch, Value::Boolean(on)) => Some(SettingValue::Switch(*on)),
        _ => None,
    }
}

/// The line, counted from 1, of the byte at `offset` in `text`.
fn line_of(text: &str, offset: usize) -> usize {
    let offset = offset.min(text.len());
    text.as_bytes()[..offset]
        .iter()
        .filter(|byte| **byte == b'\n')
        .count()
        + 1
}

/// The comments written into the settings file, in the user's language.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileComments {
    header: String,
    settings: Vec<(SettingKey, String)>,
}

impl FileComments {
    /// Comments with `header` at the top of the file, and none for the settings yet.
    pub fn new(header: impl Into<String>) -> Self {
        Self {
            header: header.into(),
            settings: Vec::new(),
        }
    }

    /// Adds `comment` above the setting `key`.
    pub fn setting(mut self, key: SettingKey, comment: impl Into<String>) -> Self {
        self.settings.push((key, comment.into()));
        self
    }

    fn for_setting(&self, key: SettingKey) -> Option<&str> {
        self.settings
            .iter()
            .find(|(other, _)| *other == key)
            .map(|(_, comment)| comment.as_str())
    }
}

/// Writes `settings` in the current file format, with `comments`. Settings at their default
/// value are written as comments that show the default.
pub fn to_toml(settings: &Settings, comments: &FileComments) -> String {
    to_toml_version(settings, comments, MIGRATIONS)
}

/// [`to_toml`] for the format history `migrations`.
fn to_toml_version(
    settings: &Settings,
    comments: &FileComments,
    migrations: &[Migration],
) -> String {
    let version = migrations.len() + 1;
    let defaults = Settings::default();
    let mut text = String::new();
    push_comment(&mut text, &comments.header);
    if !text.is_empty() {
        text.push('\n');
    }
    let _ = writeln!(text, "version = {version}");
    let mut section = "";
    for key in SettingKey::ALL {
        if key.section() != section {
            section = key.section();
            let _ = write!(text, "\n[{section}]\n");
        }
        if let Some(comment) = comments.for_setting(key) {
            push_comment(&mut text, comment);
        }
        let value = settings.get(key);
        if value == defaults.get(key) {
            let _ = writeln!(text, "# {} = {}", key.name(), value.to_toml());
        } else {
            let _ = writeln!(text, "{} = {}", key.name(), value.to_toml());
        }
    }
    text
}

/// Appends `comment` to `text`, one TOML comment line per line. Control characters, which TOML
/// doesn't allow in comments, become spaces.
fn push_comment(text: &mut String, comment: &str) {
    for line in comment.lines() {
        let line: String = line
            .chars()
            .map(|c| if c.is_control() && c != '\t' { ' ' } else { c })
            .collect();
        let line = line.trim_end();
        if line.is_empty() {
            text.push_str("#\n");
        } else {
            let _ = writeln!(text, "# {line}");
        }
    }
}

/// The result of reading the settings file: its text, `None` when there is no file, or the
/// error.
pub type FileRead = Result<Option<String>, String>;

/// A write of the settings file that [`SettingsDocument`] asks for. Write [`Self::text`] to the
/// file, then report the result with [`SettingsDocument::write_finished`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingWrite {
    text: String,
    /// What the file held before, as far as the document knew.
    before: Option<FileRead>,
}

impl PendingWrite {
    /// The new contents of the file.
    pub fn text(&self) -> &str {
        &self.text
    }
}

/// What changed after [`SettingsDocument::read`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadOutcome {
    /// Whether the settings or the problems changed.
    pub changed: bool,
    /// A write that upgrades a file in an older format.
    pub write: Option<PendingWrite>,
}

/// The settings in effect and what is known about the file, without any I/O.
///
/// The caller reads the file and passes the result to [`Self::read`], at startup and whenever it
/// may have changed; it writes what [`Self::set`] returns and reports the result with
/// [`Self::write_finished`].
#[derive(Clone, Debug)]
pub struct SettingsDocument {
    settings: Settings,
    problems: Vec<SettingsProblem>,
    comments: FileComments,
    /// What the file held when last read or written: `None` before the first read.
    known: Option<FileRead>,
    /// The format history: [`MIGRATIONS`], except in tests.
    migrations: &'static [Migration],
}

impl SettingsDocument {
    /// Default settings, before the file is read. Writes use `comments`.
    pub fn new(comments: FileComments) -> Self {
        Self {
            settings: Settings::default(),
            problems: Vec::new(),
            comments,
            known: None,
            migrations: MIGRATIONS,
        }
    }

    /// The settings in effect.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// What is wrong with the file, file problems first.
    pub fn problems(&self) -> &[SettingsProblem] {
        &self.problems
    }

    /// Whether changes are saved to the file: once it has been read, and only while it has no
    /// problem, so a file the app didn't fully understand is never overwritten.
    pub fn can_save(&self) -> bool {
        self.known.is_some() && !self.problems.iter().any(SettingsProblem::prevents_saving)
    }

    /// Takes in a read of the file. A read that returns what the file was last known to hold
    /// changes nothing, so the document's own writes are not read back as changes.
    pub fn read(&mut self, read: FileRead) -> ReadOutcome {
        if self.known.as_ref() == Some(&read) {
            return ReadOutcome::default();
        }
        let before = (self.settings, self.problems.clone());
        let mut upgraded = false;
        match &read {
            Ok(None) => {
                self.settings = Settings::default();
                self.problems.clear();
            }
            Ok(Some(text)) => {
                let parsed = parse_with(text, self.migrations);
                self.settings = parsed.settings;
                self.problems = parsed.problems;
                upgraded = parsed.upgraded;
            }
            Err(detail) => {
                // Keep the settings in effect: the file may only be unreadable for a moment. At
                // startup, these are the defaults.
                self.problems = vec![SettingsProblem::Unreadable {
                    detail: detail.clone(),
                }];
            }
        }
        let changed = before != (self.settings, self.problems.clone());
        self.known = Some(read);
        let write = if upgraded && self.can_save() {
            tracing::info!(
                version = self.migrations.len() + 1,
                "upgrading the settings file to the current format"
            );
            Some(self.pending_write())
        } else {
            None
        };
        ReadOutcome { changed, write }
    }

    /// Makes `settings` the settings in effect. Returns the write that saves them, or `None` when
    /// nothing changed or the file can't be saved now.
    pub fn set(&mut self, settings: Settings) -> Option<PendingWrite> {
        if settings == self.settings {
            return None;
        }
        self.settings = settings;
        self.can_save().then(|| self.pending_write())
    }

    /// Reports how a write returned by [`Self::read`] or [`Self::set`] ended. Returns whether the
    /// problems changed.
    ///
    /// A failed write keeps the settings in effect until the app quits, and is listed as a
    /// problem until a later write succeeds.
    pub fn write_finished(&mut self, write: PendingWrite, result: Result<(), String>) -> bool {
        let before = self.problems.clone();
        self.problems
            .retain(|problem| !matches!(problem, SettingsProblem::WriteFailed { .. }));
        if let Err(detail) = result {
            tracing::warn!(%detail, "cannot save the settings");
            self.problems.push(SettingsProblem::WriteFailed { detail });
            // The file still holds what it held before, unless another write followed; then a
            // read of the old contents is not mistaken for a change made outside the app.
            if self.known.as_ref() == Some(&Ok(Some(write.text))) {
                self.known = write.before;
            }
        }
        self.problems != before
    }

    fn pending_write(&mut self) -> PendingWrite {
        let text = to_toml_version(&self.settings, &self.comments, self.migrations);
        let before = self.known.replace(Ok(Some(text.clone())));
        PendingWrite { text, before }
    }
}

#[cfg(test)]
mod tests;
