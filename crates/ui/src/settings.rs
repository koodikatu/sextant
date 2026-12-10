//! The user's settings in the running app: loaded from the settings file, applied, edited in the
//! settings view, and saved back.
//!
//! [`watch`] reads the file off the UI thread at startup, then checks it every
//! [`POLL_INTERVAL`], so a change saved in a text editor takes effect without a restart.
//! [`update`] changes the settings from the app; the file is written in the background, one
//! write after another, so the last change always wins. What to write, and when not to, is
//! decided by [`SettingsDocument`]: a file with problems is never overwritten.
//!
//! Problems never stop the app. They are logged, shown as a warning in every window and at the
//! top of the settings view, and the settings they concern keep their defaults.

mod search;
mod view;

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::{App, AppContext as _, Global, SharedString, Task, Window, actions};
use sextant_store::settings::{
    FileComments, FileRead, PendingWrite, SETTINGS_FILE, SettingKey, SettingKind, Settings,
    SettingsDocument, SettingsProblem, ThemePreference,
};

pub use search::matches;
pub use view::SettingsView;

use crate::commands::{self, CommandSpec};
use crate::t;

/// How often [`watch`] checks the settings file for changes.
pub const POLL_INTERVAL: Duration = Duration::from_secs(1);

actions!(
    sextant,
    [
        /// Open the settings view, where every setting can be searched, changed and reset.
        OpenSettings,
        /// Open the settings file in the system's editor. If it doesn't exist yet, it is created
        /// first, listing every setting with its default value.
        OpenSettingsFile
    ]
);

/// The settings in effect and the problems with the file, as views read them. Replaced only when
/// one of them changes, so views can observe it.
#[derive(Default)]
pub(crate) struct ActiveSettings {
    settings: Settings,
    problems: Vec<SettingsProblem>,
    /// Whether the last change was a window saving the size it was resized to.
    by_layout: bool,
}

impl Global for ActiveSettings {}

/// The settings file and the work in progress on it.
struct SettingsState {
    document: SettingsDocument,
    /// The settings file, once [`watch`] is called.
    path: Option<PathBuf>,
    /// The last write started. The next one waits for it, so writes reach the file in order.
    writing: Option<Task<()>>,
    /// Writes started and not finished yet. Reads are ignored meanwhile: they could see the file
    /// before a write lands and take it for a change made outside the app.
    pending_writes: usize,
    /// Counts the writes started, so a read that began before one of them is ignored.
    writes_started: u64,
    _watcher: Option<Task<()>>,
    /// Saves the theme preference when it changes outside the settings: from the palette.
    _theme: Option<gpui_kit::Subscription>,
}

impl Global for SettingsState {}

/// Sets up the settings with their defaults and registers the commands. Called by
/// [`crate::init`]; the file is read once [`watch`] is called.
pub(crate) fn init(cx: &mut App) {
    let comments = file_comments(cx);
    cx.set_global(SettingsState {
        document: SettingsDocument::new(comments),
        path: None,
        writing: None,
        pending_writes: 0,
        writes_started: 0,
        _watcher: None,
        _theme: None,
    });
    cx.set_global(ActiveSettings::default());
    // The palette's theme commands and the theme setting are one preference: a command saves the
    // setting, and a changed setting sets the preference (see `publish`).
    let theme = crate::theme::observe_preference(cx, |preference, cx| {
        update(cx, |settings| settings.theme = preference)
    });
    cx.global_mut::<SettingsState>()._theme = Some(theme);
    cx.on_action(|_: &OpenSettingsFile, cx| open_settings_file(cx));
    commands::register(
        cx,
        [
            CommandSpec::new(OpenSettings, |cx| t!(cx, "command-open-settings"))
                .context(crate::workspace::KEY_CONTEXT)
                .default_keys(&["secondary-,"]),
            CommandSpec::new(OpenSettingsFile, |cx| t!(cx, "command-open-settings-file")),
        ],
    );
}

/// The settings in effect: the defaults until the file is read.
pub fn get(cx: &App) -> Settings {
    cx.try_global::<ActiveSettings>()
        .map(|active| active.settings)
        .unwrap_or_default()
}

/// The problems with the settings file, in the order they were found.
pub fn problems(cx: &App) -> &[SettingsProblem] {
    cx.try_global::<ActiveSettings>()
        .map_or(&[], |active| &active.problems)
}

/// Whether changes are saved to the settings file now. False before the file is read, and while
/// the file has a problem.
pub fn can_save(cx: &App) -> bool {
    cx.try_global::<SettingsState>()
        .is_some_and(|state| state.document.can_save())
}

/// The settings file, once [`watch`] is called.
pub fn path(cx: &App) -> Option<&Path> {
    cx.try_global::<SettingsState>()
        .and_then(|state| state.path.as_deref())
}

/// Where the settings file lives on this machine: [`SETTINGS_FILE`] in the configuration
/// directory. `None` when the home directory is unknown.
pub fn default_path() -> Option<PathBuf> {
    sextant_store::fs::default_config_dir().map(|dir| dir.join(SETTINGS_FILE))
}

/// Changes the settings with `change`, applies them and saves them in the background. Does
/// nothing before [`crate::init`].
pub fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    update_from(cx, false, change);
}

/// Saves the panel sizes a window was resized to, like [`update`]. Other windows keep their own
/// sizes: only changes made in the settings view or the file resize every window.
pub fn remember_layout(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    update_from(cx, true, change);
}

/// Whether the last change of the settings was a window saving its panel sizes.
pub fn changed_by_layout(cx: &App) -> bool {
    cx.try_global::<ActiveSettings>()
        .is_some_and(|active| active.by_layout)
}

fn update_from(cx: &mut App, by_layout: bool, change: impl FnOnce(&mut Settings)) {
    let Some(state) = cx.try_global::<SettingsState>() else {
        return;
    };
    let mut settings = *state.document.settings();
    change(&mut settings);
    let write = cx.global_mut::<SettingsState>().document.set(settings);
    publish(by_layout, cx);
    if let Some(write) = write {
        start_write(write, cx);
    }
}

/// Starts using the settings file at `path`: reads it now, then every [`POLL_INTERVAL`], and
/// applies it whenever it changed. Call once, after [`crate::init`].
///
/// The returned task finishes once the file has been read the first time; open windows after
/// it, so they start with the user's theme and layout.
pub fn watch(path: PathBuf, cx: &mut App) -> Task<()> {
    let watched = path.clone();
    let watcher = cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(POLL_INTERVAL).await;
            read_and_apply(watched.clone(), cx).await;
        }
    });
    let state = cx.global_mut::<SettingsState>();
    state.path = Some(path.clone());
    state._watcher = Some(watcher);
    cx.spawn(async move |cx| read_and_apply(path, cx).await)
}

/// Reads the settings file off the UI thread and takes in what it holds.
async fn read_and_apply(path: PathBuf, cx: &mut gpui_kit::AsyncApp) {
    let started = cx.update(|cx| {
        cx.try_global::<SettingsState>()
            .map(|state| state.writes_started)
    });
    let read: FileRead = cx
        .background_spawn(async move {
            sextant_store::fs::read_optional(&path).map_err(|err| err.to_string())
        })
        .await;
    cx.update(|cx| on_read(read, started, cx));
}

/// Takes in a read of the settings file that started when `writes_started` writes had started.
fn on_read(read: FileRead, writes_started: Option<u64>, cx: &mut App) {
    let Some(state) = cx.try_global::<SettingsState>() else {
        return;
    };
    if state.pending_writes > 0 || Some(state.writes_started) != writes_started {
        return;
    }
    let outcome = cx.global_mut::<SettingsState>().document.read(read);
    if outcome.changed {
        tracing::info!("settings file loaded");
        publish(false, cx);
    }
    if let Some(write) = outcome.write {
        start_write(write, cx);
    }
}

/// Writes `write` to the settings file once the writes before it are done.
fn start_write(write: PendingWrite, cx: &mut App) {
    let Some(path) = path(cx).map(Path::to_path_buf) else {
        return;
    };
    let state = cx.global_mut::<SettingsState>();
    let previous = state.writing.take();
    state.pending_writes += 1;
    state.writes_started += 1;
    let task = cx.spawn(async move |cx| {
        if let Some(previous) = previous {
            previous.await;
        }
        let text = write.text().to_owned();
        let result = cx
            .background_spawn(async move {
                sextant_store::fs::write_atomic(&path, text.as_bytes())
                    .map_err(|err| err.to_string())
            })
            .await;
        cx.update(|cx| {
            let state = cx.global_mut::<SettingsState>();
            state.pending_writes = state.pending_writes.saturating_sub(1);
            if state.document.write_finished(write, result) {
                publish(false, cx);
            }
        });
    });
    cx.global_mut::<SettingsState>().writing = Some(task);
}

/// Makes the document's settings and problems the active ones, and applies what changed.
/// `by_layout` says whether the change is a window saving its panel sizes.
fn publish(by_layout: bool, cx: &mut App) {
    let document = &cx.global::<SettingsState>().document;
    let settings = *document.settings();
    let problems = document.problems().to_vec();
    let active = cx.global::<ActiveSettings>();
    let settings_changed = active.settings != settings;
    let problems_changed = active.problems != problems;
    if !settings_changed && !problems_changed {
        return;
    }
    if problems_changed {
        for problem in &problems {
            tracing::warn!(?problem, "settings problem");
        }
    }
    let theme_changed = active.settings.theme != settings.theme;
    cx.set_global(ActiveSettings {
        settings,
        problems,
        by_layout,
    });
    // Deferred: this can run while a window is being updated, which can't be updated again.
    cx.defer(move |cx| {
        let theme = get(cx).theme;
        if theme_changed && crate::theme::preference(cx) != theme {
            crate::theme::set_preference(theme, cx);
        }
        if problems_changed {
            for window in cx.windows() {
                window
                    .update(cx, |_, window, cx| show_problems(window, cx))
                    .ok();
            }
        }
    });
}

/// Marks the warning notification, so a newer one replaces it.
struct SettingsWarning;

/// Shows the problems with the settings file in `window` as one warning, or removes the warning
/// when there are none.
pub fn show_problems(window: &mut Window, cx: &mut App) {
    window.remove_notification::<SettingsWarning>(cx);
    let lines = problem_lines(cx);
    if lines.is_empty() {
        return;
    }
    let title = t!(cx, "settings-problems-title", file = SETTINGS_FILE);
    let note = Notification::new()
        .with_type(NotificationType::Warning)
        .id::<SettingsWarning>();
    window.push_notification(
        crate::keymap::notice(note, title, "settings-problems", lines),
        cx,
    );
}

/// The problems described for the user, one line each, followed by a line saying that changes
/// aren't saved when that is the case. Empty when there are no problems.
pub fn problem_lines(cx: &App) -> Vec<SharedString> {
    let problems = problems(cx);
    let mut lines: Vec<SharedString> = problems
        .iter()
        .map(|problem| problem_message(problem, cx))
        .collect();
    if problems.iter().any(SettingsProblem::prevents_saving) {
        lines.push(t!(cx, "settings-not-saved", file = SETTINGS_FILE));
    }
    lines
}

/// `problem` described for the user, in their language.
pub fn problem_message(problem: &SettingsProblem, cx: &App) -> SharedString {
    let file = SETTINGS_FILE;
    let app = sextant_core::APP_NAME;
    match problem {
        SettingsProblem::Unreadable { detail } => t!(
            cx,
            "settings-problem-unreadable",
            file = file,
            detail = detail.as_str()
        ),
        SettingsProblem::Syntax {
            line: Some(line),
            detail,
        } => t!(
            cx,
            "settings-problem-syntax-line",
            file = file,
            line = *line,
            detail = detail.as_str()
        ),
        SettingsProblem::Syntax { line: None, detail } => t!(
            cx,
            "settings-problem-syntax",
            file = file,
            detail = detail.as_str()
        ),
        SettingsProblem::MissingVersion => t!(
            cx,
            "settings-problem-missing-version",
            file = file,
            version = sextant_store::settings::FORMAT_VERSION
        ),
        SettingsProblem::UnknownVersion { found } => t!(
            cx,
            "settings-problem-unknown-version",
            file = file,
            app = app,
            version = *found
        ),
        SettingsProblem::NewerVersion { found } => t!(
            cx,
            "settings-problem-newer-version",
            file = file,
            app = app,
            version = *found
        ),
        SettingsProblem::MigrationFailed { from, detail } => t!(
            cx,
            "settings-problem-migration-failed",
            file = file,
            version = *from,
            detail = detail.as_str()
        ),
        SettingsProblem::NotASection { key } => {
            t!(cx, "settings-problem-not-a-section", key = key.as_str())
        }
        SettingsProblem::UnknownSetting { key } => {
            t!(cx, "settings-problem-unknown-setting", key = key.as_str())
        }
        SettingsProblem::InvalidValue { key } => {
            let path = key.path();
            let default = Settings::default().get(*key).to_toml();
            match key.kind() {
                SettingKind::Theme => t!(
                    cx,
                    "settings-problem-invalid-theme",
                    key = path,
                    default = default
                ),
                SettingKind::Number(range) => t!(
                    cx,
                    "settings-problem-invalid-number",
                    key = path,
                    min = *range.start(),
                    max = *range.end(),
                    default = default
                ),
                SettingKind::Switch => t!(
                    cx,
                    "settings-problem-invalid-switch",
                    key = path,
                    default = default
                ),
            }
        }
        SettingsProblem::WriteFailed { detail } => {
            t!(
                cx,
                "settings-problem-write-failed",
                detail = detail.as_str()
            )
        }
    }
}

/// The name of a theme choice in the interface.
pub fn theme_label(choice: ThemePreference, cx: &App) -> SharedString {
    match choice {
        ThemePreference::System => t!(cx, "settings-theme-system"),
        ThemePreference::Light => t!(cx, "settings-theme-light"),
        ThemePreference::Dark => t!(cx, "settings-theme-dark"),
    }
}

/// The name of a setting in the interface.
pub fn label(key: SettingKey, cx: &App) -> SharedString {
    match key {
        SettingKey::Theme => t!(cx, "setting-theme"),
        SettingKey::EditorFontSize => t!(cx, "setting-editor-font-size"),
        SettingKey::FetchSize => t!(cx, "setting-fetch-size"),
        SettingKey::FetchLimit => t!(cx, "setting-fetch-limit"),
        SettingKey::ConfirmDestructiveStatements => t!(cx, "setting-confirm-destructive"),
        SettingKey::HistoryMaxEntries => t!(cx, "setting-history-max-entries"),
        SettingKey::HistoryMaxAgeDays => t!(cx, "setting-history-max-age"),
        SettingKey::SidebarWidth => t!(cx, "setting-sidebar-width"),
        SettingKey::ResultsHeight => t!(cx, "setting-results-height"),
        SettingKey::AssistantAccess => t!(cx, "setting-assistant-access"),
    }
}

/// What a setting does, in one or two sentences.
pub fn description(key: SettingKey, cx: &App) -> SharedString {
    match key {
        SettingKey::Theme => t!(cx, "setting-theme-description"),
        SettingKey::EditorFontSize => t!(cx, "setting-editor-font-size-description"),
        SettingKey::FetchSize => t!(cx, "setting-fetch-size-description"),
        SettingKey::FetchLimit => t!(cx, "setting-fetch-limit-description"),
        SettingKey::ConfirmDestructiveStatements => {
            t!(cx, "setting-confirm-destructive-description")
        }
        SettingKey::HistoryMaxEntries => t!(cx, "setting-history-max-entries-description"),
        SettingKey::HistoryMaxAgeDays => t!(cx, "setting-history-max-age-description"),
        SettingKey::SidebarWidth => t!(cx, "setting-sidebar-width-description"),
        SettingKey::ResultsHeight => t!(cx, "setting-results-height-description"),
        SettingKey::AssistantAccess => t!(cx, "setting-assistant-access-description"),
    }
}

/// More words a setting is found by, separated by spaces.
pub fn keywords(key: SettingKey, cx: &App) -> SharedString {
    match key {
        SettingKey::Theme => t!(cx, "setting-theme-keywords"),
        SettingKey::EditorFontSize => t!(cx, "setting-editor-font-size-keywords"),
        SettingKey::FetchSize => t!(cx, "setting-fetch-size-keywords"),
        SettingKey::FetchLimit => t!(cx, "setting-fetch-limit-keywords"),
        SettingKey::ConfirmDestructiveStatements => {
            t!(cx, "setting-confirm-destructive-keywords")
        }
        SettingKey::HistoryMaxEntries => t!(cx, "setting-history-max-entries-keywords"),
        SettingKey::HistoryMaxAgeDays => t!(cx, "setting-history-max-age-keywords"),
        SettingKey::SidebarWidth => t!(cx, "setting-sidebar-width-keywords"),
        SettingKey::ResultsHeight => t!(cx, "setting-results-height-keywords"),
        SettingKey::AssistantAccess => t!(cx, "setting-assistant-access-keywords"),
    }
}

/// The comments of the settings file: a header, and each setting's name and description.
fn file_comments(cx: &App) -> FileComments {
    let header = t!(cx, "settings-file-header", app = sextant_core::APP_NAME);
    SettingKey::ALL
        .into_iter()
        .fold(FileComments::new(header.as_ref()), |comments, key| {
            let comment = format!("{}: {}", label(key, cx), description(key, cx));
            comments.setting(key, comment)
        })
}

/// Opens the settings file with the system, creating it first if it is missing.
fn open_settings_file(cx: &mut App) {
    let Some(path) = path(cx).map(Path::to_path_buf) else {
        return;
    };
    let text = sextant_store::settings::to_toml(&get(cx), &file_comments(cx));
    cx.spawn(async move |cx| {
        let target = path.clone();
        let created = cx
            .background_spawn(async move { crate::keymap::create_if_missing(&target, &text) })
            .await;
        cx.update(|cx| match created {
            Ok(()) => cx.open_with_system(&path),
            Err(detail) => {
                tracing::warn!(%detail, "cannot create the settings file");
                let title = t!(cx, "settings-create-failed-title", file = SETTINGS_FILE);
                let message = t!(cx, "settings-create-failed", detail = detail);
                for window in cx.windows() {
                    let note = Notification::new().with_type(NotificationType::Error);
                    let note = crate::keymap::notice(
                        note,
                        title.clone(),
                        "settings-create-failed",
                        vec![message.clone()],
                    );
                    window
                        .update(cx, |_, window, cx| window.push_notification(note, cx))
                        .ok();
                }
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests;
