//! AI assistants' access to scripts over the Model Context Protocol (ADR 0024).
//!
//! An assistant the user already works with (in an editor, a terminal or a chat app) creates,
//! changes and deletes SQL scripts in Sextant through `sextant mcp`, which forwards its tool
//! calls to the running app over a socket only the user can reach ([`sextant_mcp::ipc`]).
//! The user runs them; Sextant never runs SQL for an assistant.
//!
//! - Access is off until the user turns it on, with "Set up AI assistant access" ([`setup`]) or
//!   the `assistants.access` setting. While it is off, the app opens no socket.
//!   [`AssistantAccess`] follows the setting: it listens while it is on and stops when it is
//!   turned off.
//! - Each call is answered on the UI thread, one at a time ([`handle`]): the text the user typed
//!   into assistants' scripts is saved first, so a change based on an older revision is refused
//!   instead of overwriting it; then the call runs off the UI thread ([`tools`]); then its change
//!   shows. A new script opens in a background tab and never takes focus; a change to an open
//!   script is one step the user can undo; a deleted script can be restored with "Restore
//!   deleted script". Each change shows a short notification naming the assistant.
//!
//! Script text is never logged.

pub mod setup;
pub mod tools;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::StreamExt as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Context, Entity, Global, SharedString,
    Subscription, Task, Window, actions,
};
use sextant_mcp::ipc::{self, BindError, Listener, Request, Response, Server};
use sextant_mcp::tools::ToolError;
use sextant_store::queries::{SavedQuery, SavedQueryId};

use crate::commands::{self, CommandSpec};
use crate::queries::{self, AssistantRun};
use crate::sql_editor::{self, SqlEditor};
use crate::workspace::{self, Workspace};
use crate::{settings, t};

pub use tools::{Change, Executed, KnownConnection};

/// How long a call waits for the UI thread to answer it. Shorter than the bridge's own wait, so
/// the bridge gets this answer rather than giving up first.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(25);

/// The longest assistant name kept, in characters.
const MAX_CLIENT_CHARS: usize = 80;

actions!(
    assistants,
    [
        /// Turn on AI assistants' access to their scripts, and show how to configure an MCP
        /// client to use it.
        SetUpAssistantAccess,
        /// Turn off AI assistants' access: the app stops listening, and every call is refused.
        TurnOffAssistantAccess,
        /// Bring back the script an AI assistant deleted last, and open it.
        RestoreDeletedScript,
    ]
);

/// Registers the commands. Called by [`crate::init`]. Assistants can't reach the app until
/// [`watch`] is called and the user turns access on.
pub(crate) fn init(cx: &mut App) {
    let workspace = |spec: CommandSpec| spec.context(workspace::KEY_CONTEXT);
    commands::register(
        cx,
        [
            workspace(CommandSpec::new(SetUpAssistantAccess, |cx| {
                t!(cx, "command-set-up-assistant-access")
            })),
            workspace(CommandSpec::new(TurnOffAssistantAccess, |cx| {
                t!(cx, "command-turn-off-assistant-access")
            })),
            workspace(CommandSpec::new(RestoreDeletedScript, |cx| {
                t!(cx, "command-restore-deleted-script")
            })),
        ],
    );
}

/// Where the app listens for assistants on this machine. `None` when the user's runtime
/// directory is unknown.
pub fn default_socket_path() -> Option<PathBuf> {
    ipc::default_socket_path()
}

/// Starts following the `assistants.access` setting: listening on `socket` while it is on.
/// Call once, after the settings are read. `None` means there is nowhere to listen: turning
/// access on then reports that.
pub fn watch(socket: Option<PathBuf>, cx: &mut App) {
    access(cx).update(cx, |access, cx| {
        access.socket = socket;
        access.watching = true;
        access.apply(cx);
    });
}

/// The app's assistant access, created on first use.
pub fn access(cx: &mut App) -> Entity<AssistantAccess> {
    if let Some(active) = cx.try_global::<ActiveAccess>() {
        return active.0.clone();
    }
    let access = cx.new(|cx| AssistantAccess {
        socket: None,
        watching: false,
        state: AccessState::Off,
        server: None,
        binding: false,
        generation: 0,
        io: None,
        _requests: None,
        _settings: cx.observe_global::<settings::ActiveSettings>(
            |this: &mut AssistantAccess, cx| {
                this.apply(cx);
            },
        ),
    });
    cx.set_global(ActiveAccess(access.clone()));
    access
}

struct ActiveAccess(Entity<AssistantAccess>);

impl Global for ActiveAccess {}

/// Whether assistants can reach the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccessState {
    /// Access is off: no socket is open.
    Off,
    /// Access is on, and the socket is being opened.
    Starting,
    /// The app listens on this socket.
    On(PathBuf),
    /// Access is on, but the socket couldn't be opened; the text says why.
    Failed(SharedString),
}

/// A call waiting for its answer from the UI thread.
struct Pending {
    request: Request,
    reply: std::sync::mpsc::Sender<Response>,
}

/// Listens for assistants while the setting says so.
pub struct AssistantAccess {
    socket: Option<PathBuf>,
    /// Whether [`watch`] was called: before that, the setting is not followed.
    watching: bool,
    state: AccessState,
    server: Option<Server>,
    /// Whether a socket is being opened.
    binding: bool,
    /// Counts starts and stops, so a socket opened for an earlier start is closed again.
    generation: u64,
    /// The last operation on the socket. The next one waits for it, so a socket closed and
    /// opened again in quick succession is never removed after it was opened.
    io: Option<Task<()>>,
    _requests: Option<Task<()>>,
    _settings: Subscription,
}

impl AssistantAccess {
    /// Whether assistants can reach the app.
    pub fn state(&self) -> &AccessState {
        &self.state
    }

    /// Where the app listens when access is on.
    pub fn socket(&self) -> Option<&PathBuf> {
        self.socket.as_ref()
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        if !self.watching {
            return;
        }
        let wanted = settings::get(cx).assistant_access;
        match (wanted, &self.state) {
            (true, AccessState::Off) if !self.binding => self.start(cx),
            (false, AccessState::Off) | (true, _) => {}
            (false, _) => self.stop(cx),
        }
    }

    /// Runs `operation` off the UI thread, after the last one.
    fn queue<R: Send + 'static>(
        &mut self,
        operation: impl FnOnce() -> R + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Task<R> {
        let previous = self.io.take();
        let (done, finished) = futures_channel::oneshot::channel::<()>();
        let task = cx.background_spawn(async move {
            if let Some(previous) = previous {
                previous.await;
            }
            let result = operation();
            done.send(()).ok();
            result
        });
        self.io = Some(cx.background_spawn(async move {
            finished.await.ok();
        }));
        task
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let Some(path) = self.socket.clone() else {
            self.state = AccessState::Failed(t!(cx, "assistant-access-no-runtime-dir"));
            cx.notify();
            return;
        };
        self.state = AccessState::Starting;
        self.binding = true;
        let generation = self.generation;
        let bind = self.queue(move || Listener::bind(&path), cx);
        cx.spawn(async move |this, cx| {
            let bound = bind.await;
            this.update(cx, |this, cx| this.bound(generation, bound, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    fn bound(
        &mut self,
        generation: u64,
        bound: Result<Listener, BindError>,
        cx: &mut Context<Self>,
    ) {
        self.binding = false;
        if generation != self.generation {
            // Turned off while it opened: close it again, then follow the setting.
            if let Ok(listener) = bound {
                self.queue(move || drop(listener.serve(Arc::new(refuse))), cx)
                    .detach();
            }
            self.apply(cx);
            return;
        }
        match bound {
            Ok(listener) => {
                let (sender, receiver) = unbounded();
                let path = listener.path().to_owned();
                self.server = Some(listener.serve(Arc::new(forward(sender))));
                self._requests = Some(cx.spawn(async move |_, cx| answer(receiver, cx).await));
                self.state = AccessState::On(path);
                tracing::info!("listening for AI assistants");
            }
            Err(err) => {
                tracing::warn!(%err, "cannot listen for AI assistants");
                self.state = AccessState::Failed(err.to_string().into());
            }
        }
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.state = AccessState::Off;
        self._requests = None;
        if let Some(server) = self.server.take() {
            self.queue(move || server.stop(), cx).detach();
            tracing::info!("stopped listening for AI assistants");
        }
        cx.notify();
    }
}

/// Refuses a call: for a socket that is about to close.
fn refuse(_: Request) -> Response {
    Response::Err(ToolError::access_off())
}

/// The socket's handler: passes each call to the UI thread and waits for the answer.
fn forward(sender: UnboundedSender<Pending>) -> impl Fn(Request) -> Response + Send + Sync {
    move |request| {
        let (reply, answer) = std::sync::mpsc::channel();
        if sender.unbounded_send(Pending { request, reply }).is_err() {
            return Response::Err(ToolError::access_off());
        }
        answer.recv_timeout(ANSWER_TIMEOUT).unwrap_or_else(|_| {
            Response::Err(ToolError::unavailable(
                "it did not answer in time. Try again.",
            ))
        })
    }
}

/// Answers the calls one after another, on the UI thread.
async fn answer(mut receiver: UnboundedReceiver<Pending>, cx: &mut AsyncApp) {
    while let Some(pending) = receiver.next().await {
        let answering = cx.update(|cx| handle(pending.request, cx));
        pending.reply.send(answering.await).ok();
    }
}

/// Answers one call from an assistant: refused while access is off; otherwise run, after the
/// text the user typed into assistants' scripts is saved, and its change shown in the main
/// window.
pub fn handle(request: Request, cx: &mut App) -> Task<Response> {
    if !settings::get(cx).assistant_access {
        return Task::ready(Response::Err(ToolError::access_off()));
    }
    let client = client_name(&request.client);
    let target = main_workspace(cx);
    let edits = target
        .as_ref()
        .map(|(_, workspace)| unsaved_scripts(workspace.read(cx), cx))
        .unwrap_or_default();
    let connections = known_connections(cx);
    let running = queries::library(cx).update(cx, |library, cx| {
        library.run_assistant(client.clone(), request.call, edits, connections, cx)
    });
    cx.spawn(async move |cx| {
        let run = running.await;
        if let Some((window, workspace)) = target {
            cx.update(|cx| show(&run, &client, window, &workspace, cx));
        }
        Response::from(run.outcome.map(|executed| executed.result))
    })
}

/// The name an assistant is shown by: what its client calls itself, or a generic name.
fn client_name(client: &str) -> String {
    let trimmed = client.trim();
    if trimmed.is_empty() {
        return sextant_mcp::bridge::UNNAMED_CLIENT.to_owned();
    }
    trimmed.chars().take(MAX_CLIENT_CHARS).collect()
}

/// The saved connections, as the tools list them.
fn known_connections(cx: &App) -> Vec<KnownConnection> {
    crate::connections::manager(cx)
        .read(cx)
        .profiles()
        .iter()
        .map(|saved| KnownConnection::of(&saved.id, &saved.profile))
        .collect()
}

/// The main window and its workspace: the active one, or else the first.
fn main_workspace(cx: &mut App) -> Option<(AnyWindowHandle, Entity<Workspace>)> {
    let windows: Vec<AnyWindowHandle> =
        cx.active_window().into_iter().chain(cx.windows()).collect();
    windows.into_iter().find_map(|handle| {
        handle
            .update(cx, |_, window, cx| workspace::of_window(window, cx))
            .ok()
            .flatten()
            .map(|workspace| (handle, workspace))
    })
}

/// The assistants' scripts open in `workspace` whose text the user changed since it was saved,
/// with that text.
fn unsaved_scripts(workspace: &Workspace, cx: &App) -> Vec<(SavedQueryId, String)> {
    workspace
        .tabs_of::<SqlEditor>()
        .filter_map(|editor| {
            let editor = editor.read(cx);
            let link = editor.script()?;
            editor.is_dirty().then(|| (link.id(), editor.text(cx)))
        })
        .collect()
}

/// Shows what `run` did in `window`.
fn show(
    run: &AssistantRun,
    client: &str,
    window: AnyWindowHandle,
    workspace: &Entity<Workspace>,
    cx: &mut App,
) {
    let workspace = workspace.clone();
    window
        .update(cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                for (script, text) in &run.synced {
                    if let Some(editor) = sql_editor::script_editor(workspace, script.id, cx) {
                        editor.update(cx, |editor, cx| editor.script_saved(script, text, cx));
                    }
                }
                if let Ok(Executed {
                    change: Some(change),
                    ..
                }) = &run.outcome
                {
                    apply_change(workspace, change, client, window, cx);
                }
            });
        })
        .ok();
}

/// Shows `change` in `workspace`, without moving focus, and says what happened.
fn apply_change(
    workspace: &mut Workspace,
    change: &Change,
    client: &str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let message = match change {
        Change::Created(script) => {
            sql_editor::open_script(workspace, script, true, window, cx);
            t!(
                cx,
                "assistant-script-created",
                client = client.to_owned(),
                name = script.name.clone()
            )
        }
        Change::Updated(script) => {
            match sql_editor::script_editor(workspace, script.id, cx) {
                Some(editor) => editor.update(cx, |editor, cx| {
                    editor.apply_script_change(script, window, cx);
                }),
                None => {
                    sql_editor::open_script(workspace, script, true, window, cx);
                }
            }
            t!(
                cx,
                "assistant-script-changed",
                client = client.to_owned(),
                name = script.name.clone()
            )
        }
        Change::Deleted(script) => {
            close_deleted(workspace, script, window, cx);
            t!(
                cx,
                "assistant-script-deleted",
                client = client.to_owned(),
                name = script.name.clone()
            )
        }
    };
    notify(message, window, cx);
}

/// Closes the tab of a script an assistant deleted. Text the user typed since it was saved
/// stays open in an untitled editor.
fn close_deleted(
    workspace: &mut Workspace,
    script: &SavedQuery,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(editor) = sql_editor::script_editor(workspace, script.id, cx) else {
        return;
    };
    if editor.read(cx).is_dirty() {
        editor.update(cx, |editor, cx| editor.unlink_script(cx));
    } else if let Some(index) = workspace.tab_index(&editor) {
        workspace.discard_tab(index, window, cx);
    }
}

/// Shows `message` briefly in `window`.
fn notify(message: SharedString, window: &mut Window, cx: &mut App) {
    window.push_notification(
        Notification::new()
            .with_type(NotificationType::Info)
            .message(message),
        cx,
    );
}

/// Turns access off, from the command palette, and says so.
pub fn turn_off(window: &mut Window, cx: &mut App) {
    settings::update(cx, |settings| settings.assistant_access = false);
    notify(t!(cx, "assistant-access-turned-off"), window, cx);
}

/// Restores the script an assistant deleted last and opens it in `workspace`, or says there is
/// none.
pub fn restore_deleted(window: &mut Window, cx: &mut Context<Workspace>) {
    let restoring = queries::library(cx).update(cx, |library, cx| library.restore_last_deleted(cx));
    cx.spawn_in(window, async move |workspace, cx| {
        let restored = restoring.await;
        workspace
            .update_in(cx, |workspace, window, cx| {
                let message = match restored {
                    Some(script) => {
                        sql_editor::open_script(workspace, &script, false, window, cx);
                        t!(cx, "assistant-script-restored", name = script.name.clone())
                    }
                    None => t!(cx, "assistant-script-none-deleted"),
                };
                notify(message, window, cx);
            })
            .ok();
    })
    .detach();
}

#[cfg(test)]
mod tests;
