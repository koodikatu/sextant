//! `sextant mcp`: the MCP server an MCP client starts, talking JSON-RPC over stdin and stdout.
//!
//! It answers the protocol's own requests (`initialize`, `ping`, `tools/list`) by itself, so a
//! client can list the tools even while the app is closed, and forwards each `tools/call` to the
//! running app over the socket ([`crate::ipc`]). It holds no state beyond the client's name,
//! which labels the scripts it creates. Nothing is logged: stdout carries the protocol, and a
//! script's text must not end up anywhere else.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::ipc::{self, CallError, PROTOCOL_VERSION, Request, Response};
use crate::jsonrpc::{self, INVALID_PARAMS, METHOD_NOT_FOUND, Message};
use crate::tools::{ErrorKind, ToolCall, ToolError, definitions};

/// The MCP revisions the bridge speaks, newest first. It answers in the client's revision when
/// it knows it, else in the newest.
pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// The label of scripts from a client that didn't give its name.
pub const UNNAMED_CLIENT: &str = "AI assistant";

/// What the bridge tells the client about itself when it connects.
fn instructions() -> String {
    format!(
        "{app} is the user's PostgreSQL client. Use these tools to put SQL scripts into {app} \
         for the user to review and run. {app} never runs SQL for you and returns no data from \
         any database.",
        app = sextant_core::APP_NAME
    )
}

/// The bridge's state: where the app listens, and who the client is.
#[derive(Debug)]
pub struct Bridge {
    socket: Option<PathBuf>,
    timeout: Duration,
    client: String,
}

impl Bridge {
    /// A bridge to the app listening on `socket`, which is `None` when its directory is unknown
    /// on this machine: every tool call then fails as if the app were not running.
    pub fn new(socket: Option<PathBuf>) -> Self {
        Self {
            socket,
            timeout: ipc::CALL_TIMEOUT,
            client: UNNAMED_CLIENT.to_owned(),
        }
    }

    /// Waits at most `timeout` for the app to answer a call.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The name the client gave itself.
    pub fn client(&self) -> &str {
        &self.client
    }

    /// Reads messages from `input` and writes responses to `output`, one per line, until
    /// `input` ends.
    pub fn run(&mut self, input: impl BufRead, mut output: impl Write) -> io::Result<()> {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Some(response) = self.handle(&line) {
                let mut text = serde_json::to_vec(&response)?;
                text.push(b'\n');
                output.write_all(&text)?;
                output.flush()?;
            }
        }
        Ok(())
    }

    /// The response to one line from the client, or `None` when it needs none.
    pub fn handle(&mut self, line: &str) -> Option<Value> {
        let (id, method, params) = match jsonrpc::parse(line) {
            Ok(Message::Request { id, method, params }) => (id, method, params),
            Ok(Message::Notification { .. } | Message::Response) => return None,
            Err(response) => return Some(response),
        };
        Some(match method.as_str() {
            "initialize" => jsonrpc::success(id, self.initialize(&params)),
            "ping" => jsonrpc::success(id, json!({})),
            "tools/list" => jsonrpc::success(id, json!({ "tools": definitions() })),
            "tools/call" => self.call_tool(id, params),
            _ => jsonrpc::error(id, METHOD_NOT_FOUND, "Method not found"),
        })
    }

    fn initialize(&mut self, params: &Map<String, Value>) -> Value {
        if let Some(name) = params
            .get("clientInfo")
            .and_then(|info| info.get("title").or_else(|| info.get("name")))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            self.client = name.chars().take(80).collect();
        }
        let requested = params.get("protocolVersion").and_then(Value::as_str);
        let version = PROTOCOL_VERSIONS
            .iter()
            .find(|known| Some(**known) == requested)
            .unwrap_or(&PROTOCOL_VERSIONS[0]);
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": {
                "name": crate::server_name(),
                "title": sextant_core::APP_NAME,
                "version": sextant_core::APP_VERSION,
            },
            "instructions": instructions(),
        })
    }

    fn call_tool(&self, id: Value, mut params: Map<String, Value>) -> Value {
        let Some(Value::String(name)) = params.remove("name") else {
            return jsonrpc::error(id, INVALID_PARAMS, "Missing the tool's name");
        };
        let call = match ToolCall::parse(&name, params.remove("arguments")) {
            Ok(call) => call,
            Err(err) if err.kind == ErrorKind::UnknownTool => {
                return jsonrpc::error(id, INVALID_PARAMS, &err.message);
            }
            Err(err) => return jsonrpc::success(id, tool_error(&err)),
        };
        let result = match self.forward(call) {
            Ok(value) => tool_result(value),
            Err(err) => tool_error(&err),
        };
        jsonrpc::success(id, result)
    }

    fn forward(&self, call: ToolCall) -> Result<Value, ToolError> {
        let socket = self.socket.as_deref().ok_or_else(ToolError::not_running)?;
        let request = Request {
            version: PROTOCOL_VERSION,
            client: self.client.clone(),
            call,
        };
        match ipc::call(socket, &request, self.timeout) {
            Ok(Response::Ok(value)) => Ok(value),
            Ok(Response::Err(err)) => Err(err),
            Err(CallError::NotListening(_)) => Err(ToolError::not_running()),
            Err(CallError::NoAnswer(err)) => Err(ToolError::unavailable(&format!(
                "it did not answer ({err}). Try again."
            ))),
        }
    }
}

/// A successful tool result: the value as text, for every client, and as structured content.
fn tool_result(value: Value) -> Value {
    let text = serde_json::to_string_pretty(&value).unwrap_or_default();
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": value,
        "isError": false,
    })
}

/// A failed tool call, as a result the assistant reads and can act on.
fn tool_error(err: &ToolError) -> Value {
    json!({
        "content": [{ "type": "text", "text": err.message }],
        "isError": true,
    })
}

/// Runs the bridge on this process's stdin and stdout, against the app's socket on this
/// machine. Returns when the client closes stdin.
pub fn run_stdio() -> io::Result<()> {
    Bridge::new(ipc::default_socket_path()).run(io::stdin().lock(), io::stdout().lock())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::{Listener, SOCKET_FILE};
    use std::sync::{Arc, Mutex};

    fn request(id: u64, method: &str, params: Value) -> String {
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
    }

    #[test]
    fn introduces_itself_and_lists_the_tools_without_the_app() {
        let mut bridge = Bridge::new(None);
        let response = bridge
            .handle(&request(
                1,
                "initialize",
                json!({
                    "protocolVersion": "2025-03-26",
                    "clientInfo": { "name": "claude-code", "title": "Claude Code" },
                    "capabilities": {}
                }),
            ))
            .unwrap();
        assert_eq!(response["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(response["result"]["serverInfo"]["name"], "sextant");
        assert_eq!(
            response["result"]["capabilities"]["tools"]["listChanged"],
            false
        );
        assert_eq!(bridge.client(), "Claude Code");

        // An unknown revision gets the newest.
        let response = bridge
            .handle(&request(
                2,
                "initialize",
                json!({"protocolVersion": "1999-01-01"}),
            ))
            .unwrap();
        assert_eq!(response["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);

        assert_eq!(
            bridge.handle(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
            None
        );
        assert_eq!(
            bridge.handle(&request(3, "ping", json!({}))).unwrap()["result"],
            json!({})
        );
        let tools = bridge.handle(&request(4, "tools/list", json!({}))).unwrap();
        assert_eq!(tools["result"]["tools"], json!(definitions()));
        assert_eq!(tools["id"], 4);
    }

    #[test]
    fn protocol_errors_are_responses() {
        let mut bridge = Bridge::new(None);
        let code = |response: Option<Value>| response.unwrap()["error"]["code"].as_i64().unwrap();
        assert_eq!(code(bridge.handle("nonsense")), jsonrpc::PARSE_ERROR);
        assert_eq!(
            code(bridge.handle(&request(1, "resources/list", json!({})))),
            METHOD_NOT_FOUND
        );
        assert_eq!(
            code(bridge.handle(&request(2, "tools/call", json!({})))),
            INVALID_PARAMS
        );
        assert_eq!(
            code(bridge.handle(&request(3, "tools/call", json!({"name": "run_sql"})))),
            INVALID_PARAMS
        );
        assert_eq!(
            bridge.handle(r#"{"jsonrpc":"2.0","id":9,"result":{}}"#),
            None
        );
    }

    #[test]
    fn a_call_without_the_app_says_it_is_not_running() {
        let dir = tempfile::tempdir().unwrap();
        for socket in [None, Some(dir.path().join(SOCKET_FILE))] {
            let mut bridge = Bridge::new(socket);
            let response = bridge
                .handle(&request(1, "tools/call", json!({"name": "list_scripts"})))
                .unwrap();
            assert_eq!(response["result"]["isError"], true);
            assert_eq!(
                response["result"]["content"][0]["text"],
                ToolError::not_running().message
            );
        }
    }

    #[test]
    fn invalid_arguments_are_a_tool_error_the_assistant_can_fix() {
        let mut bridge = Bridge::new(None);
        let response = bridge
            .handle(&request(
                1,
                "tools/call",
                json!({"name": "create_script", "arguments": {"name": "x"}}),
            ))
            .unwrap();
        assert_eq!(response["result"]["isError"], true);
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("sql"), "{text}");
    }

    #[test]
    fn forwards_calls_to_the_app_with_the_clients_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SOCKET_FILE);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorder = seen.clone();
        let _server = Listener::bind(&path)
            .unwrap()
            .serve(Arc::new(move |request: Request| {
                recorder.lock().unwrap().push(request.clone());
                match request.call {
                    ToolCall::ReadScript { id } => Response::Err(ToolError::not_found(id)),
                    _ => Response::Ok(json!({ "scripts": [] })),
                }
            }));
        let mut bridge = Bridge::new(Some(path)).with_timeout(Duration::from_secs(5));
        let input = [
            request(
                1,
                "initialize",
                json!({"clientInfo": {"name": "test-agent"}}),
            ),
            request(2, "tools/call", json!({"name": "list_scripts"})),
            String::new(),
            request(
                3,
                "tools/call",
                json!({"name": "read_script", "arguments": {"id": 5}}),
            ),
        ]
        .join("\n");
        let mut output = Vec::new();
        bridge.run(input.as_bytes(), &mut output).unwrap();
        let responses: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(responses.len(), 3);
        assert_eq!(responses[1]["result"]["isError"], false);
        assert_eq!(
            responses[1]["result"]["structuredContent"],
            json!({"scripts": []})
        );
        assert_eq!(responses[2]["result"]["isError"], true);
        assert_eq!(
            responses[2]["result"]["content"][0]["text"],
            ToolError::not_found(5).message
        );
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen.iter().all(|request| request.client == "test-agent"));
    }

    #[test]
    fn an_app_that_does_not_answer_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SOCKET_FILE);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let closer = std::thread::spawn(move || drop(listener.accept()));
        let mut bridge = Bridge::new(Some(path)).with_timeout(Duration::from_secs(5));
        let response = bridge
            .handle(&request(1, "tools/call", json!({"name": "list_scripts"})))
            .unwrap();
        closer.join().unwrap();
        assert_eq!(response["result"]["isError"], true);
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("did not answer"), "{text}");
    }
}
