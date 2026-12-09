//! Key bindings: every command's default shortcuts, with the user's keymap file merged over them.
//!
//! The defaults come from the [command registry](crate::commands). The user's keymap file
//! ([`sextant_store::keymap`]) replaces the shortcuts of the actions it names; every other
//! action keeps its defaults. [`watch`] reads the file off the UI thread and checks it again
//! every [`POLL_INTERVAL`], so a saved change takes effect without a restart.
//!
//! The keyboard shortcuts view ([`ShortcutsView`]) changes the file through [`change`]: the file
//! is read again, the one entry changed with [`sextant_store::keymap::edit`], and written back
//! atomically, so edits made by hand are kept and the file stays the source of truth.
//!
//! Problems never stop the app. An entry that names no action, a key combination that doesn't
//! parse, or two actions sharing a shortcut are listed as [`KeymapProblem`]s, logged and shown as
//! a warning in every window; the rest of the file still applies. A file that isn't valid TOML
//! leaves the shortcuts in effect as they were.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::component::{WindowExt as _, v_flex};
use gpui_kit::{
    App, AppContext as _, Global, InteractiveElement as _, IntoElement as _, KeyBinding,
    KeyBindingContextPredicate, Keystroke, OperatingSystem, ParentElement as _, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, TestSupportExt as _, Window, actions, div,
};
use sextant_store::keymap::{
    BindingChange, KEYMAP_FILE, KeymapEditError, KeymapFile, KeymapFileProblem,
};

use crate::commands::{self, CommandSpec};
use crate::t;
use crate::theme::scale;

mod editor;
mod view;

pub use editor::{
    MAX_STROKES, RecordMode, Recording, ShortcutRow, conflicting_with, keys_match, keystroke_keys,
    new_problems, rows,
};
pub use view::{
    AddShortcut, ChangeShortcut, FocusShortcutSearch, KEY_CONTEXT as SHORTCUTS_KEY_CONTEXT,
    RemoveShortcuts, ResetShortcuts, SelectNextShortcut, SelectPreviousShortcut, ShortcutsView,
};

/// How often [`watch`] checks the keymap file for changes.
pub const POLL_INTERVAL: Duration = Duration::from_secs(1);

actions!(
    sextant,
    [
        /// Open the keymap file in the system's editor. If it doesn't exist yet, it is created
        /// first, listing every action with its default shortcuts.
        OpenKeymapFile,
        /// Open the keyboard shortcuts view, where every command's shortcuts can be searched,
        /// changed, removed and reset.
        OpenKeyboardShortcuts
    ]
);

/// Something wrong with the keymap. The rest of the keymap still applies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeymapProblem {
    /// The file exists but couldn't be read. The shortcuts in effect stay as they were.
    Unreadable {
        /// The error, as the operating system describes it.
        detail: String,
    },
    /// The file isn't valid TOML. The shortcuts in effect stay as they were.
    Syntax {
        /// The line of the error, counted from 1, when known.
        line: Option<usize>,
        /// The error, as the TOML parser describes it.
        detail: String,
    },
    /// A top-level key other than `[bindings]`.
    UnknownKey(String),
    /// `bindings` isn't a table.
    BindingsNotATable,
    /// An action's value is neither a key combination nor a list of them.
    InvalidValue {
        /// The action's name, as written in the file.
        action: String,
    },
    /// The file names an action that doesn't exist.
    UnknownAction {
        /// The action's name, as written in the file.
        action: String,
    },
    /// A key combination that doesn't parse.
    InvalidKeys {
        /// The action it was meant for.
        action: String,
        /// The key combination, as written in the file.
        keys: String,
    },
    /// Two actions that apply in the same place share a shortcut: only one of them can run.
    Conflict {
        /// The shortcut, as written for the second action.
        keys: String,
        /// The action bound first.
        first: &'static str,
        /// The other action.
        second: &'static str,
    },
}

impl From<&KeymapFileProblem> for KeymapProblem {
    fn from(problem: &KeymapFileProblem) -> Self {
        match problem {
            KeymapFileProblem::UnknownKey(key) => Self::UnknownKey(key.clone()),
            KeymapFileProblem::BindingsNotATable => Self::BindingsNotATable,
            KeymapFileProblem::InvalidValue { action } => Self::InvalidValue {
                action: action.clone(),
            },
        }
    }
}

impl KeymapProblem {
    /// The problem described for the user, in their language.
    pub fn message(&self, cx: &App) -> SharedString {
        let label = |name: &str| {
            commands::find(cx, name)
                .map(|command| command.label(cx).to_string())
                .unwrap_or_else(|| name.to_owned())
        };
        match self {
            Self::Unreadable { detail } => t!(
                cx,
                "keymap-problem-unreadable",
                file = KEYMAP_FILE,
                detail = detail.as_str()
            ),
            Self::Syntax {
                line: Some(line),
                detail,
            } => t!(
                cx,
                "keymap-problem-syntax-line",
                file = KEYMAP_FILE,
                line = *line,
                detail = detail.as_str()
            ),
            Self::Syntax { line: None, detail } => t!(
                cx,
                "keymap-problem-syntax",
                file = KEYMAP_FILE,
                detail = detail.as_str()
            ),
            Self::UnknownKey(key) => t!(cx, "keymap-problem-unknown-key", key = key.as_str()),
            Self::BindingsNotATable => t!(cx, "keymap-problem-bindings-not-a-table"),
            Self::InvalidValue { action } => {
                t!(cx, "keymap-problem-invalid-value", action = action.as_str())
            }
            Self::UnknownAction { action } => {
                t!(
                    cx,
                    "keymap-problem-unknown-action",
                    action = action.as_str()
                )
            }
            Self::InvalidKeys { action, keys } => t!(
                cx,
                "keymap-problem-invalid-keys",
                action = action.as_str(),
                keys = keys.as_str()
            ),
            Self::Conflict {
                keys,
                first,
                second,
            } => t!(
                cx,
                "keymap-problem-conflict",
                keys = keys.as_str(),
                first = label(first),
                second = label(second)
            ),
        }
    }
}

/// One shortcut to bind: a key combination for a registered action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    action: &'static str,
    keys: String,
}

impl Binding {
    /// The action's name.
    pub fn action(&self) -> &'static str {
        self.action
    }

    /// The key combination, with keystrokes separated by single spaces.
    pub fn keys(&self) -> &str {
        &self.keys
    }
}

/// The shortcuts to bind, and the problems found while merging the user's keymap.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolution {
    bindings: Vec<Binding>,
    problems: Vec<KeymapProblem>,
}

impl Resolution {
    /// The shortcuts, defaults first in registry order, each action's in the order given.
    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }

    /// What was skipped or clashes.
    pub fn problems(&self) -> &[KeymapProblem] {
        &self.problems
    }
}

/// Merges the user's keymap over the commands' defaults and checks the result.
///
/// An action the user names gets exactly the shortcuts the user gave, replacing its defaults;
/// every other action keeps its defaults. Key combinations are parsed for `os`, which decides
/// what `secondary-` means.
pub fn resolve(
    commands: &[CommandSpec],
    user: Option<&KeymapFile>,
    os: OperatingSystem,
) -> Resolution {
    let mut resolution = Resolution::default();
    let entries = user.map_or(&[][..], KeymapFile::entries);
    for entry in entries {
        if !commands
            .iter()
            .any(|command| command.name() == entry.action())
        {
            resolution.problems.push(KeymapProblem::UnknownAction {
                action: entry.action().to_owned(),
            });
        }
    }

    // The parsed keystrokes of every binding so far, to find conflicts.
    let mut bound: Vec<(Vec<Keystroke>, &CommandSpec)> = Vec::new();
    for command in commands {
        let user_keys = entries
            .iter()
            .find(|entry| entry.action() == command.name());
        let keys: Vec<&str> = match user_keys {
            Some(entry) => entry.keys().iter().map(String::as_str).collect(),
            None => command.defaults().to_vec(),
        };
        for keys in keys {
            let Some(strokes) = parse_keys(keys, os) else {
                resolution.problems.push(KeymapProblem::InvalidKeys {
                    action: command.name().to_owned(),
                    keys: keys.to_owned(),
                });
                continue;
            };
            let mut duplicate = false;
            for (other_strokes, other) in &bound {
                if *other_strokes != strokes {
                    continue;
                }
                if other.name() == command.name() {
                    duplicate = true;
                } else if contexts_overlap(other.key_context(), command.key_context()) {
                    resolution.problems.push(KeymapProblem::Conflict {
                        keys: keys.trim().to_owned(),
                        first: other.name(),
                        second: command.name(),
                    });
                }
            }
            if duplicate {
                continue;
            }
            resolution.bindings.push(Binding {
                action: command.name(),
                keys: keys.split_whitespace().collect::<Vec<_>>().join(" "),
            });
            bound.push((strokes, command));
        }
    }
    resolution
}

/// The keystrokes of a key combination, or `None` when it is empty or a keystroke doesn't
/// parse.
fn parse_keys(keys: &str, os: OperatingSystem) -> Option<Vec<Keystroke>> {
    let strokes: Vec<Keystroke> = keys
        .split_whitespace()
        .map(|stroke| {
            Keystroke::parse_with_os(stroke, os)
                .ok()
                .filter(|keystroke| is_known_key(&keystroke.key))
        })
        .collect::<Option<_>>()?;
    (!strokes.is_empty()).then_some(strokes)
}

/// The names of keys that aren't a single character, as gpui reports them. gpui's parser takes
/// any word as a key name, so a misspelled one would parse and never fire.
const NAMED_KEYS: &[&str] = &[
    "escape",
    "enter",
    "tab",
    "backspace",
    "delete",
    "insert",
    "space",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
    "f13",
    "f14",
    "f15",
    "f16",
    "f17",
    "f18",
    "f19",
    "f20",
    "f21",
    "f22",
    "f23",
    "f24",
    "shift",
    "control",
    "alt",
    "platform",
    "function",
];

/// Whether `key`, as parsed by gpui, names a key that exists: one character, or a named key.
fn is_known_key(key: &str) -> bool {
    let mut chars = key.chars();
    let single = chars.next().is_some_and(|c| !c.is_whitespace()) && chars.next().is_none();
    single || NAMED_KEYS.contains(&key)
}

/// Whether shortcuts in these two key contexts can be pressed in the same place: when they are
/// the same context, or either applies everywhere. Different named contexts are treated as
/// separate, so a deeper context may deliberately reuse a key.
fn contexts_overlap(a: Option<&str>, b: Option<&str>) -> bool {
    a.is_none() || b.is_none() || a == b
}

/// The state of the keymap: the user's file and the problems in effect.
#[derive(Default)]
struct KeymapState {
    /// The user's keymap file, once [`watch`] is called.
    path: Option<PathBuf>,
    /// What the last read of the file returned, to skip reloading when nothing changed.
    last_read: Option<FileRead>,
    /// The last version of the file that parsed. A file that stops parsing keeps this one.
    user: Option<KeymapFile>,
    /// Problems with the file itself, found when it was last read.
    file_problems: Vec<KeymapProblem>,
    /// Every problem in effect: the file's, then those found merging it.
    problems: Vec<KeymapProblem>,
    /// The last change started. The next one waits for it, so changes reach the file in order.
    writing: Option<Task<()>>,
    /// Changes started and not finished yet. Reads are ignored meanwhile: they could see the
    /// file before a change lands and take it for an edit made outside the app.
    pending_writes: usize,
    /// Counts the changes started, so a read that began before one of them is ignored.
    writes_started: u64,
    _watcher: Option<Task<()>>,
}

impl Global for KeymapState {}

/// The result of reading the keymap file: its text, `None` when there is no file, or the error.
type FileRead = Result<Option<String>, String>;

/// Applies the default shortcuts. Called by [`crate::init`] once the built-in commands are
/// registered; commands registered later are bound as they are registered.
pub(crate) fn init(cx: &mut App) {
    cx.set_global(KeymapState::default());
    commands::register(
        cx,
        [
            CommandSpec::new(OpenKeymapFile, |cx| t!(cx, "command-open-keymap-file")),
            CommandSpec::new(OpenKeyboardShortcuts, |cx| {
                t!(cx, "command-open-keyboard-shortcuts")
            })
            .context(crate::workspace::KEY_CONTEXT)
            .default_keys(&["secondary-shift-k"]),
        ],
    );
    view::init(cx);
}

/// Merges the keymap again and applies it: after a command is registered or the file changed.
/// Does nothing before [`init`].
pub fn refresh(cx: &mut App) {
    let Some(state) = cx.try_global::<KeymapState>() else {
        return;
    };
    let resolution = resolve(
        commands::commands(cx),
        state.user.as_ref(),
        cx.platform_info().os,
    );
    let problems: Vec<KeymapProblem> = state
        .file_problems
        .iter()
        .chain(resolution.problems())
        .cloned()
        .collect();
    apply(resolution.bindings(), cx);

    let state = cx.global_mut::<KeymapState>();
    if state.problems == problems {
        return;
    }
    state.problems = problems;
    for problem in &state.problems {
        tracing::warn!(?problem, "keymap problem");
    }
    for window in cx.windows() {
        // A window that is being updated right now, or is closing, shows the problems the next
        // time the keymap changes.
        window
            .update(cx, |_, window, cx| show_problems(window, cx))
            .ok();
    }
}

/// Replaces Sextant's key bindings with `bindings`, keeping every other binding (those of
/// gpui-kit's components) as it is.
fn apply(bindings: &[Binding], cx: &mut App) {
    let keymap = cx.key_bindings();
    let mut all: Vec<KeyBinding> = keymap
        .borrow()
        .bindings()
        .filter(|binding| commands::find(cx, binding.action().name()).is_none())
        .cloned()
        .collect();
    for binding in bindings {
        let Some(command) = commands::find(cx, binding.action) else {
            continue;
        };
        let predicate = command
            .key_context()
            .and_then(|context| KeyBindingContextPredicate::parse(context).ok())
            .map(Rc::new);
        match KeyBinding::load(
            &binding.keys,
            command.action().boxed_clone(),
            predicate,
            false,
            None,
            cx,
        ) {
            Ok(key_binding) => all.push(key_binding),
            // `resolve` already parsed it, so this only happens if the parsers disagree.
            Err(err) => tracing::warn!(action = binding.action, %err, "cannot bind key"),
        }
    }
    cx.clear_key_bindings();
    cx.bind_keys(all);
}

/// The problems in effect, in the order they were found.
pub fn problems(cx: &App) -> &[KeymapProblem] {
    cx.try_global::<KeymapState>()
        .map_or(&[], |state| &state.problems)
}

/// The user's keymap file, once [`watch`] is called.
pub fn path(cx: &App) -> Option<&Path> {
    cx.try_global::<KeymapState>()
        .and_then(|state| state.path.as_deref())
}

/// Marks the warning notification, so a newer one replaces it.
struct KeymapWarning;

/// Shows the problems in effect in `window` as one warning, or removes the warning when there
/// are none.
pub fn show_problems(window: &mut Window, cx: &mut App) {
    window.remove_notification::<KeymapWarning>(cx);
    let problems = problems(cx);
    if problems.is_empty() {
        return;
    }
    let lines: Vec<SharedString> = problems.iter().map(|problem| problem.message(cx)).collect();
    let title = t!(cx, "keymap-problems-title", file = KEYMAP_FILE);
    let note = Notification::new()
        .with_type(NotificationType::Warning)
        .id::<KeymapWarning>();
    window.push_notification(notice(note, title, "keymap-problems", lines), cx);
}

/// `note` with `title` and one line of text per entry of `lines`. The lines sit in an element
/// with the id `id`, named after all of them for assistive technology. Stays until dismissed.
pub(crate) fn notice(
    note: Notification,
    title: SharedString,
    id: &'static str,
    lines: Vec<SharedString>,
) -> Notification {
    let label: SharedString = lines
        .iter()
        .map(SharedString::as_ref)
        .collect::<Vec<_>>()
        .join("\n")
        .into();
    note.title(title).autohide(false).content(move |_, _, _| {
        v_flex()
            .id(id)
            .role(Role::Group)
            .aria_label(label.clone())
            .test_support()
            .gap(scale::SPACE_XS)
            .text_sm()
            .children(lines.iter().map(|line| div().child(line.clone())))
            .into_any_element()
    })
}

/// Where the user's keymap file lives on this machine: [`KEYMAP_FILE`] in the configuration
/// directory. `None` when the home directory is unknown.
pub fn default_path() -> Option<PathBuf> {
    sextant_store::fs::default_config_dir().map(|dir| dir.join(KEYMAP_FILE))
}

/// Starts using the keymap file at `path`: reads it now, then every [`POLL_INTERVAL`] and
/// applies it whenever it changed. Also makes [`OpenKeymapFile`] available. Call once, after
/// [`crate::init`].
pub fn watch(path: PathBuf, cx: &mut App) {
    let watched = path.clone();
    let task = cx.spawn(async move |cx| {
        loop {
            let path = watched.clone();
            let started = cx.update(|cx| {
                cx.try_global::<KeymapState>()
                    .map(|state| state.writes_started)
            });
            let read = cx.background_spawn(async move { read_file(&path) }).await;
            cx.update(|cx| {
                let current = cx
                    .try_global::<KeymapState>()
                    .map(|state| (state.pending_writes, state.writes_started));
                // A read that raced a change made in the app may hold the file from before it.
                if current.is_some_and(|(pending, writes)| pending == 0 && Some(writes) == started)
                {
                    on_read(read, cx);
                }
            });
            cx.background_executor().timer(POLL_INTERVAL).await;
        }
    });
    let state = cx.default_global::<KeymapState>();
    state.path = Some(path);
    state._watcher = Some(task);
    cx.on_action(|_: &OpenKeymapFile, cx| open_keymap_file(cx));
}

/// Reads the keymap file. Blocking: call it off the UI thread.
fn read_file(path: &Path) -> FileRead {
    sextant_store::fs::read_optional(path).map_err(|err| err.to_string())
}

/// Takes in a new read of the keymap file, and applies it if it changed.
fn on_read(read: FileRead, cx: &mut App) {
    let state = cx.default_global::<KeymapState>();
    if state.last_read.as_ref() == Some(&read) {
        return;
    }
    state.last_read = Some(read.clone());
    match read {
        Ok(None) => {
            state.user = None;
            state.file_problems.clear();
        }
        Ok(Some(text)) => match KeymapFile::parse(&text) {
            Ok(file) => {
                state.file_problems = file.problems().iter().map(Into::into).collect();
                state.user = Some(file);
            }
            Err(err) => {
                state.file_problems = vec![KeymapProblem::Syntax {
                    line: err.line(),
                    detail: err.message().to_owned(),
                }];
            }
        },
        Err(detail) => state.file_problems = vec![KeymapProblem::Unreadable { detail }],
    }
    tracing::info!("keymap file loaded");
    refresh(cx);
}

/// The shortcuts in the user's keymap file for the action named `action`, or `None` when the
/// file doesn't name it and it has its defaults.
pub fn user_keys<'a>(cx: &'a App, action: &str) -> Option<&'a [String]> {
    cx.try_global::<KeymapState>()
        .and_then(|state| state.user.as_ref())
        .and_then(|file| file.get(action))
        .map(|entry| entry.keys())
}

/// The keymap file in effect: the last version that parsed, if any.
pub fn user_file(cx: &App) -> Option<&KeymapFile> {
    cx.try_global::<KeymapState>()
        .and_then(|state| state.user.as_ref())
}

/// The shortcuts of `command` in effect, as written: the user's, or its defaults.
pub fn keys_of(command: &CommandSpec, cx: &App) -> Vec<String> {
    match user_keys(cx, command.name()) {
        Some(keys) => keys.to_vec(),
        None => command.defaults().iter().map(|k| (*k).to_owned()).collect(),
    }
}

/// Makes `change` to the shortcuts of the action named `action`, saves it in the keymap file and
/// applies it at once.
///
/// The file is read again off the UI thread, so an edit made by hand since it was last read is
/// kept, then changed with [`sextant_store::keymap::edit`] and written atomically. A file that
/// doesn't exist yet is created from [`template`]. Changes are written one after another, in
/// the order they were made. A file that can't be changed (it doesn't parse, say) is left as it
/// is, and the error is shown in every window. Before [`watch`], the change only applies until
/// the app quits.
pub fn change(action: &'static str, change: BindingChange, cx: &mut App) {
    let Some(state) = cx.try_global::<KeymapState>() else {
        return;
    };
    let Some(path) = state.path.clone() else {
        let user = state.user.clone().unwrap_or_default();
        cx.global_mut::<KeymapState>().user = Some(user.with_change(action, &change));
        refresh(cx);
        return;
    };
    let template = template(cx);
    let state = cx.global_mut::<KeymapState>();
    let previous = state.writing.take();
    state.pending_writes += 1;
    state.writes_started += 1;
    let task = cx.spawn(async move |cx| {
        if let Some(previous) = previous {
            previous.await;
        }
        let result = cx
            .background_spawn(async move { edit_file(&path, &template, action, &change) })
            .await;
        cx.update(|cx| {
            let state = cx.global_mut::<KeymapState>();
            state.pending_writes = state.pending_writes.saturating_sub(1);
            match result {
                Ok(text) => on_read(Ok(Some(text)), cx),
                Err(err) => show_change_failed(&err, cx),
            }
        });
    });
    cx.global_mut::<KeymapState>().writing = Some(task);
}

/// Why a change couldn't be saved in the keymap file.
#[derive(Debug)]
enum ChangeError {
    /// Reading or writing the file failed; the operating system's message.
    Io(String),
    /// The file's contents can't be changed safely.
    Edit(KeymapEditError),
}

/// Reads the keymap file, or `template` when there is none, makes `change` to `action` and writes
/// the result atomically. Returns the new text. Blocking: call it off the UI thread.
fn edit_file(
    path: &Path,
    template: &str,
    action: &str,
    change: &BindingChange,
) -> Result<String, ChangeError> {
    let current = sextant_store::fs::read_optional(path)
        .map_err(|err| ChangeError::Io(err.to_string()))?
        .unwrap_or_else(|| template.to_owned());
    let text = sextant_store::keymap::edit(&current, action, change).map_err(ChangeError::Edit)?;
    sextant_store::fs::write_atomic(path, text.as_bytes())
        .map_err(|err| ChangeError::Io(err.to_string()))?;
    Ok(text)
}

/// Shows in every window that a change couldn't be saved, and why.
fn show_change_failed(err: &ChangeError, cx: &mut App) {
    tracing::warn!(?err, "cannot change the keymap file");
    let message = match err {
        ChangeError::Io(detail) => t!(cx, "keymap-change-failed-io", detail = detail.as_str()),
        ChangeError::Edit(KeymapEditError::Syntax(syntax)) => match syntax.line() {
            Some(line) => t!(
                cx,
                "keymap-change-failed-syntax-line",
                file = KEYMAP_FILE,
                line = line,
                detail = syntax.message()
            ),
            None => t!(
                cx,
                "keymap-change-failed-syntax",
                file = KEYMAP_FILE,
                detail = syntax.message()
            ),
        },
        ChangeError::Edit(KeymapEditError::BindingsNotATable) => {
            t!(cx, "keymap-change-failed-bindings", file = KEYMAP_FILE)
        }
    };
    let title = t!(cx, "keymap-change-failed-title", file = KEYMAP_FILE);
    for window in cx.windows() {
        let note = Notification::new()
            .with_type(NotificationType::Error)
            .id::<ChangeFailed>();
        let note = notice(
            note,
            title.clone(),
            "keymap-change-failed",
            vec![message.clone()],
        );
        window
            .update(cx, |_, window, cx| window.push_notification(note, cx))
            .ok();
    }
}

/// Marks the error notification of a failed change, so a newer one replaces it.
struct ChangeFailed;

/// Opens the keymap file with the system, creating it from [`template`] first if it is missing.
fn open_keymap_file(cx: &mut App) {
    let Some(path) = path(cx).map(Path::to_path_buf) else {
        return;
    };
    let template = template(cx);
    cx.spawn(async move |cx| {
        let target = path.clone();
        let created = cx
            .background_spawn(async move { create_if_missing(&target, &template) })
            .await;
        cx.update(|cx| match created {
            Ok(()) => cx.open_with_system(&path),
            Err(detail) => {
                tracing::warn!(%detail, "cannot create the keymap file");
                let title = t!(cx, "keymap-create-failed-title", file = KEYMAP_FILE);
                let message = t!(cx, "keymap-create-failed", detail = detail);
                for window in cx.windows() {
                    let note = Notification::new().with_type(NotificationType::Error);
                    let note = notice(
                        note,
                        title.clone(),
                        "keymap-create-failed",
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

/// Writes `contents` to `path` unless a file is already there. Blocking.
pub(crate) fn create_if_missing(path: &Path, contents: &str) -> Result<(), String> {
    if path.exists() {
        return Ok(());
    }
    sextant_store::fs::write_atomic(path, contents.as_bytes()).map_err(|err| err.to_string())
}

/// The text of a new keymap file: how it works, then every command with its default shortcuts,
/// commented out so the file changes nothing until the user edits it.
pub fn template(cx: &App) -> String {
    let mut text = String::new();
    for line in t!(cx, "keymap-file-header", app = sextant_core::APP_NAME).lines() {
        text.push_str(&comment(line));
    }
    text.push('\n');
    text.push_str("[bindings]\n");
    for command in commands::commands(cx) {
        let keys = command
            .defaults()
            .iter()
            .map(|keys| format!("{keys:?}"))
            .collect::<Vec<_>>();
        let value = match keys.as_slice() {
            [single] => single.clone(),
            _ => format!("[{}]", keys.join(", ")),
        };
        text.push_str(&format!(
            "# {:?} = {value}  # {}\n",
            command.name(),
            command.label(cx)
        ));
    }
    text
}

/// `line` as a TOML comment.
fn comment(line: &str) -> String {
    if line.trim().is_empty() {
        "#\n".to_owned()
    } else {
        format!("# {line}\n")
    }
}

#[cfg(test)]
mod tests;
