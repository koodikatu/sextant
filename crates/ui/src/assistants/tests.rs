//! UI tests for assistants' access: a real main window driven headlessly, a query library in
//! memory, and calls handed to [`handle`] as the socket hands them over. The socket and the
//! bridge themselves are tested in `sextant-mcp` and end to end in `crates/app/tests/mcp.rs`.

use std::os::unix::fs::PermissionsExt as _;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, Focusable as _, TestAppContext};
use serde_json::{Value, json};
use sextant_mcp::ipc::{PROTOCOL_VERSION, SOCKET_FILE};
use sextant_mcp::tools::{ErrorKind, ToolCall};

use super::*;

struct Harness {
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
}

impl Harness {
    /// A main window, a query library in memory, and access turned on.
    async fn open(cx: &mut TestAppContext) -> Self {
        cx.update(crate::init);
        cx.update(queries::open_in_memory).await;
        cx.update(|cx| settings::update(cx, |settings| settings.assistant_access = true));
        let (window, workspace) = cx.update(crate::open_main_window).await.unwrap();
        let harness = Self { window, workspace };
        harness.render(cx);
        harness
    }

    fn render(&self, cx: &mut TestAppContext) {
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
                .ok();
        }
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        cx.simulate_keystrokes(self.window, keys);
        self.render(cx);
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        cx.simulate_input(self.window, text);
        self.render(cx);
    }

    /// Answers `call` from the assistant "Test agent", as a call over the socket is answered.
    async fn call(&self, cx: &mut TestAppContext, call: ToolCall) -> Response {
        let request = Request {
            version: PROTOCOL_VERSION,
            client: String::from("  Test agent "),
            call,
        };
        let answering = cx.update(|cx| handle(request, cx));
        self.render(cx);
        let response = answering.await;
        self.render(cx);
        response
    }

    async fn ok(&self, cx: &mut TestAppContext, call: ToolCall) -> Value {
        match self.call(cx, call).await {
            Response::Ok(value) => value,
            Response::Err(err) => panic!("the call failed: {err}"),
        }
    }

    async fn err(&self, cx: &mut TestAppContext, call: ToolCall) -> ToolError {
        match self.call(cx, call).await {
            Response::Ok(value) => panic!("the call succeeded: {value}"),
            Response::Err(err) => err,
        }
    }

    fn new_editor(&self, cx: &mut TestAppContext) -> Entity<SqlEditor> {
        self.press(cx, "secondary-n");
        self.workspace
            .read_with(cx, |workspace, _| workspace.tabs_of::<SqlEditor>().last())
            .expect("an editor opened")
    }

    fn script_editor(&self, cx: &mut TestAppContext, id: i64) -> Option<Entity<SqlEditor>> {
        self.workspace.read_with(cx, |workspace, cx| {
            sql_editor::script_editor(workspace, SavedQueryId(id), cx)
        })
    }

    fn text(&self, cx: &mut TestAppContext, editor: &Entity<SqlEditor>) -> String {
        editor.read_with(cx, |editor, cx| editor.text(cx))
    }

    fn cursor(&self, cx: &mut TestAppContext, editor: &Entity<SqlEditor>) -> usize {
        editor.read_with(cx, |editor, cx| editor.editor().read(cx).cursor())
    }

    fn titles(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.workspace.read_with(cx, |workspace, cx| {
            workspace
                .tab_titles(cx)
                .into_iter()
                .map(|title| title.to_string())
                .collect()
        })
    }

    fn active_tab(&self, cx: &mut TestAppContext) -> Option<usize> {
        self.workspace
            .read_with(cx, |workspace, _| workspace.active_tab_index())
    }

    fn has_focus(&self, cx: &mut TestAppContext, editor: &Entity<SqlEditor>) -> bool {
        cx.update_window(self.window, |_, window, cx| {
            editor.read(cx).focus_handle(cx).is_focused(window)
        })
        .unwrap()
    }

    fn notifications(&self, cx: &mut TestAppContext) -> usize {
        cx.update_window(self.window, |_, window, cx| window.notifications(cx).len())
            .unwrap()
    }

    fn activate(&self, cx: &mut TestAppContext, index: usize) {
        cx.update_window(self.window, |_, window, cx| {
            self.workspace.update(cx, |workspace, cx| {
                workspace.activate_tab(index, window, cx)
            });
        })
        .unwrap();
        self.render(cx);
    }

    fn stored_sql(&self, cx: &mut TestAppContext, id: i64) -> Option<String> {
        cx.update(|cx| {
            queries::library(cx)
                .read(cx)
                .saved_query(SavedQueryId(id))
                .map(|query| query.sql.clone())
        })
    }
}

fn create(name: &str, sql: &str) -> ToolCall {
    ToolCall::CreateScript {
        name: name.into(),
        sql: sql.into(),
        connection: None,
        description: None,
    }
}

fn update(id: i64, revision: u64, sql: &str) -> ToolCall {
    ToolCall::UpdateScript {
        id,
        revision,
        sql: Some(sql.into()),
        name: None,
        description: None,
    }
}

#[gpui_kit::test]
async fn a_script_arrives_in_a_background_tab_without_moving_focus_or_the_cursor(
    cx: &mut TestAppContext,
) {
    let ws = Harness::open(cx).await;
    let mine = ws.new_editor(cx);
    ws.type_text(cx, "SELECT 42");
    assert_eq!(ws.cursor(cx, &mine), 9);
    let before = ws.notifications(cx);

    let created = ws
        .ok(cx, create("Overdue orders", "SELECT * FROM orders"))
        .await;
    assert_eq!(created["revision"], 1);
    assert_eq!(created["created_by"], "Test agent");

    // The script has its own tab, labelled with the assistant, at the end; the user's tab stays
    // active and focused, with the cursor where it was.
    assert_eq!(ws.titles(cx), ["Untitled-1", "Overdue orders · Test agent"]);
    assert_eq!(ws.active_tab(cx), Some(0));
    assert!(ws.has_focus(cx, &mine));
    assert_eq!(ws.cursor(cx, &mine), 9);
    assert_eq!(ws.notifications(cx), before + 1);

    // Typing goes on where it was.
    ws.type_text(cx, " + 1");
    assert_eq!(ws.text(cx, &mine), "SELECT 42 + 1");

    let id = created["id"].as_i64().unwrap();
    let script = ws.script_editor(cx, id).expect("the script's editor");
    assert_eq!(ws.text(cx, &script), "SELECT * FROM orders");
    script.read_with(cx, |editor, _| {
        let link = editor.script().unwrap();
        assert_eq!(link.created_by(), "Test agent");
        assert_eq!(link.changed_by(), None);
        assert_eq!(link.revision(), 1);
        assert!(!editor.is_dirty());
    });

    // Its tab says where it came from.
    ws.activate(cx, 1);
    let origin = cx
        .update_window(ws.window, |_, window, _| {
            window
                .find("sql-editor-script-origin")
                .label()
                .map(String::from)
        })
        .unwrap();
    assert_eq!(origin.as_deref(), Some("Created by Test agent"));

    // It is a saved query of the assistant's, listed with its origin.
    let saved = cx.update(|cx| queries::library(cx).read(cx).saved_queries().to_vec());
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].created_by.as_deref(), Some("Test agent"));
}

#[gpui_kit::test]
async fn an_assistants_change_is_one_undo_step_and_never_overwrites_what_the_user_typed(
    cx: &mut TestAppContext,
) {
    let ws = Harness::open(cx).await;
    let created = ws.ok(cx, create("Report", "SELECT 1")).await;
    let id = created["id"].as_i64().unwrap();
    let script = ws.script_editor(cx, id).unwrap();
    ws.activate(cx, 0);
    assert!(ws.has_focus(cx, &script));

    // The change replaces the text in the open editor, as one undoable step.
    let updated = ws.ok(cx, update(id, 1, "SELECT 2\nFROM t")).await;
    assert_eq!(updated["revision"], 2);
    assert_eq!(ws.text(cx, &script), "SELECT 2\nFROM t");
    assert!(ws.has_focus(cx, &script), "focus stays");
    assert!(!script.read_with(cx, |editor, _| editor.is_dirty()));
    let origin = script.read_with(cx, |editor, _| {
        editor.script().unwrap().changed_by().map(String::from)
    });
    assert_eq!(origin.as_deref(), Some("Test agent"));
    ws.press(cx, "secondary-z");
    assert_eq!(ws.text(cx, &script), "SELECT 1");
    ws.press(cx, "secondary-shift-z");
    assert_eq!(ws.text(cx, &script), "SELECT 2\nFROM t");

    // The user types; a change based on the revision before that is refused, and the user's
    // text stays. What the user typed is saved, under a new revision.
    ws.type_text(cx, " -- mine");
    let typed = ws.text(cx, &script);
    assert!(typed.contains("-- mine"), "{typed}");
    let refused = ws.err(cx, update(id, 2, "SELECT 3")).await;
    assert_eq!(refused.kind, ErrorKind::Conflict);
    assert_eq!(ws.text(cx, &script), typed);
    assert!(!script.read_with(cx, |editor, _| editor.is_dirty()));
    assert_eq!(ws.stored_sql(cx, id).as_deref(), Some(typed.as_str()));

    // Reading it gives the user's text and the revision to base a change on.
    let read = ws.ok(cx, ToolCall::ReadScript { id }).await;
    assert_eq!(read["sql"], typed.as_str());
    assert_eq!(read["revision"], 3);
    ws.ok(cx, update(id, 3, "SELECT 4")).await;
    assert_eq!(ws.text(cx, &script), "SELECT 4");

    // Saving in the editor saves to the script, not to a file.
    ws.type_text(cx, ";");
    assert!(script.read_with(cx, |editor, _| editor.is_dirty()));
    ws.press(cx, "secondary-s");
    assert!(!script.read_with(cx, |editor, _| editor.is_dirty()));
    let saved = ws.stored_sql(cx, id).unwrap();
    assert_eq!(saved, ws.text(cx, &script));
    assert!(saved.contains(';'));
}

#[gpui_kit::test]
async fn a_change_to_a_closed_script_opens_it_in_the_background(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let mine = ws.new_editor(cx);
    let created = ws.ok(cx, create("Report", "SELECT 1")).await;
    let id = created["id"].as_i64().unwrap();
    let script = ws.script_editor(cx, id).unwrap();
    let index = ws
        .workspace
        .read_with(cx, |workspace, _| workspace.tab_index(&script))
        .unwrap();
    cx.update_window(ws.window, |_, window, cx| {
        ws.workspace
            .update(cx, |workspace, cx| workspace.discard_tab(index, window, cx));
    })
    .unwrap();
    ws.render(cx);
    assert!(ws.script_editor(cx, id).is_none());

    ws.ok(cx, update(id, 1, "SELECT 2")).await;
    let reopened = ws.script_editor(cx, id).expect("opened again");
    assert_eq!(ws.text(cx, &reopened), "SELECT 2");
    assert!(ws.has_focus(cx, &mine));
}

#[gpui_kit::test]
async fn a_deleted_script_closes_and_is_restored_from_the_palette(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let mine = ws.new_editor(cx);
    let created = ws.ok(cx, create("Old report", "SELECT 1")).await;
    let id = created["id"].as_i64().unwrap();
    assert_eq!(ws.titles(cx).len(), 2);

    let deleted = ws
        .ok(cx, ToolCall::DeleteScript { id, revision: None })
        .await;
    assert_eq!(deleted, json!({ "deleted": id, "restorable": true }));
    assert_eq!(ws.titles(cx), ["Untitled-1"]);
    assert!(ws.has_focus(cx, &mine));
    assert_eq!(ws.stored_sql(cx, id), None);
    assert_eq!(
        ws.err(cx, ToolCall::ReadScript { id }).await.kind,
        ErrorKind::NotFound
    );

    // Restoring opens it again, for the user to work with.
    ws.press(cx, "secondary-shift-p");
    ws.type_text(cx, "restore deleted assistant script");
    ws.press(cx, "enter");
    ws.render(cx);
    let restored = ws.script_editor(cx, id).expect("restored and opened");
    assert_eq!(ws.text(cx, &restored), "SELECT 1");
    assert!(ws.has_focus(cx, &restored));
    assert_eq!(ws.stored_sql(cx, id).as_deref(), Some("SELECT 1"));

    // With nothing left to restore, it says so and opens nothing.
    let before = ws.notifications(cx);
    ws.press(cx, "secondary-shift-p");
    ws.type_text(cx, "restore deleted assistant script");
    ws.press(cx, "enter");
    ws.render(cx);
    assert_eq!(ws.titles(cx).len(), 2);
    assert!(ws.notifications(cx) > before);
}

#[gpui_kit::test]
async fn a_script_deleted_while_the_user_has_unsaved_text_keeps_the_text(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let created = ws.ok(cx, create("Draft", "SELECT 1")).await;
    let id = created["id"].as_i64().unwrap();
    let script = ws.script_editor(cx, id).unwrap();
    // A change the user made that the call's save didn't see: the editor holds it, unsaved.
    cx.update_window(ws.window, |_, window, cx| {
        script.update(cx, |editor, cx| {
            editor.editor().update(cx, |state, cx| {
                state.replace_all("SELECT 1 -- later", window, cx);
            });
        });
    })
    .unwrap();
    ws.render(cx);
    assert!(script.read_with(cx, |editor, _| editor.is_dirty()));
    cx.update_window(ws.window, |_, window, cx| {
        ws.workspace.update(cx, |workspace, cx| {
            close_deleted(
                workspace,
                &SavedQuery {
                    id: SavedQueryId(id),
                    name: "Draft".into(),
                    sql: "SELECT 1".into(),
                    tags: Vec::new(),
                    connection: None,
                    created_at: std::time::UNIX_EPOCH,
                    updated_at: std::time::UNIX_EPOCH,
                    description: None,
                    created_by: Some("Test agent".into()),
                    changed_by: None,
                    revision: 1,
                },
                window,
                cx,
            );
        });
    })
    .unwrap();
    ws.render(cx);
    assert!(script.read_with(cx, |editor, _| editor.script().is_none()));
    assert!(script.read_with(cx, |editor, _| editor.is_dirty()));
    assert_eq!(ws.text(cx, &script), "SELECT 1 -- later");
    assert_eq!(ws.titles(cx), ["Untitled-1"]);
}

#[gpui_kit::test]
async fn every_call_is_refused_while_access_is_off(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    cx.update(|cx| settings::update(cx, |settings| settings.assistant_access = false));
    for call in [
        ToolCall::ListConnections {},
        ToolCall::ListScripts {},
        create("x", "SELECT 1"),
    ] {
        assert_eq!(ws.err(cx, call).await.kind, ErrorKind::AccessOff);
    }
    assert!(ws.titles(cx).is_empty());
    let saved = cx.update(|cx| queries::library(cx).read(cx).saved_queries().len());
    assert_eq!(saved, 0);
}

#[gpui_kit::test]
async fn the_app_listens_only_while_access_is_on(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("sextant").join(SOCKET_FILE);
    cx.update(|cx| watch(Some(socket.clone()), cx));
    cx.run_until_parked();
    let state = |cx: &mut TestAppContext| cx.update(|cx| access(cx).read(cx).state().clone());

    // Off by default: no socket, not even its directory.
    assert_eq!(state(cx), AccessState::Off);
    assert!(!socket.parent().unwrap().exists());

    cx.update(|cx| settings::update(cx, |settings| settings.assistant_access = true));
    cx.run_until_parked();
    assert_eq!(state(cx), AccessState::On(socket.clone()));
    let mode =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&socket), 0o600);
    assert_eq!(mode(socket.parent().unwrap()), 0o700);
    assert_eq!(
        cx.update(|cx| access(cx).read(cx).socket().cloned()),
        Some(socket.clone())
    );

    cx.update(|cx| settings::update(cx, |settings| settings.assistant_access = false));
    cx.run_until_parked();
    assert_eq!(state(cx), AccessState::Off);
    assert!(!socket.exists());

    // On, off and on again before the socket opened: it ends up listening.
    for on in [true, false, true] {
        cx.update(|cx| settings::update(cx, |settings| settings.assistant_access = on));
    }
    cx.run_until_parked();
    assert_eq!(state(cx), AccessState::On(socket.clone()));
    assert!(socket.exists());

    // Turned off between opening and listening: the socket is closed again.
    for on in [false, true, false] {
        cx.update(|cx| settings::update(cx, |settings| settings.assistant_access = on));
    }
    cx.run_until_parked();
    assert_eq!(state(cx), AccessState::Off);
    assert!(!socket.exists());
}

#[gpui_kit::test]
async fn without_a_runtime_directory_turning_access_on_says_why_it_failed(cx: &mut TestAppContext) {
    cx.update(crate::init);
    cx.update(|cx| watch(None, cx));
    cx.update(|cx| settings::update(cx, |settings| settings.assistant_access = true));
    cx.run_until_parked();
    let state = cx.update(|cx| access(cx).read(cx).state().clone());
    assert!(matches!(state, AccessState::Failed(_)), "{state:?}");

    // Another failure: the socket's directory is a file.
    cx.update(|cx| settings::update(cx, |settings| settings.assistant_access = false));
    cx.run_until_parked();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sextant");
    std::fs::write(&file, "").unwrap();
    cx.update(|cx| watch(Some(file.join(SOCKET_FILE)), cx));
    cx.update(|cx| settings::update(cx, |settings| settings.assistant_access = true));
    cx.run_until_parked();
    let state = cx.update(|cx| access(cx).read(cx).state().clone());
    assert!(matches!(state, AccessState::Failed(_)), "{state:?}");
}

#[gpui_kit::test]
async fn setup_turns_access_on_and_shows_the_configuration(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    cx.update(|cx| settings::update(cx, |settings| settings.assistant_access = false));
    ws.press(cx, "secondary-shift-p");
    ws.type_text(cx, "set up ai assistant access");
    ws.press(cx, "enter");
    ws.render(cx);
    assert!(cx.update(|cx| settings::get(cx).assistant_access));
    let config = cx
        .update_window(ws.window, |_, window, _| {
            window
                .find("assistant-setup-config")
                .label()
                .map(String::from)
        })
        .unwrap()
        .expect("the configuration is shown");
    let parsed: Value = serde_json::from_str(&config).unwrap();
    assert_eq!(parsed["mcpServers"]["sextant"]["args"], json!(["mcp"]));
    let status = cx
        .update_window(ws.window, |_, window, _| {
            window
                .find("assistant-setup-status")
                .label()
                .map(String::from)
        })
        .unwrap();
    assert!(status.is_some());

    // Enter copies the configuration and closes the dialog.
    ws.press(cx, "enter");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some(config.as_str()));

    // Turning it off from the palette.
    ws.press(cx, "secondary-shift-p");
    ws.type_text(cx, "turn off ai assistant access");
    ws.press(cx, "enter");
    assert!(!cx.update(|cx| settings::get(cx).assistant_access));
}

#[test]
fn assistants_without_a_name_get_a_generic_one() {
    assert_eq!(client_name("   "), sextant_mcp::bridge::UNNAMED_CLIENT);
    assert_eq!(client_name(" Cursor "), "Cursor");
    assert_eq!(
        client_name(&"x".repeat(200)).chars().count(),
        MAX_CLIENT_CHARS
    );
}

#[test]
fn the_socket_handler_answers_with_what_the_ui_thread_sends() {
    let (sender, mut receiver) = unbounded::<Pending>();
    let handler = forward(sender);
    let request = Request {
        version: PROTOCOL_VERSION,
        client: "agent".into(),
        call: ToolCall::ListScripts {},
    };
    let answering = std::thread::spawn({
        let request = request.clone();
        move || handler(request)
    });
    // The handler blocks its own thread until the answer comes.
    let pending = loop {
        if let Ok(pending) = receiver.try_recv() {
            break pending;
        }
        std::thread::yield_now();
    };
    assert_eq!(pending.request, request);
    pending
        .reply
        .send(Response::Ok(json!({"scripts": []})))
        .unwrap();
    assert_eq!(
        answering.join().unwrap(),
        Response::Ok(json!({"scripts": []}))
    );

    // Once the UI side is gone, calls are refused.
    drop(receiver);
    let (sender, receiver) = unbounded::<Pending>();
    drop(receiver);
    let handler = forward(sender);
    assert_eq!(
        handler(request.clone()),
        Response::Err(ToolError::access_off())
    );
    assert_eq!(refuse(request), Response::Err(ToolError::access_off()));
}

#[gpui_kit::test]
async fn an_assistants_script_opens_from_the_saved_queries_in_its_own_editor(
    cx: &mut TestAppContext,
) {
    let ws = Harness::open(cx).await;
    let created = ws.ok(cx, create("Overdue orders", "SELECT 1")).await;
    let id = created["id"].as_i64().unwrap();
    let script = ws.script_editor(cx, id).unwrap();
    let index = ws
        .workspace
        .read_with(cx, |workspace, _| workspace.tab_index(&script))
        .unwrap();
    cx.update_window(ws.window, |_, window, cx| {
        ws.workspace
            .update(cx, |workspace, cx| workspace.discard_tab(index, window, cx));
    })
    .unwrap();
    ws.render(cx);
    assert!(ws.script_editor(cx, id).is_none());

    ws.press(cx, "secondary-shift-o");
    let view = ws
        .workspace
        .read_with(cx, |workspace, _| workspace.saved_view())
        .expect("the saved queries opened");
    assert_eq!(
        view.read_with(cx, |view, _| view.names()),
        ["Overdue orders"]
    );
    ws.press(cx, "enter");
    ws.render(cx);
    let opened = ws.script_editor(cx, id).expect("opened as the script");
    assert_eq!(ws.text(cx, &opened), "SELECT 1");
    assert!(ws.has_focus(cx, &opened));

    // Opening it again goes to the same editor.
    ws.press(cx, "secondary-shift-o");
    ws.press(cx, "enter");
    ws.render(cx);
    let editors = ws
        .workspace
        .read_with(cx, |workspace, _| workspace.tabs_of::<SqlEditor>().count());
    assert_eq!(editors, 1);
}
