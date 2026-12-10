//! The tools assistants call, as MCP describes them, their arguments and their results.
//!
//! Assistants read the descriptions to decide what to call and how, so they are part of the
//! interface: a snapshot test keeps every change to them visible in review.
//!
//! The tools only manage scripts that an assistant created. None of them runs SQL, and none
//! returns anything from a database, a host, a user name or a password.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The longest script name, in characters.
pub const MAX_NAME_CHARS: usize = 200;
/// The longest script description, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 2_000;
/// The largest script, in bytes of UTF-8.
pub const MAX_SQL_BYTES: usize = 1_000_000;

/// A tool call, with its arguments. The tool's name is the variant's name in snake case.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tool", content = "arguments", rename_all = "snake_case")]
pub enum ToolCall {
    /// Lists the saved connections a script can be written for.
    ListConnections {},
    /// Lists the scripts assistants created.
    ListScripts {},
    /// Reads one script, with its text.
    ReadScript {
        /// The script.
        id: i64,
    },
    /// Saves a new script and opens it in the app.
    CreateScript {
        /// Its name.
        name: String,
        /// Its text.
        sql: String,
        /// The id or name of the saved connection it is for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connection: Option<String>,
        /// What it does, and which values to change before running it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    /// Changes a script's text, name or description.
    UpdateScript {
        /// The script.
        id: i64,
        /// The revision the change is based on.
        revision: u64,
        /// The new text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sql: Option<String>,
        /// The new name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// The new description.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    /// Deletes a script. The user can restore it.
    DeleteScript {
        /// The script.
        id: i64,
        /// The revision the assistant last read, if it wants the deletion refused when the
        /// script has changed since.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<u64>,
    },
}

impl ToolCall {
    /// The call of the tool `name` with `arguments`, checked. `None` arguments are taken as
    /// none at all.
    pub fn parse(name: &str, arguments: Option<Value>) -> Result<Self, ToolError> {
        if !TOOLS.contains(&name) {
            return Err(ToolError::new(
                ErrorKind::UnknownTool,
                format!("There is no tool named {name}."),
            ));
        }
        let arguments = match arguments {
            None | Some(Value::Null) => json!({}),
            Some(arguments) => arguments,
        };
        let call: Self = serde_json::from_value(json!({ "tool": name, "arguments": arguments }))
            .map_err(|err| ToolError::invalid(format!("Invalid arguments for {name}: {err}.")))?;
        call.check()?;
        Ok(call)
    }

    /// The tool's name.
    pub fn name(&self) -> &'static str {
        match self {
            Self::ListConnections {} => LIST_CONNECTIONS,
            Self::ListScripts {} => LIST_SCRIPTS,
            Self::ReadScript { .. } => READ_SCRIPT,
            Self::CreateScript { .. } => CREATE_SCRIPT,
            Self::UpdateScript { .. } => UPDATE_SCRIPT,
            Self::DeleteScript { .. } => DELETE_SCRIPT,
        }
    }

    /// Checks the lengths and that an update changes something.
    pub fn check(&self) -> Result<(), ToolError> {
        match self {
            Self::CreateScript {
                name,
                sql,
                description,
                ..
            } => {
                check_name(name)?;
                check_sql(sql)?;
                description.as_deref().map(check_description).transpose()?;
            }
            Self::UpdateScript {
                sql,
                name,
                description,
                ..
            } => {
                if sql.is_none() && name.is_none() && description.is_none() {
                    return Err(ToolError::invalid(
                        "Nothing to change: give sql, name or description.".to_owned(),
                    ));
                }
                name.as_deref().map(check_name).transpose()?;
                sql.as_deref().map(check_sql).transpose()?;
                description.as_deref().map(check_description).transpose()?;
            }
            Self::ListConnections {}
            | Self::ListScripts {}
            | Self::ReadScript { .. }
            | Self::DeleteScript { .. } => {}
        }
        Ok(())
    }
}

fn check_name(name: &str) -> Result<(), ToolError> {
    if name.trim().is_empty() {
        return Err(ToolError::invalid("The name is empty.".to_owned()));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(ToolError::invalid(format!(
            "The name is longer than {MAX_NAME_CHARS} characters."
        )));
    }
    Ok(())
}

fn check_sql(sql: &str) -> Result<(), ToolError> {
    if sql.trim().is_empty() {
        return Err(ToolError::invalid("The SQL is empty.".to_owned()));
    }
    if sql.len() > MAX_SQL_BYTES {
        return Err(ToolError::invalid(format!(
            "The SQL is larger than {MAX_SQL_BYTES} bytes."
        )));
    }
    Ok(())
}

fn check_description(description: &str) -> Result<(), ToolError> {
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(ToolError::invalid(format!(
            "The description is longer than {MAX_DESCRIPTION_CHARS} characters."
        )));
    }
    Ok(())
}

/// The name of the tool that lists connections.
pub const LIST_CONNECTIONS: &str = "list_connections";
/// The name of the tool that lists scripts.
pub const LIST_SCRIPTS: &str = "list_scripts";
/// The name of the tool that reads a script.
pub const READ_SCRIPT: &str = "read_script";
/// The name of the tool that creates a script.
pub const CREATE_SCRIPT: &str = "create_script";
/// The name of the tool that changes a script.
pub const UPDATE_SCRIPT: &str = "update_script";
/// The name of the tool that deletes a script.
pub const DELETE_SCRIPT: &str = "delete_script";

/// Every tool, in the order they are listed.
pub const TOOLS: [&str; 6] = [
    LIST_CONNECTIONS,
    LIST_SCRIPTS,
    READ_SCRIPT,
    CREATE_SCRIPT,
    UPDATE_SCRIPT,
    DELETE_SCRIPT,
];

/// The tools as MCP's `tools/list` describes them: name, title, description, the JSON Schema of
/// the arguments, and the hints clients use to decide whether to ask the user first.
pub fn definitions() -> Vec<Value> {
    let id = json!({
        "type": "integer",
        "description": "The script's id, from create_script or list_scripts."
    });
    let revision = json!({
        "type": "integer",
        "minimum": 0,
        "description": "The script's revision when you last read or wrote it."
    });
    let name = json!({
        "type": "string",
        "maxLength": MAX_NAME_CHARS,
        "description": "A short name the user recognizes, such as \"Overdue orders\"."
    });
    let sql = json!({
        "type": "string",
        "description": "Plain PostgreSQL that runs as it is. Replace ORM or driver bind \
            parameters ($1, ?, :name, %(name)s) with example literal values."
    });
    let description = json!({
        "type": "string",
        "maxLength": MAX_DESCRIPTION_CHARS,
        "description": "What the script does, and which example values to change before \
            running it."
    });
    let no_arguments = json!({ "type": "object", "properties": {}, "additionalProperties": false });
    vec![
        tool(
            LIST_CONNECTIONS,
            "List connections",
            "List the database connections saved in Sextant, the user's PostgreSQL client: \
             each one's id, name, environment (development, staging, production or none) and \
             whether it is read-only. Hosts, user names and passwords are never included. Use \
             a name or id as create_script's connection.",
            no_arguments.clone(),
            Hints::READ,
        ),
        tool(
            LIST_SCRIPTS,
            "List scripts",
            "List the SQL scripts that AI assistants saved in Sextant, without their text: id, \
             name, description, connection, revision and which assistant created or last \
             changed each. Scripts the user wrote are not listed.",
            no_arguments,
            Hints::READ,
        ),
        tool(
            READ_SCRIPT,
            "Read a script",
            "Read a script an AI assistant saved in Sextant, with its current SQL and revision. \
             The user may have edited it since you wrote it: read it before changing it.",
            json!({
                "type": "object",
                "properties": { "id": id },
                "required": ["id"]
            }),
            Hints::READ,
        ),
        tool(
            CREATE_SCRIPT,
            "Create a script",
            "Save a SQL script in Sextant, the user's PostgreSQL client. It opens in a \
             background tab, labelled with your name, for the user to review and run: Sextant \
             never runs SQL for you and returns no results. Write plain PostgreSQL that runs as \
             it is: replace ORM or driver bind parameters ($1, ?, :name, %(name)s) with example \
             literal values, and say in the description which values to change. Returns the \
             script's id and revision.",
            json!({
                "type": "object",
                "properties": {
                    "name": name,
                    "sql": sql,
                    "connection": {
                        "type": "string",
                        "description": "The id or name of a connection from list_connections, \
                            for the script to run on. Leave it out to let the user choose."
                    },
                    "description": description
                },
                "required": ["name", "sql"]
            }),
            Hints::WRITE,
        ),
        tool(
            UPDATE_SCRIPT,
            "Change a script",
            "Change the SQL, name or description of a script an AI assistant saved in Sextant. \
             Give the revision you last read or wrote: if the script changed since (the user \
             may have edited it), nothing is changed and you get the current revision; read it \
             again and apply your change to the current text. The change shows in the user's \
             open tab and can be undone there in one step. Returns the new revision.",
            json!({
                "type": "object",
                "properties": {
                    "id": id,
                    "revision": revision,
                    "sql": sql,
                    "name": name,
                    "description": description
                },
                "required": ["id", "revision"]
            }),
            Hints::UPDATE,
        ),
        tool(
            DELETE_SCRIPT,
            "Delete a script",
            "Delete a script an AI assistant saved in Sextant. The user can restore it from \
             Sextant. Give the revision you last read to have the deletion refused if the \
             script changed since.",
            json!({
                "type": "object",
                "properties": { "id": id, "revision": revision },
                "required": ["id"]
            }),
            Hints::DELETE,
        ),
    ]
}

/// MCP's tool annotations.
#[derive(Clone, Copy)]
struct Hints {
    read_only: bool,
    destructive: bool,
    idempotent: bool,
}

impl Hints {
    const READ: Self = Self {
        read_only: true,
        destructive: false,
        idempotent: true,
    };
    const WRITE: Self = Self {
        read_only: false,
        destructive: false,
        idempotent: false,
    };
    const UPDATE: Self = Self {
        read_only: false,
        destructive: true,
        idempotent: false,
    };
    const DELETE: Self = Self {
        read_only: false,
        destructive: true,
        idempotent: true,
    };
}

fn tool(name: &str, title: &str, description: &str, schema: Value, hints: Hints) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": schema,
        "annotations": {
            "title": title,
            "readOnlyHint": hints.read_only,
            "destructiveHint": hints.destructive,
            "idempotentHint": hints.idempotent,
            // The tools reach only the user's own Sextant, never the outside world.
            "openWorldHint": false
        }
    })
}

/// A saved connection, as assistants see it: nothing that locates or opens the database.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionSummary {
    /// The connection's stable id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// `development`, `staging` or `production`, when it is tagged.
    pub environment: Option<String>,
    /// Whether it only reads.
    pub read_only: bool,
}

/// A script, as assistants see it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptSummary {
    /// The script's id.
    pub id: i64,
    /// Its name.
    pub name: String,
    /// What it does.
    pub description: Option<String>,
    /// The name of the connection it is for, if any.
    pub connection: Option<String>,
    /// Its revision: it goes up with every change, by the user or an assistant.
    pub revision: u64,
    /// The assistant that created it.
    pub created_by: String,
    /// The assistant that changed it last, or `None` when the last change was the user's or it
    /// is unchanged.
    pub changed_by: Option<String>,
    /// Its text, in `read_script` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sql: Option<String>,
}

/// Why a tool call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The app is not running, or its assistant access is off, so nothing listens.
    NotRunning,
    /// The app is running, but the user turned assistant access off.
    AccessOff,
    /// There is no tool by that name.
    UnknownTool,
    /// The arguments are missing, of the wrong type or too long.
    InvalidArguments,
    /// No script an assistant may see has that id.
    NotFound,
    /// The script changed since the revision the call is based on.
    Conflict,
    /// The app couldn't do it: its storage is not available, or it didn't answer.
    Unavailable,
}

/// A failed tool call: what kind of failure, and a message the assistant can act on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct ToolError {
    /// The kind of failure.
    pub kind: ErrorKind,
    /// What happened and what to do, for the assistant.
    pub message: String,
}

impl ToolError {
    /// An error of `kind` with `message`.
    pub fn new(kind: ErrorKind, message: String) -> Self {
        Self { kind, message }
    }

    /// The arguments are not valid.
    pub fn invalid(message: String) -> Self {
        Self::new(ErrorKind::InvalidArguments, message)
    }

    /// Nothing listens: the app is not running, or the user hasn't turned access on.
    pub fn not_running() -> Self {
        Self::new(
            ErrorKind::NotRunning,
            format!(
                "{app} is not running, or its AI assistant access is turned off. Ask the user to \
                 start {app} and run \"Set up AI assistant access\" from its command palette.",
                app = sextant_core::APP_NAME
            ),
        )
    }

    /// The user turned access off.
    pub fn access_off() -> Self {
        Self::new(
            ErrorKind::AccessOff,
            format!(
                "AI assistant access is turned off in {app}. Ask the user to run \"Set up AI \
                 assistant access\" from {app}'s command palette.",
                app = sextant_core::APP_NAME
            ),
        )
    }

    /// No script an assistant may see has the id `id`.
    pub fn not_found(id: i64) -> Self {
        Self::new(
            ErrorKind::NotFound,
            format!(
                "There is no script with id {id}. It may have been deleted. Use list_scripts to \
                 see the scripts you can change."
            ),
        )
    }

    /// The script changed since `base`: it is at `current` now.
    pub fn conflict(base: u64, current: u64) -> Self {
        Self::new(
            ErrorKind::Conflict,
            format!(
                "The script changed since revision {base}, probably because the user edited \
                 it: it is at revision {current} now. Nothing was changed. Read it again with \
                 read_script and apply your change to the current text."
            ),
        )
    }

    /// The app couldn't do it, because of `reason`.
    pub fn unavailable(reason: &str) -> Self {
        Self::new(
            ErrorKind::Unavailable,
            format!(
                "{app} could not do it: {reason}",
                app = sextant_core::APP_NAME
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn the_tool_list_is_stable() {
        let listed = serde_json::to_string_pretty(&crate::sorted(&json!(definitions()))).unwrap();
        insta::assert_snapshot!(listed);
    }

    #[test]
    fn every_tool_is_listed_in_order_with_a_schema() {
        let names: Vec<_> = definitions()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(names, TOOLS);
        for tool in definitions() {
            assert_eq!(tool["inputSchema"]["type"], "object", "{}", tool["name"]);
            assert_eq!(tool["annotations"]["openWorldHint"], false);
        }
        let hints = |name: &str| {
            let tool = definitions()
                .into_iter()
                .find(|tool| tool["name"] == name)
                .unwrap();
            (
                tool["annotations"]["readOnlyHint"].as_bool().unwrap(),
                tool["annotations"]["destructiveHint"].as_bool().unwrap(),
            )
        };
        assert_eq!(hints(LIST_SCRIPTS), (true, false));
        assert_eq!(hints(CREATE_SCRIPT), (false, false));
        assert_eq!(hints(UPDATE_SCRIPT), (false, true));
        assert_eq!(hints(DELETE_SCRIPT), (false, true));
    }

    #[test]
    fn parses_calls() {
        assert_eq!(
            ToolCall::parse(LIST_CONNECTIONS, None).unwrap(),
            ToolCall::ListConnections {}
        );
        assert_eq!(
            ToolCall::parse(LIST_SCRIPTS, Some(json!({"extra": 1}))).unwrap(),
            ToolCall::ListScripts {}
        );
        assert_eq!(
            ToolCall::parse(
                CREATE_SCRIPT,
                Some(json!({"name": "Overdue", "sql": "SELECT 1", "connection": "Local"}))
            )
            .unwrap(),
            ToolCall::CreateScript {
                name: "Overdue".into(),
                sql: "SELECT 1".into(),
                connection: Some("Local".into()),
                description: None,
            }
        );
        let update = ToolCall::parse(
            UPDATE_SCRIPT,
            Some(json!({"id": 4, "revision": 2, "sql": "SELECT 2"})),
        )
        .unwrap();
        assert_eq!(update.name(), UPDATE_SCRIPT);
        assert_eq!(
            ToolCall::parse(DELETE_SCRIPT, Some(json!({"id": 4})))
                .unwrap()
                .name(),
            DELETE_SCRIPT
        );
        assert_eq!(
            ToolCall::parse(READ_SCRIPT, Some(json!({"id": 4})))
                .unwrap()
                .name(),
            READ_SCRIPT
        );
    }

    #[test]
    fn refuses_bad_calls_with_a_reason() {
        let kind = |name: &str, args: Value| ToolCall::parse(name, Some(args)).unwrap_err().kind;
        assert_eq!(kind("run_sql", json!({})), ErrorKind::UnknownTool);
        assert_eq!(kind(READ_SCRIPT, json!({})), ErrorKind::InvalidArguments);
        assert_eq!(
            kind(READ_SCRIPT, json!({"id": "x"})),
            ErrorKind::InvalidArguments
        );
        assert_eq!(
            kind(CREATE_SCRIPT, json!({"name": " ", "sql": "SELECT 1"})),
            ErrorKind::InvalidArguments
        );
        assert_eq!(
            kind(CREATE_SCRIPT, json!({"name": "a", "sql": "\n"})),
            ErrorKind::InvalidArguments
        );
        assert_eq!(
            kind(
                CREATE_SCRIPT,
                json!({"name": "a".repeat(MAX_NAME_CHARS + 1), "sql": "SELECT 1"})
            ),
            ErrorKind::InvalidArguments
        );
        assert_eq!(
            kind(
                CREATE_SCRIPT,
                json!({"name": "a", "sql": "x".repeat(MAX_SQL_BYTES + 1)})
            ),
            ErrorKind::InvalidArguments
        );
        assert_eq!(
            kind(
                CREATE_SCRIPT,
                json!({"name": "a", "sql": "SELECT 1", "description": "d".repeat(MAX_DESCRIPTION_CHARS + 1)})
            ),
            ErrorKind::InvalidArguments
        );
        let nothing = ToolCall::parse(UPDATE_SCRIPT, Some(json!({"id": 1, "revision": 1})));
        assert!(nothing.unwrap_err().message.contains("Nothing to change"));
        assert_eq!(
            kind(UPDATE_SCRIPT, json!({"id": 1, "revision": 1, "name": ""})),
            ErrorKind::InvalidArguments
        );
    }

    #[test]
    fn errors_tell_the_assistant_what_to_do() {
        assert!(
            ToolError::not_running()
                .message
                .contains("Set up AI assistant access")
        );
        assert!(ToolError::access_off().message.contains("turned off"));
        assert!(ToolError::not_found(9).message.contains("id 9"));
        let conflict = ToolError::conflict(2, 3);
        assert_eq!(conflict.kind, ErrorKind::Conflict);
        assert!(conflict.to_string().contains("revision 3"));
        assert!(
            ToolError::unavailable("the disk is full")
                .message
                .ends_with("the disk is full")
        );
    }

    fn call() -> impl Strategy<Value = ToolCall> {
        let text = "[ -~]{1,20}";
        prop_oneof![
            Just(ToolCall::ListConnections {}),
            Just(ToolCall::ListScripts {}),
            any::<i64>().prop_map(|id| ToolCall::ReadScript { id }),
            (
                text,
                text,
                proptest::option::of(text),
                proptest::option::of(text)
            )
                .prop_map(|(name, sql, connection, description)| {
                    ToolCall::CreateScript {
                        name,
                        sql,
                        connection,
                        description,
                    }
                }),
            (
                any::<i64>(),
                any::<u64>(),
                proptest::option::of(text),
                proptest::option::of(text),
                proptest::option::of(text)
            )
                .prop_map(|(id, revision, sql, name, description)| {
                    ToolCall::UpdateScript {
                        id,
                        revision,
                        sql,
                        name,
                        description,
                    }
                }),
            (any::<i64>(), proptest::option::of(any::<u64>()))
                .prop_map(|(id, revision)| ToolCall::DeleteScript { id, revision }),
        ]
    }

    proptest! {
        #[test]
        fn calls_round_trip_through_json(call in call()) {
            let text = serde_json::to_string(&call).unwrap();
            prop_assert_eq!(serde_json::from_str::<ToolCall>(&text).unwrap(), call.clone());
            // And through the arguments an MCP client sends.
            let value = serde_json::to_value(&call).unwrap();
            let parsed: ToolCall = serde_json::from_value(json!({
                "tool": call.name(),
                "arguments": value.get("arguments").cloned().unwrap_or(json!({})),
            }))
            .unwrap();
            prop_assert_eq!(parsed, call);
        }
    }
}
