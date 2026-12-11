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
//! Each editor works on one saved connection, chosen with [`ChooseConnection`]. It runs the
//! statement at the cursor, the selection or the whole script there ([`running`]), shows the
//! run's progress in its status line, and shows an error inline, marked in the text.
//!
//! Completion suggests key words, schemas, tables, columns and functions from that
//! connection's schema ([`completion`]).

mod comment;
pub mod completion;
mod highlight;
pub mod picker;
pub mod run;
pub mod running;
mod script_link;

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
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Editor;
use gpui_kit::component::notification::NotificationType;
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, Global, PathPromptOptions,
    Pixels, Role, SharedString, Subscription, Task, TestSupportExt as _, WeakEntity, Window,
    actions, div, prelude::*, px,
};
use sextant_core::connection::ProfileId;
use sextant_store::queries::{SavedQuery, SavedQueryId};
use sextant_store::script::{self, Encoding, ReadError, Script};

pub use highlight::{Highlight, LANGUAGE, SqlHighlighter};
pub use picker::ConnectionPicker;
pub use run::{RunModel, ScriptEvents};
pub use running::{ManagerExecutor, Readiness, RunNotice, ScriptExecutor, ShownError, Started};
pub use script_link::ScriptLink;

use crate::commands::{self, CommandSpec};
use crate::connections::{self, connection_tags, marker_color};
use crate::notice;
use crate::schema_model::schema_model;
use crate::settings;
use crate::theme::{ActiveTokens as _, scale};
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
        /// Load the schema of the editor's connection again: what autocompletion suggests and
        /// the schema browser shows.
        RefreshCompletions,
        /// Run the selected text, or the statement at the cursor when nothing is selected.
        RunStatement,
        /// Run every statement of the script.
        RunScript,
        /// Cancel the running query, with a cancel request to the server.
        CancelRun,
        /// Move the cursor to the error of the last run.
        GoToError,
        /// Hide the error of the last run.
        DismissError,
        /// Choose the saved connection the editor runs its statements on.
        ChooseConnection,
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
            editor(CommandSpec::new(RunStatement, |cx| {
                crate::t!(cx, "command-run-statement")
            }))
            .default_keys(&["secondary-enter"]),
            editor(CommandSpec::new(RunScript, |cx| {
                crate::t!(cx, "command-run-script")
            }))
            .default_keys(&["secondary-shift-enter"]),
            // Escape first does what it does in any text field (drop extra cursors, close a
            // popup); only when that has nothing to do does it reach the editor and cancel.
            editor(CommandSpec::new(CancelRun, |cx| {
                crate::t!(cx, "command-cancel-run")
            }))
            .default_keys(&["escape"]),
            // From anywhere in the window, such as the results while the editor is hidden: the
            // workspace shows the editor worked in last and goes to its error.
            workspace(CommandSpec::new(GoToError, |cx| {
                crate::t!(cx, "command-go-to-error")
            }))
            .default_keys(&["f8"]),
            editor(CommandSpec::new(DismissError, |cx| {
                crate::t!(cx, "command-dismiss-error")
            }))
            .default_keys(&["shift-escape"]),
            // The key DBeaver users know for choosing the active connection.
            editor(CommandSpec::new(ChooseConnection, |cx| {
                crate::t!(cx, "command-choose-connection")
            }))
            .default_keys(&["secondary-9"]),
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
    /// The script an AI assistant created that the editor shows, saved in the query library
    /// instead of a file.
    script: Option<ScriptLink>,
    /// The number in an untitled editor's name.
    untitled: usize,
    encoding: Encoding,
    /// The text as last opened or saved.
    saved: Rope,
    dirty: bool,
    saves: Arc<Saves>,
    /// The size of the text, from the `editor.font_size` setting.
    font_size: Pixels,
    /// The saved connection the script runs on.
    connection: Option<ProfileId>,
    /// Where scripts run.
    executor: Rc<dyn ScriptExecutor>,
    /// The run going on, the last one, and what the editor shows about them.
    runs: running::Runs,
    /// The connection picker, while it is open.
    picker: Option<WeakEntity<ConnectionPicker>>,
    /// The workspace the editor is open in, whose results panel shows what its scripts return.
    workspace: Option<WeakEntity<Workspace>>,
    /// The editor's connection, for the completion provider, which can't read the editor while
    /// it updates.
    completion_connection: Rc<RefCell<Option<ProfileId>>>,
    _changes: Subscription,
    _settings: Subscription,
    _connections: Subscription,
    _focus: Subscription,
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
        // A run waiting for its connection starts once the connection opens; a deleted
        // connection is no longer the editor's.
        let connections = cx.observe_in(
            &connections::manager(cx),
            window,
            |this: &mut Self, manager, window, cx| {
                if let Some(id) = &this.connection
                    && !manager.read(cx).is_loading()
                    && manager.read(cx).profile(id).is_none()
                {
                    this.assign_connection(None, cx);
                }
                this.resume_pending(window, cx);
                cx.notify();
            },
        );
        // The workspace remembers the editor worked in last: queries chosen in the history go
        // there.
        let focus = cx.on_focus_in(
            &editor.focus_handle(cx),
            window,
            |this: &mut Self, _, cx| {
                let me = cx.weak_entity();
                if let Some(workspace) = this.workspace.as_ref().and_then(WeakEntity::upgrade) {
                    workspace.update(cx, |workspace, _| workspace.remember_editor(me));
                }
            },
        );
        Self {
            editor,
            file,
            script: None,
            untitled,
            encoding,
            saved,
            dirty: false,
            saves: Arc::default(),
            font_size: font_size(cx),
            connection: None,
            completion_connection,
            executor: Rc::new(ManagerExecutor),
            runs: running::Runs::default(),
            picker: None,
            workspace: None,
            _changes: changes,
            _settings: settings,
            _connections: connections,
            _focus: focus,
        }
    }

    /// The saved connection the script runs on, if one was chosen.
    pub fn connection(&self) -> Option<&ProfileId> {
        self.connection.as_ref()
    }

    /// Makes the script run on the saved connection `connection`, or on none.
    pub fn set_connection(&mut self, connection: Option<ProfileId>, cx: &mut Context<Self>) {
        if self.connection != connection {
            self.assign_connection(connection, cx);
            self.runs.notice = None;
            cx.notify();
        }
    }

    /// Sets the connection, and the one completion suggests from. Completion starts loading
    /// that connection's schema if it is open.
    fn assign_connection(&mut self, connection: Option<ProfileId>, cx: &mut Context<Self>) {
        if let Some(id) = &connection {
            schema_model(id, cx).update(cx, |model, cx| model.enable_completion(cx));
        }
        self.connection.clone_from(&connection);
        *self.completion_connection.borrow_mut() = connection;
    }

    /// Makes the editor run its scripts through `executor`, such as a scripted one in tests.
    pub fn set_executor(&mut self, executor: Rc<dyn ScriptExecutor>) {
        self.executor = executor;
    }

    /// Opens the picker that chooses the editor's connection.
    pub fn choose_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = picker::open(&cx.entity(), window, cx);
        self.picker = Some(picker.downgrade());
    }

    /// The connection picker, while it is open.
    pub fn connection_picker(&self) -> Option<Entity<ConnectionPicker>> {
        self.picker.as_ref().and_then(WeakEntity::upgrade)
    }

    /// The size of the editor's text.
    pub fn font_size(&self) -> Pixels {
        self.font_size
    }

    /// The editing state: the text, the selections and the undo history.
    pub fn editor(&self) -> &Entity<EditorState> {
        &self.editor
    }

    /// Loads the schema model of the editor's connection again: everything completion and
    /// the schema browser have loaded. The connection's user session forgets the types it
    /// looked up, so the next query sees enum labels changed elsewhere.
    pub fn refresh_completions(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = &self.connection {
            schema_model(id, cx).update(cx, |model, cx| model.refresh_all(cx));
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

    /// The name the script goes by: an assistant's script's name and creator, its file's name,
    /// or "Untitled-N".
    pub fn title(&self, cx: &App) -> SharedString {
        if let Some(link) = &self.script {
            return Self::script_title(link, cx);
        }
        match self.file.as_deref().and_then(Path::file_name) {
            Some(name) => name.to_string_lossy().into_owned().into(),
            None => crate::t!(cx, "sql-editor-untitled", number = self.untitled),
        }
    }

    /// Saves the script to its file, or asks where first if it has none. The task resolves to
    /// whether the script was saved.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        if self.script.is_some() {
            return self.save_script(cx);
        }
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
        let name = match (&self.file, &self.script) {
            (Some(_), _) => self.title(cx).to_string(),
            (None, Some(link)) => format!("{}.{EXTENSION}", link.name()),
            (None, None) => format!("{}.{EXTENSION}", self.title(cx)),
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
                        // Saved as a file, an assistant's script becomes that file.
                        this.script = None;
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

    /// Puts `text` in place of the selection, or at the cursor, as one undoable change, and
    /// focuses the editor.
    pub fn insert_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.editor.update(cx, |state, cx| {
            state.replace(text, window, cx);
            state.focus(window, cx);
        });
        self.refresh_dirty(cx);
    }

    /// Opens the dialog that saves the selection, or the whole text when nothing is selected,
    /// as a named query. Does nothing when there is nothing but white space to save.
    pub fn save_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(sql) = crate::queries::text_to_save(self, cx) {
            crate::queries::save_dialog(sql, self.connection.clone(), window, cx);
        }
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
        v_flex()
            .id("sql-editor")
            .key_context(KEY_CONTEXT)
            .size_full()
            .on_action(cx.listener(|this, _: &RunStatement, window, cx| {
                this.run_statement(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RunScript, window, cx| {
                this.run_script(window, cx);
            }))
            .on_action(cx.listener(|this, _: &CancelRun, window, cx| {
                if !this.cancel_run(window, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &GoToError, window, cx| {
                this.go_to_error(window, cx);
            }))
            .on_action(cx.listener(|this, _: &DismissError, _, cx| {
                if !this.dismiss_error(cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ChooseConnection, window, cx| {
                this.choose_connection(window, cx);
            }))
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
            .on_action(
                cx.listener(|this, _: &crate::queries::SaveQuery, window, cx| {
                    this.save_query(window, cx);
                }),
            )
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
                div().flex_1().min_h_0().child(
                    Editor::new(&self.editor)
                        .size_full()
                        .text_size(self.font_size)
                        .bordered(false)
                        .aria_label(crate::t!(cx, "sql-editor-label")),
                ),
            )
            .children(self.render_error(cx))
            .child(self.render_status_line(cx))
    }
}

impl SqlEditor {
    /// The error of the last run, inline under the text: the server's message, detail, hint
    /// and context, where it is, and a way to go there.
    fn render_error(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let shown = self.runs.error.as_ref()?;
        let tokens = *cx.tokens();
        let error = &shown.error;
        let headline = match error.server() {
            Some(server) => crate::t!(
                cx,
                "run-error-headline",
                severity = server.severity.as_str(),
                code = server.code.as_str(),
                message = server.message.as_str()
            ),
            None => run::error_message(&error.error, cx),
        };
        let mut lines: Vec<(&'static str, SharedString, SharedString)> = Vec::new();
        if let Some(server) = error.server() {
            let fields = [
                (
                    "sql-editor-run-error-detail",
                    crate::t!(cx, "run-error-detail"),
                    &server.detail,
                ),
                (
                    "sql-editor-run-error-hint",
                    crate::t!(cx, "run-error-hint"),
                    &server.hint,
                ),
                (
                    "sql-editor-run-error-context",
                    crate::t!(cx, "run-error-context"),
                    &server.context,
                ),
            ];
            lines.extend(fields.into_iter().filter_map(|(id, label, text)| {
                text.as_ref()
                    .map(|text| (id, label, SharedString::from(text.clone())))
            }));
        }
        let place = self.error_place(cx);
        let can_go = shown.marked;
        Some(
            v_flex()
                .id("sql-editor-run-error")
                .test_support()
                .role(Role::Alert)
                .aria_label(headline.clone())
                .flex_none()
                .gap(scale::SPACE_XS)
                .px(scale::SPACE_MD)
                .py(scale::SPACE_SM)
                .border_t(scale::SIZE_BORDER)
                .border_color(tokens.status_danger)
                .bg(tokens.status_danger_soft)
                .child(
                    h_flex()
                        .gap(scale::SPACE_SM)
                        .child(
                            div()
                                .flex_1()
                                .text_color(tokens.status_danger)
                                .child(headline),
                        )
                        .when(can_go, |row| {
                            row.child(
                                Button::new("sql-editor-go-to-error")
                                    .small()
                                    .ghost()
                                    .label(crate::t!(cx, "command-go-to-error"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.go_to_error(window, cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new("sql-editor-dismiss-error")
                                .small()
                                .ghost()
                                .label(crate::t!(cx, "command-dismiss-error"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dismiss_error(cx);
                                })),
                        ),
                )
                .children(lines.into_iter().map(|(id, label, text)| {
                    h_flex()
                        .id(id)
                        .test_support()
                        .aria_label(text.clone())
                        .gap(scale::SPACE_SM)
                        .child(div().flex_none().text_color(tokens.text_muted).child(label))
                        .child(div().flex_1().child(text))
                }))
                .child(
                    div()
                        .id("sql-editor-run-error-place")
                        .test_support()
                        .aria_label(place.clone())
                        .text_color(tokens.text_muted)
                        .child(place),
                ),
        )
    }

    /// Where the error of the last run is, in words: its statement, and its line and column in
    /// the text as it is now when the error is marked, else as it was when the run started.
    pub fn error_place(&self, cx: &App) -> SharedString {
        let Some(shown) = &self.runs.error else {
            return SharedString::default();
        };
        let error = &shown.error;
        let (_, at) = self.error_marks(cx);
        let position = match (shown.marked, at) {
            (true, Some(at)) => {
                let text = self.editor.read(cx).text().to_string();
                let index = sextant_core::query::LineIndex::new(&text);
                Some(index.position(&text, at.start))
            }
            (_, _) => error.position,
        };
        let statement = error.statement + 1;
        let total = error.of;
        let place = match position {
            Some(position) => crate::t!(
                cx,
                "run-error-place",
                statement = statement,
                total = total,
                line = position.line + 1,
                column = position.column + 1
            ),
            None => crate::t!(
                cx,
                "run-error-statement",
                statement = statement,
                total = total
            ),
        };
        if shown.marked {
            place
        } else {
            crate::t!(cx, "run-error-changed", place = place.to_string())
        }
    }

    /// The line under the text: the editor's connection, which opens the picker, and the state
    /// of the last run, with a cancel button while it runs.
    fn render_status_line(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = *cx.tokens();
        let manager = connections::manager(cx);
        let profile = self
            .connection
            .as_ref()
            .and_then(|id| manager.read(cx).profile(id).cloned());
        let (connection_name, marker) = match &profile {
            Some(profile) => (
                SharedString::from(profile.name.clone()),
                marker_color(profile, &tokens),
            ),
            None => (crate::t!(cx, "sql-editor-no-connection"), tokens.env_none),
        };
        let status = self.run_status(cx);
        let status_color = if self.runs.notice.is_some() {
            tokens.status_warning
        } else if self.runs.error.is_some() {
            tokens.status_danger
        } else {
            tokens.text_muted
        };
        h_flex()
            .id("sql-editor-status")
            .flex_none()
            .h(scale::SIZE_STATUSBAR)
            .px(scale::SPACE_SM)
            .gap(scale::SPACE_SM)
            .border_t(scale::SIZE_BORDER)
            .border_color(tokens.border_subtle)
            .bg(tokens.surface_chrome)
            .text_xs()
            .child(
                Button::new("sql-editor-connection")
                    .xsmall()
                    .ghost()
                    .tooltip(crate::t!(cx, "command-choose-connection"))
                    .child(
                        h_flex()
                            .gap(scale::SPACE_XS)
                            .child(
                                div()
                                    .flex_none()
                                    .size(scale::SIZE_DOT)
                                    .rounded_full()
                                    .bg(marker),
                            )
                            .child(
                                div()
                                    .id("sql-editor-connection-name")
                                    .test_support()
                                    .aria_label(connection_name.clone())
                                    .child(connection_name),
                            ),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.choose_connection(window, cx);
                    })),
            )
            .children(profile.as_ref().map(|profile| {
                h_flex().gap(scale::SPACE_XS).children(connection_tags(
                    "sql-editor-status",
                    profile,
                    &tokens,
                    cx,
                ))
            }))
            .children(self.render_script_origin(cx))
            .child(
                div()
                    .id("sql-editor-run-status")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(status.clone())
                    .flex_1()
                    .truncate()
                    .text_color(status_color)
                    .child(status),
            )
            .when(self.is_running(), |line| {
                line.child(
                    Button::new("sql-editor-cancel-run")
                        .xsmall()
                        .ghost()
                        .label(crate::t!(cx, "command-cancel-run"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.cancel_run(window, cx);
                        })),
                )
            })
    }
}

/// Checks `script` before it runs on `connection`, and calls `run` if it may: destructive
/// statements on a protected connection need the user's confirmation, and a read-only connection
/// refuses statements that would make it writable ([`crate::safety::guard_or_else`]). Calls
/// `stopped` instead when the checks refuse the script or the user declines it.
fn guard_script(
    connection: &ProfileId,
    script: &sextant_pg::sql::Script,
    window: &mut Window,
    cx: &mut App,
    run: impl FnOnce(&mut Window, &mut App) + 'static,
    stopped: impl FnOnce(crate::safety::Stopped, &mut Window, &mut App) + 'static,
) {
    let profile = crate::connections::manager(cx)
        .read(cx)
        .profile(connection)
        .cloned();
    match profile {
        Some(profile) => crate::safety::guard_or_else(&profile, script, window, cx, run, stopped),
        // The saved connection is gone: running it reports that.
        None => run(window, cx),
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
    let note = notice::with_lines(NotificationType::Error, title, ERROR_ID, vec![detail]);
    window.push_notification(note, cx);
}

/// Opens a new, empty SQL editor in `workspace` and focuses it.
pub(crate) fn new_editor(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<SqlEditor> {
    let connection = workspace.active_connection(cx);
    let opener = cx.weak_entity();
    let editor = cx.new(|cx| {
        let mut editor = SqlEditor::new(window, cx);
        editor.assign_connection(connection, cx);
        editor.workspace = Some(opener);
        editor
    });
    workspace.open_tab(editor.clone(), window, cx);
    editor
}

/// The editor open in `workspace` that shows the assistant's script `id`, if there is one.
pub fn script_editor(
    workspace: &Workspace,
    id: SavedQueryId,
    cx: &App,
) -> Option<Entity<SqlEditor>> {
    workspace
        .tabs_of::<SqlEditor>()
        .find(|editor| editor.read(cx).script().is_some_and(|link| link.id() == id))
}

/// Opens `script`, which an assistant created, in an editor of `workspace`, or finds the editor
/// it is open in. In the `background`, the tab opens at the end of the tab bar without becoming
/// active or taking focus; otherwise it is activated and focused. The editor runs on the
/// script's connection, if that connection still exists.
pub fn open_script(
    workspace: &mut Workspace,
    script: &SavedQuery,
    background: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<SqlEditor> {
    if let Some(editor) = script_editor(workspace, script.id, cx) {
        if !background {
            workspace.open_tab(editor.clone(), window, cx);
        }
        return editor;
    }
    let connection = script
        .connection
        .clone()
        .filter(|id| connections::manager(cx).read(cx).profile(id).is_some());
    let opener = cx.weak_entity();
    let editor = cx.new(|cx| {
        let mut editor = SqlEditor::for_script(script, window, cx);
        editor.assign_connection(connection, cx);
        editor.workspace = Some(opener);
        editor
    });
    if background {
        workspace.open_tab_in_background(editor.clone(), cx);
    } else {
        workspace.open_tab(editor.clone(), window, cx);
    }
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
                        let opener = cx.weak_entity();
                        let editor = cx.new(|cx| {
                            let mut editor = SqlEditor::for_file(file, script, window, cx);
                            editor.assign_connection(connection, cx);
                            editor.workspace = Some(opener);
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
