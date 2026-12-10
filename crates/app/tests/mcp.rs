//! End to end: an MCP client drives `sextant mcp` over stdio, which forwards to a headless app
//! model listening on the private socket: the app's own tool code over a query store in memory.
//! The window side (tabs, focus, undo) is tested in `sextant-ui`.

// The helpers outside `#[test]` functions are test code too: a failure should stop the test.
#![allow(clippy::unwrap_used)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use serde_json::{Value, json};
use sextant_core::connection::{ConnectionProfile, Environment, ProfileId};
use sextant_mcp::ipc::{Listener, Request, Response, SOCKET_FILE, Server};
use sextant_store::queries::{NewSavedQuery, QueryStore, SavedQueryId};
use sextant_ui::assistants::tools::{KnownConnection, execute};

/// `sextant mcp`, started as an MCP client starts it, with `runtime` as the user's runtime
/// directory.
struct Bridge {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next_id: u64,
}

impl Bridge {
    fn start(runtime: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sextant"))
            .arg("mcp")
            .env("XDG_RUNTIME_DIR", runtime)
            .env("TMPDIR", runtime)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut bridge = Self {
            child,
            input,
            output,
            next_id: 0,
        };
        let hello = bridge.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "e2e-agent", "version": "1.0" }
            }),
        );
        assert_eq!(hello["result"]["serverInfo"]["name"], "sextant");
        bridge.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        bridge
    }

    fn send(&mut self, message: Value) {
        writeln!(self.input, "{message}").unwrap();
        self.input.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], id, "{response}");
        response
    }

    /// Calls `tool`: its structured result, or the error text.
    fn call(&mut self, tool: &str, arguments: Value) -> Result<Value, String> {
        let response = self.request(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        );
        let result = &response["result"];
        if result["isError"] == true {
            Err(result["content"][0]["text"].as_str().unwrap().to_owned())
        } else {
            Ok(result["structuredContent"].clone())
        }
    }

    fn close(mut self) {
        drop(self.input);
        let status = self.child.wait().unwrap();
        assert!(status.success(), "the bridge exited with {status}");
    }
}

/// The headless app: the socket, the tools, and a store in memory.
struct App {
    store: Arc<Mutex<QueryStore>>,
    server: Server,
}

fn socket_path(runtime: &Path) -> PathBuf {
    sextant_mcp::ipc::runtime_dir(std::env::consts::OS, |key| {
        matches!(key, "XDG_RUNTIME_DIR" | "TMPDIR").then(|| runtime.as_os_str().to_owned())
    })
    .unwrap()
    .join(SOCKET_FILE)
}

fn start_app(runtime: &Path) -> App {
    let store = Arc::new(Mutex::new(QueryStore::open_in_memory().unwrap()));
    let mut prod = ConnectionProfile::new("Shop prod", "db.internal.example");
    prod.environment = Some(Environment::Production);
    prod.user = String::from("shop_owner");
    let connections = vec![KnownConnection::of(&ProfileId::new("prod"), &prod)];
    let answering = store.clone();
    let server = Listener::bind(&socket_path(runtime))
        .unwrap()
        .serve(Arc::new(move |request: Request| {
            let mut store = answering.lock().unwrap();
            Response::from(
                execute(
                    &mut store,
                    &request.client,
                    request.call,
                    &connections,
                    UNIX_EPOCH,
                )
                .map(|executed| executed.result),
            )
        }));
    App { store, server }
}

#[test]
fn an_assistant_creates_changes_and_deletes_a_script() {
    let runtime = tempfile::tempdir().unwrap();
    let app = start_app(runtime.path());
    // The socket and its directory are the user's only.
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let socket = socket_path(runtime.path());
    assert_eq!(mode(&socket), 0o600);
    assert_eq!(mode(socket.parent().unwrap()), 0o700);

    // The user's own query, which the assistant must never see.
    let mine = app
        .store
        .lock()
        .unwrap()
        .save_query(&NewSavedQuery {
            name: "Payroll".into(),
            sql: "SELECT salary FROM staff".into(),
            tags: Vec::new(),
            connection: None,
        })
        .unwrap();

    let mut bridge = Bridge::start(runtime.path());
    let tools = bridge.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, sextant_mcp::tools::TOOLS);

    // Connections by name only.
    let connections = bridge.call("list_connections", json!({})).unwrap();
    assert_eq!(
        connections,
        json!({ "connections": [
            { "id": "prod", "name": "Shop prod", "environment": "production", "read_only": false }
        ]})
    );
    let text = connections.to_string();
    assert!(!text.contains("db.internal.example") && !text.contains("shop_owner"));

    // Create.
    let created = bridge
        .call(
            "create_script",
            json!({
                "name": "Overdue orders",
                "sql": "SELECT * FROM orders WHERE due < DATE '2026-01-01'",
                "connection": "Shop prod",
                "description": "Change the date"
            }),
        )
        .unwrap();
    let id = created["id"].as_i64().unwrap();
    assert_eq!(created["revision"], 1);
    assert_eq!(created["created_by"], "e2e-agent");
    assert_eq!(created["connection"], "Shop prod");
    let stored = app
        .store
        .lock()
        .unwrap()
        .saved_query(SavedQueryId(id))
        .unwrap()
        .unwrap();
    assert_eq!(stored.created_by.as_deref(), Some("e2e-agent"));
    assert_eq!(stored.connection, Some(ProfileId::new("prod")));

    // The user's script is not listed, and can't be read.
    let listed = bridge.call("list_scripts", json!({})).unwrap();
    assert_eq!(listed["scripts"].as_array().unwrap().len(), 1);
    assert!(!listed.to_string().contains("salary"));
    let refused = bridge
        .call("read_script", json!({ "id": mine.id.0 }))
        .unwrap_err();
    assert!(refused.contains("no script"), "{refused}");

    // The user edits the script; the assistant's change based on revision 1 is refused.
    app.store
        .lock()
        .unwrap()
        .save_script_text(SavedQueryId(id), "SELECT * FROM orders -- mine")
        .unwrap();
    let conflict = bridge
        .call(
            "update_script",
            json!({ "id": id, "revision": 1, "sql": "SELECT 1" }),
        )
        .unwrap_err();
    assert!(conflict.contains("revision 2"), "{conflict}");
    let read = bridge.call("read_script", json!({ "id": id })).unwrap();
    assert_eq!(read["sql"], "SELECT * FROM orders -- mine");
    assert_eq!(read["revision"], 2);

    // Based on the current revision, the change goes through.
    let updated = bridge
        .call(
            "update_script",
            json!({ "id": id, "revision": 2, "sql": "SELECT * FROM orders WHERE NOT paid" }),
        )
        .unwrap();
    assert_eq!(updated["revision"], 3);
    assert_eq!(updated["changed_by"], "e2e-agent");

    // Delete: gone for the assistant, restorable for the user.
    let deleted = bridge
        .call("delete_script", json!({ "id": id, "revision": 3 }))
        .unwrap();
    assert_eq!(deleted, json!({ "deleted": id, "restorable": true }));
    assert_eq!(
        bridge.call("list_scripts", json!({})).unwrap(),
        json!({ "scripts": [] })
    );
    let restored = app
        .store
        .lock()
        .unwrap()
        .restore_script(SavedQueryId(id))
        .unwrap()
        .unwrap();
    assert_eq!(restored.sql, "SELECT * FROM orders WHERE NOT paid");

    // Bad arguments come back as an error the assistant can act on.
    let invalid = bridge
        .call("create_script", json!({ "name": "No SQL" }))
        .unwrap_err();
    assert!(invalid.contains("sql"), "{invalid}");

    // Access turned off: the socket is gone, and calls say so.
    app.server.stop();
    assert!(!socket.exists());
    let off = bridge.call("list_scripts", json!({})).unwrap_err();
    assert!(off.contains("not running"), "{off}");
    bridge.close();
}

#[test]
fn without_the_app_the_tools_are_listed_and_every_call_says_it_is_not_running() {
    let runtime = tempfile::tempdir().unwrap();
    let mut bridge = Bridge::start(runtime.path());
    let tools = bridge.request("tools/list", json!({}));
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 6);
    for tool in sextant_mcp::tools::TOOLS {
        let arguments = match tool {
            "read_script" | "delete_script" => json!({ "id": 1 }),
            "update_script" => json!({ "id": 1, "revision": 1, "sql": "SELECT 1" }),
            "create_script" => json!({ "name": "x", "sql": "SELECT 1" }),
            _ => json!({}),
        };
        let error = bridge.call(tool, arguments).unwrap_err();
        assert!(error.contains("not running"), "{tool}: {error}");
        assert!(error.contains("Set up AI assistant access"), "{error}");
    }
    // Nothing was created in the runtime directory.
    assert_eq!(std::fs::read_dir(runtime.path()).unwrap().count(), 0);
    bridge.close();
}
