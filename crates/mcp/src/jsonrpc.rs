//! JSON-RPC 2.0 messages, as MCP's stdio transport carries them: one JSON object per line.
//!
//! The bridge only answers: it receives requests and notifications from the client and sends
//! responses. Batches are not part of MCP since its 2025-06-18 revision and are refused.

use serde_json::{Map, Value, json};

/// The line could not be parsed as JSON.
pub const PARSE_ERROR: i64 = -32700;
/// The JSON is not a valid request.
pub const INVALID_REQUEST: i64 = -32600;
/// The method does not exist.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// The method's parameters are not valid.
pub const INVALID_PARAMS: i64 = -32602;

/// A message received from the client.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    /// A request, which needs a response with the same `id`.
    Request {
        /// The request's identity: a number or a string.
        id: Value,
        /// The method called.
        method: String,
        /// Its parameters: an object, empty when the request had none.
        params: Map<String, Value>,
    },
    /// A notification, which gets no response.
    Notification {
        /// The method.
        method: String,
        /// Its parameters: an object, empty when it had none.
        params: Map<String, Value>,
    },
    /// A response to a request. The bridge sends no requests, so it ignores them.
    Response,
}

impl Message {
    /// The message as JSON, as a client sends it.
    pub fn to_value(&self) -> Value {
        match self {
            Self::Request { id, method, params } => {
                json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
            }
            Self::Notification { method, params } => {
                json!({ "jsonrpc": "2.0", "method": method, "params": params })
            }
            Self::Response => json!({ "jsonrpc": "2.0", "id": 0, "result": {} }),
        }
    }
}

/// Reads one line from the client. An invalid message gives the error response to send back.
pub fn parse(line: &str) -> Result<Message, Value> {
    let value: Value =
        serde_json::from_str(line).map_err(|_| error(Value::Null, PARSE_ERROR, "Parse error"))?;
    let Value::Object(mut object) = value else {
        return Err(error(Value::Null, INVALID_REQUEST, "Invalid request"));
    };
    let id = object.remove("id");
    let invalid = |id: &Option<Value>| {
        let id = id.clone().filter(valid_id).unwrap_or(Value::Null);
        error(id, INVALID_REQUEST, "Invalid request")
    };
    if object.get("jsonrpc") != Some(&Value::from("2.0")) {
        return Err(invalid(&id));
    }
    let Some(method) = object.remove("method") else {
        // Only a response has no method.
        return if object.contains_key("result") || object.contains_key("error") {
            Ok(Message::Response)
        } else {
            Err(invalid(&id))
        };
    };
    let Value::String(method) = method else {
        return Err(invalid(&id));
    };
    let params = match object.remove("params") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(params)) => params,
        Some(_) => return Err(invalid(&id)),
    };
    match id {
        None => Ok(Message::Notification { method, params }),
        Some(id) if valid_id(&id) => Ok(Message::Request { id, method, params }),
        Some(_) => Err(invalid(&id)),
    }
}

/// Whether `id` can identify a request: MCP allows a string or a number, never `null`.
fn valid_id(id: &Value) -> bool {
    matches!(id, Value::String(_) | Value::Number(_))
}

/// The response that answers the request `id` with `result`.
pub fn success(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// The response that answers the request `id` with an error.
pub fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn object(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            other => panic!("not an object: {other}"),
        }
    }

    #[test]
    fn reads_requests_and_notifications() {
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#).unwrap(),
            Message::Request {
                id: json!(1),
                method: "tools/list".into(),
                params: Map::new(),
            }
        );
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","method":"notifications/initialized","params":null}"#)
                .unwrap(),
            Message::Notification {
                method: "notifications/initialized".into(),
                params: Map::new(),
            }
        );
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","id":"a","result":{}}"#).unwrap(),
            Message::Response
        );
    }

    #[test]
    fn refuses_what_is_not_a_request() {
        let code = |line: &str| parse(line).unwrap_err()["error"]["code"].as_i64().unwrap();
        assert_eq!(code("{"), PARSE_ERROR);
        assert_eq!(code("[]"), INVALID_REQUEST);
        assert_eq!(code(r#"{"id":1,"method":"ping"}"#), INVALID_REQUEST);
        assert_eq!(code(r#"{"jsonrpc":"2.0","id":1}"#), INVALID_REQUEST);
        assert_eq!(
            code(r#"{"jsonrpc":"2.0","id":1,"method":3}"#),
            INVALID_REQUEST
        );
        assert_eq!(
            code(r#"{"jsonrpc":"2.0","id":1,"method":"x","params":[1]}"#),
            INVALID_REQUEST
        );
        assert_eq!(
            code(r#"{"jsonrpc":"2.0","id":null,"method":"x"}"#),
            INVALID_REQUEST
        );
        // The error keeps a usable id, so the client can match it.
        assert_eq!(
            parse(r#"{"jsonrpc":"1.0","id":7,"method":"x"}"#).unwrap_err()["id"],
            json!(7)
        );
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","id":[1],"method":"x"}"#).unwrap_err()["id"],
            Value::Null
        );
    }

    #[test]
    fn writes_responses() {
        assert_eq!(
            success(json!(3), json!({"ok": true})),
            json!({"jsonrpc": "2.0", "id": 3, "result": {"ok": true}})
        );
        assert_eq!(
            error(json!("x"), METHOD_NOT_FOUND, "Method not found"),
            json!({"jsonrpc": "2.0", "id": "x", "error": {"code": -32601, "message": "Method not found"}})
        );
        assert_eq!(
            parse(&Message::Response.to_value().to_string()),
            Ok(Message::Response)
        );
    }

    fn id() -> impl Strategy<Value = Value> {
        prop_oneof![
            any::<i64>().prop_map(Value::from),
            "[ -~]{0,12}".prop_map(Value::from),
        ]
    }

    fn params() -> impl Strategy<Value = Map<String, Value>> {
        proptest::collection::btree_map("[a-z]{1,6}", "[ -~]{0,8}", 0..4).prop_map(|map| {
            object(Value::Object(
                map.into_iter().map(|(k, v)| (k, Value::from(v))).collect(),
            ))
        })
    }

    proptest! {
        #[test]
        fn requests_round_trip(id in id(), method in "[a-z/]{1,20}", params in params()) {
            let message = Message::Request { id, method, params };
            prop_assert_eq!(parse(&message.to_value().to_string()), Ok(message));
        }

        #[test]
        fn notifications_round_trip(method in "[a-z/]{1,20}", params in params()) {
            let message = Message::Notification { method, params };
            prop_assert_eq!(parse(&message.to_value().to_string()), Ok(message));
        }

        #[test]
        fn any_line_gives_a_message_or_an_error_response(line in "\\PC{0,60}") {
            if let Err(response) = parse(&line) {
                prop_assert_eq!(&response["jsonrpc"], "2.0");
                prop_assert!(response["error"]["code"].is_i64());
            }
        }
    }
}
