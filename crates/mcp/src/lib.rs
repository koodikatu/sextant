//! How AI assistants reach Sextant's scripts through the Model Context Protocol (ADR 0024).
//!
//! ```text
//! MCP client ──stdio──▶ `sextant mcp` ──Unix socket──▶ the running app
//! (Claude Code, …)       (bridge)        (user only)     (owns the scripts)
//! ```
//!
//! - [`bridge`] is the small MCP server that an MCP client starts as `sextant mcp`. It speaks
//!   JSON-RPC over stdin and stdout ([`jsonrpc`]), describes the tools itself ([`tools`]) and
//!   forwards each tool call to the running app. It keeps no state.
//! - [`ipc`] is the link between the two processes: a Unix domain socket in a directory only the
//!   user can open. The app listens on it only while the user has turned assistant access on.
//!   Nothing listens on a network port.
//!
//! No tool runs SQL, and nothing a database returns is ever sent to an assistant: the tools only
//! create, read, change and delete scripts that assistants created, and list the saved
//! connections by name.

pub mod bridge;
pub mod ipc;
pub mod jsonrpc;
pub mod tools;

/// The name the bridge gives itself to MCP clients, and the name users give it in their client's
/// configuration.
pub fn server_name() -> String {
    sextant_core::APP_NAME.to_lowercase()
}

/// The command-line argument that starts the bridge: `sextant mcp`.
pub const COMMAND: &str = "mcp";

/// `value` with the keys of every object in alphabetical order, whatever order `serde_json`
/// keeps them in: for output people read and compare, such as snapshots and configuration.
pub fn sorted(value: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|key| (key.clone(), sorted(&map[key])))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn sorting_orders_keys_at_every_depth() {
        let value = json!({ "b": [{ "y": 1, "x": 2 }], "a": "s" });
        assert_eq!(
            super::sorted(&value).to_string(),
            r#"{"a":"s","b":[{"x":2,"y":1}]}"#
        );
    }
}
