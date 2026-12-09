//! The SQL editor: a tab that edits one SQL script, with PostgreSQL syntax highlighting, and
//! opens and saves `.sql` files.
//!
//! Editing itself is gpui-kit's code editor (ADR 0005): multiple cursors, find and replace,
//! undo and redo. [`init`] registers its editing actions as Sextant commands, so they are in the
//! command palette and the keymap file like every other action. Highlighting comes from
//! PostgreSQL's lexical rules ([`highlight`], ADR 0015).
//!
//! A [`SqlEditor`] knows whether its text differs from what was last opened or saved, and the
//! workspace shows that on its tab and asks before closing it. Files are read and written off
//! the UI thread.
//!
//! An editor works on one saved connection, which a new editor takes from the active tab.
//! Completion suggests key words, schemas, tables, columns and functions from that
//! connection's schema ([`completion`]).

mod comment;
pub mod completion;
mod highlight;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use gpui_kit::base::input::language_config::LanguageConfig;
use gpui_kit::base::input::{
    AddCursorAbove, AddCursorBelow, AutoClosingPair, BracketPair, Copy, Cut, EditorState, Enter,
    Indent, IndentInline, InputEvent, Outdent, Paste, Redo, Replace, Rope, Search, SelectAll,
    ShowCompletions, SyntaxContext, Undo, set_language_config,
};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::Editor;
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, Global, PathPromptOptions,
    Pixels, SharedString, Subscription, Task, Window, actions, div, prelude::*, px,
};
use sextant_core::connection::ProfileId;
use sextant_store::script::{self, Encoding, ReadError, Script};

pub use highlight::{Highlight, LANGUAGE, SqlHighlighter};

use crate::commands::{self, CommandSpec};
use crate::settings;
use crate::theme::scale;
use crate::workspace::{self, TabItem, Workspace};

/// The key context of a SQL editor. Its bindings apply while focus is in the editor.
pub const KEY_CONTEXT: &str = "SqlEditor";

/// The key context of every text field, the SQL editor's included: gpui-kit's editing actions
/// apply there.
pub const INPUT_KEY_CONTEXT: &str = "Input";

/// The file name extension of SQL scripts.
pub const EXTENSION: &str = "sql";

actions!(
    sql_editor,
    [
        /// Open a new, empty SQL editor.
        NewSqlEditor,
        /// Open SQL files in editors, choosing them in the system's file dialog.
        OpenSqlFile,
        /// Save the editor's script to its file, asking where for a new script.
        Save,
        /// Save the editor's script to a new file, asking where.
        SaveAs,
        /// Comment out the lines the selections touch, or uncomment them when they all are
        /// comments.
        ToggleComment,
        /// Load the schema that autocompletion suggests from again, from the editor's
        /// connection.
        RefreshCompletions,
    ]
);

/// Registers the editor's commands and the SQL language's editing rules. Called by
/// [`crate::init`].
pub(crate) fn init(cx: &mut App) {
    // Brackets close themselves. Quotes don't: without knowing whether the caret is in a
    // comment, closing them would get in the way of writing "don't" there.
    set_language_config(
        LANGUAGE,
        LanguageConfig::default()
            .brackets([BracketPair::new("(", ")"), BracketPair::new("[", "]")])
            .auto_closing_pairs([
                AutoClosingPair::new("(", ")")
                    .not_in([SyntaxContext::String, SyntaxContext::Comment]),
                AutoClosingPair::new("[", "]")
                    .not_in([SyntaxContext::String, SyntaxContext::Comment]),
            ]),
        cx,
    );
    let workspace = |spec: CommandSpec| spec.context(workspace::KEY_CONTEXT);
    let editor = |spec: CommandSpec| spec.context(KEY_CONTEXT);
    let input = |spec: CommandSpec| spec.context(INPUT_KEY_CONTEXT);
    commands::register(
        cx,
        [
            workspace(CommandSpec::new(NewSqlEditor, |cx| {
                crate::t!(cx, "command-new-sql-editor")
            }))
            .default_keys(&["secondary-n"]),
            workspace(CommandSpec::new(OpenSqlFile, |cx| {
                crate::t!(cx, "command-open-sql-file")
            }))
            .default_keys(&["secondary-o"]),
            editor(CommandSpec::new(Save, |cx| crate::t!(cx, "command-save")))
                .default_keys(&["secondary-s"]),
            editor(CommandSpec::new(SaveAs, |cx| {
                crate::t!(cx, "command-save-as")
            }))
            .default_keys(&["secondary-shift-s"]),
            editor(CommandSpec::new(ToggleComment, |cx| {
                crate::t!(cx, "command-toggle-comment")
            }))
            .default_keys(&["secondary-/"]),
            editor(CommandSpec::new(ShowCompletions, |cx| {
                crate::t!(cx, "command-show-completions")
            }))
            .default_keys(&["ctrl-space"]),
            editor(CommandSpec::new(RefreshCompletions, |cx| {
                crate::t!(cx, "command-refresh-completions")
            }))
            .default_keys(&["f5"]),
            // gpui-kit's editing actions. Registering them puts them in the palette and lets the
            // keymap file rebind them; these defaults replace gpui-kit's own.
            input(CommandSpec::new(Undo, |cx| crate::t!(cx, "command-undo")))
                .default_keys(&["secondary-z"]),
            input(CommandSpec::new(Redo, |cx| crate::t!(cx, "command-redo")))
                .default_keys(&["secondary-shift-z", "secondary-y"]),
            input(CommandSpec::new(Cut, |cx| crate::t!(cx, "command-cut")))
                .default_keys(&["secondary-x"]),
            // Copy also copies text selected outside text fields, so it applies everywhere.
            CommandSpec::new(Copy, |cx| crate::t!(cx, "command-copy"))
                .default_keys(&["secondary-c"]),
            input(CommandSpec::new(Paste, |cx| crate::t!(cx, "command-paste")))
                .default_keys(&["secondary-v"]),
            input(CommandSpec::new(SelectAll, |cx| {
                crate::t!(cx, "command-select-all")
            }))
            .default_keys(&["secondary-a"]),
            input(CommandSpec::new(Search, |cx| crate::t!(cx, "command-find")))
                .default_keys(&["secondary-f"]),
            input(CommandSpec::new(Replace, |cx| {
                crate::t!(cx, "command-replace")
            }))
            .default_keys(&["secondary-alt-f"]),
            input(CommandSpec::new(AddCursorAbove, |cx| {
                crate::t!(cx, "command-add-cursor-above")
            }))
            .default_keys(&["secondary-alt-up", "shift-alt-up"]),
            input(CommandSpec::new(AddCursorBelow, |cx| {
                crate::t!(cx, "command-add-cursor-below")
            }))
            .default_keys(&["secondary-alt-down", "shift-alt-down"]),
            input(CommandSpec::new(Indent, |cx| {
                crate::t!(cx, "command-indent")
            }))
            .default_keys(&["secondary-]"]),
            input(CommandSpec::new(Outdent, |cx| {
                crate::t!(cx, "command-outdent")
            }))
            .default_keys(&["secondary-["]),
        ],
    );
    completion::init(cx);
}

/// How many untitled editors have been opened, to number the next one.
#[derive(Default)]
struct UntitledCount(usize);

impl Global for UntitledCount {}

/// The directory a script was last opened from or saved to, where the file dialogs start.
struct LastDirectory(PathBuf);

impl Global for LastDirectory {}

/// Where the file dialogs start: the directory of the last script opened or saved, or the home
/// directory.
fn start_directory(cx: &App) -> PathBuf {
    cx.try_global::<LastDirectory>()
        .map(|last| last.0.clone())
        .or_else(std::env::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn remember_directory(path: &Path, cx: &mut App) {
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        cx.set_global(LastDirectory(dir.to_path_buf()));
    }
}

/// Serializes the editor's writes to its file: a save that a newer one overtakes is skipped, so
/// the file never ends up with older text than the editor saved last.
#[derive(Default)]
struct Saves {
    latest: AtomicU64,
    lock: Mutex<()>,
}

/// One SQL script being edited.
pub struct SqlEditor {
    editor: Entity<EditorState>,
    /// The file the script is saved in, or `None` until it is first saved.
    file: Option<PathBuf>,
    /// The number in an untitled editor's name.
    untitled: usize,
    encoding: Encoding,
    /// The text as last opened or saved.
    saved: Rope,
    dirty: bool,
    saves: Arc<Saves>,
    /// The size of the text, from the `editor.font_size` setting.
    font_size: Pixels,
    /// The saved connection the script works on.
    connection: Option<ProfileId>,
    /// The same, for the completion provider, which can't read the editor while it updates.
    completion_connection: Rc<RefCell<Option<ProfileId>>>,
    _changes: Subscription,
    _settings: Subscription,
}

impl SqlEditor {
    /// A new, empty, untitled editor.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let count = cx.default_global::<UntitledCount>();
        count.0 += 1;
        let untitled = count.0;
        Self::build(None, untitled, Script::default(), window, cx)
    }

    /// An editor for `script`, read from `file`.
    pub fn for_file(
        file: PathBuf,
        script: Script,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(Some(file), 0, script, window, cx)
    }

    fn build(
        file: Option<PathBuf>,
        untitled: usize,
        script: Script,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let encoding = script.encoding();
        let text = script.into_text();
        let completion_connection = Rc::new(RefCell::new(None));
        let provider = completion::SqlCompletions::new(completion_connection.clone());
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx).language(LANGUAGE);
            state.set_highlighter_factory(Rc::new(|_| Some(Box::new(SqlHighlighter::new()))), cx);
            let lsp = state.lsp_mut();
            lsp.completion_provider = Some(Rc::new(provider));
            lsp.set_completion_highlighter(Rc::new(completion::matched_ranges));
            lsp.completion_menu.max_width = scale::SIZE_COMPLETION_MENU;
            state.set_value(text, window, cx);
            state
        });
        let saved = editor.read(cx).text().clone();
        let changes = cx.subscribe(&editor, |this: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.refresh_dirty(cx);
            }
        });
        // The text follows the font size setting, in every open editor at once.
        let settings = cx.observe_global::<settings::ActiveSettings>(|this: &mut Self, cx| {
            let font_size = font_size(cx);
            if font_size != this.font_size {
                this.font_size = font_size;
                cx.notify();
            }
        });
        Self {
            editor,
            file,
            untitled,
            encoding,
            saved,
            dirty: false,
            saves: Arc::default(),
            font_size: font_size(cx),
            connection: None,
            completion_connection,
            _changes: changes,
            _settings: settings,
        }
    }

    /// The size of the editor's text.
    pub fn font_size(&self) -> Pixels {
        self.font_size
    }

    /// The editing state: the text, the selections and the undo history.
    pub fn editor(&self) -> &Entity<EditorState> {
        &self.editor
    }

    /// The saved connection the script works on, if it has one.
    pub fn connection(&self) -> Option<&ProfileId> {
        self.connection.as_ref()
    }

    /// Makes the script work on the saved connection `connection`, or on none. Completion
    /// starts loading that connection's schema if it is open.
    pub fn set_connection(&mut self, connection: Option<ProfileId>, cx: &mut Context<Self>) {
        if self.connection != connection {
            if let Some(id) = &connection {
                completion::schema_cache(id, cx);
            }
            self.connection.clone_from(&connection);
            *self.completion_connection.borrow_mut() = connection;
            cx.notify();
        }
    }

    /// Loads the schema that completion suggests from again, from the editor's connection.
    pub fn refresh_completions(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = &self.connection {
            completion::schema_cache(id, cx).update(cx, |cache, cx| cache.refresh(cx));
        }
    }

    /// Whether the completion popup is open.
    pub fn is_completing(&self, cx: &App) -> bool {
        self.editor.read(cx).completion_menu_state().open
    }

    /// Accepts the suggestion selected in the completion popup; false if it isn't open.
    fn accept_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.is_completing(cx) {
            return false;
        }
        let accept = Box::new(Enter {
            secondary: false,
            shift: false,
        });
        self.editor.update(cx, |state, cx| {
            state.route_overlay_action(accept, window, cx);
        });
        true
    }

    /// The script's text.
    pub fn text(&self, cx: &App) -> String {
        self.editor.read(cx).text().to_string()
    }

    /// The file the script is saved in, or `None` until it is first saved.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    /// Whether the text differs from what was last opened or saved.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    fn refresh_dirty(&mut self, cx: &mut Context<Self>) {
        let dirty = *self.editor.read(cx).text() != self.saved;
        if dirty != self.dirty {
            self.dirty = dirty;
            cx.notify();
        }
    }

    /// The name the script goes by: its file's name, or "Untitled-N".
    pub fn title(&self, cx: &App) -> SharedString {
        match self.file.as_deref().and_then(Path::file_name) {
            Some(name) => name.to_string_lossy().into_owned().into(),
            None => crate::t!(cx, "sql-editor-untitled", number = self.untitled),
        }
    }

    /// Saves the script to its file, or asks where first if it has none. The task resolves to
    /// whether the script was saved.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        match self.file.clone() {
            Some(file) => self.write_to(file, window, cx),
            None => self.save_as(window, cx),
        }
    }

    /// Asks where to save the script in the system's file dialog, then saves it there. The task
    /// resolves to whether the script was saved.
    pub fn save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let directory = self
            .file
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| start_directory(cx));
        let name = match &self.file {
            Some(_) => self.title(cx).to_string(),
            None => format!("{}.{EXTENSION}", self.title(cx)),
        };
        let chosen = cx.prompt_for_new_path(&directory, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(file))) = chosen.await else {
                return false;
            };
            let Ok(written) =
                this.update_in(cx, |this, window, cx| this.write_to(file, window, cx))
            else {
                return false;
            };
            written.await
        })
    }

    /// Writes the text as it is now to `file`, off the UI thread.
    fn write_to(
        &mut self,
        file: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let snapshot = self.editor.read(cx).text().clone();
        let text = snapshot.to_string();
        let encoding = self.encoding;
        let saves = self.saves.clone();
        let generation = saves.latest.fetch_add(1, Ordering::SeqCst) + 1;
        let target = file.clone();
        let written = cx.background_spawn(async move {
            let _serial = saves
                .lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if saves.latest.load(Ordering::SeqCst) != generation {
                // A newer save of newer text follows.
                return Ok(false);
            }
            script::write(&target, &text, encoding).map(|()| true)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = written.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(written) => {
                    if written {
                        remember_directory(&file, cx);
                        this.file = Some(file);
                        this.saved = snapshot;
                        this.refresh_dirty(cx);
                        cx.notify();
                    }
                    true
                }
                Err(err) => {
                    tracing::warn!(%err, "cannot save a SQL script");
                    let title = crate::t!(cx, "sql-editor-save-failed", file = file_name(&file));
                    show_error(title, err.to_string().into(), window, cx);
                    false
                }
            })
            .unwrap_or(false)
        })
    }

    /// Toggles `--` comments on the lines the selections touch, as one undoable change.
    pub fn toggle_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |state, cx| {
            let text = state.text().to_string();
            let edit = comment::toggle_line_comments(&text, &state.selections());
            state.set_selected_range(edit.range, cx);
            state.replace(edit.text, window, cx);
            state.set_selections(edit.selections, cx);
        });
    }
}

impl Focusable for SqlEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl TabItem for SqlEditor {
    fn tab_title(&self, cx: &App) -> SharedString {
        self.title(cx)
    }

    fn is_dirty(&self, _: &App) -> bool {
        self.dirty
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        SqlEditor::save(self, window, cx)
    }

    fn connection(&self, _: &App) -> Option<ProfileId> {
        self.connection.clone()
    }
}

impl Render for SqlEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("sql-editor")
            .key_context(KEY_CONTEXT)
            .size_full()
            .on_action(cx.listener(|this, _: &Save, window, cx| {
                this.save(window, cx).detach();
            }))
            .on_action(cx.listener(|this, _: &SaveAs, window, cx| {
                this.save_as(window, cx).detach();
            }))
            .on_action(cx.listener(|this, _: &ToggleComment, window, cx| {
                this.toggle_comment(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RefreshCompletions, _, cx| {
                this.refresh_completions(cx);
            }))
            // While the completion popup is open, Enter and Tab accept the suggestion. The popup
            // would let Enter go on to the text as a line break; this stops it.
            .capture_action(cx.listener(|this, action: &Enter, window, cx| {
                if !action.secondary && this.accept_completion(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                if this.accept_completion(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(
                Editor::new(&self.editor)
                    .size_full()
                    .text_size(self.font_size)
                    .bordered(false)
                    .aria_label(crate::t!(cx, "sql-editor-label")),
            )
    }
}

/// The editor font size setting, in pixels.
fn font_size(cx: &App) -> Pixels {
    px(settings::get(cx).editor_font_size as f32)
}

/// The last part of `path`, for messages.
fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// The id of the element that holds the detail of an error the editor shows.
const ERROR_ID: &str = "sql-editor-error";

/// Shows an error in `window` until the user dismisses it.
fn show_error(title: SharedString, detail: SharedString, window: &mut Window, cx: &mut App) {
    let note = Notification::new().with_type(NotificationType::Error);
    window.push_notification(
        crate::keymap::notice(note, title, ERROR_ID, vec![detail]),
        cx,
    );
}

/// Opens a new, empty SQL editor in `workspace` and focuses it.
pub(crate) fn new_editor(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<SqlEditor> {
    let connection = workspace.active_connection(cx);
    let editor = cx.new(|cx| {
        let mut editor = SqlEditor::new(window, cx);
        editor.set_connection(connection, cx);
        editor
    });
    workspace.open_tab(editor.clone(), window, cx);
    editor
}

/// Asks which SQL files to open in the system's file dialog, then opens each in an editor, or
/// activates its editor if it is already open.
pub(crate) fn open_files(window: &mut Window, cx: &mut Context<Workspace>) {
    let chosen = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some(crate::t!(cx, "sql-editor-open-button")),
    });
    cx.spawn_in(window, async move |workspace, cx| {
        let Ok(Ok(Some(paths))) = chosen.await else {
            return;
        };
        for path in paths {
            let Ok(task) = workspace.update_in(cx, |_, window, cx| open_file(path, window, cx))
            else {
                return;
            };
            task.await;
        }
    })
    .detach();
}

/// Opens the SQL file at `path` in an editor, or activates its editor if it is already open.
/// The file is read off the UI thread; a file that can't be read is reported in the window.
pub fn open_file(path: PathBuf, window: &mut Window, cx: &mut Context<Workspace>) -> Task<()> {
    let read = cx.background_spawn(async move {
        let file = std::fs::canonicalize(&path).unwrap_or(path);
        let script = script::read(&file);
        (file, script)
    });
    cx.spawn_in(window, async move |workspace, cx| {
        let (file, script) = read.await;
        workspace
            .update_in(cx, |workspace, window, cx| {
                let open = workspace
                    .tabs_of::<SqlEditor>()
                    .find(|editor| editor.read(cx).file() == Some(file.as_path()));
                if let Some(editor) = open {
                    workspace.open_tab(editor, window, cx);
                    return;
                }
                match script {
                    Ok(script) => {
                        remember_directory(&file, cx);
                        let connection = workspace.active_connection(cx);
                        let editor = cx.new(|cx| {
                            let mut editor = SqlEditor::for_file(file, script, window, cx);
                            editor.set_connection(connection, cx);
                            editor
                        });
                        workspace.open_tab(editor, window, cx);
                    }
                    Err(err) => {
                        tracing::warn!(%err, "cannot open a SQL script");
                        let title =
                            crate::t!(cx, "sql-editor-open-failed", file = file_name(&file));
                        let detail = match err {
                            ReadError::NotUtf8 => crate::t!(cx, "sql-editor-not-utf8"),
                            ReadError::Io(err) => err.to_string().into(),
                        };
                        show_error(title, detail, window, cx);
                    }
                }
            })
            .ok();
    })
}

#[cfg(test)]
mod tests;
