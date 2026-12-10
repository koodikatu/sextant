//! What each tool does: plain functions over the query store, without the UI, so they run off
//! the UI thread and are tested on their own.
//!
//! An assistant only ever sees and changes scripts assistants created. Connections are listed
//! by id, name, environment and read-only flag, and nothing else: no host, user or password.
//! Nothing here runs SQL.

use std::time::SystemTime;

use serde_json::{Value, json};
use sextant_core::connection::{ConnectionProfile, Environment, ProfileId};
use sextant_mcp::tools::{ConnectionSummary, ScriptSummary, ToolCall, ToolError};
use sextant_store::queries::{
    NewScript, QueryStore, QueryStoreError, SavedQuery, SavedQueryId, ScriptChange, ScriptError,
};

/// A saved connection, as much of it as the tools use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownConnection {
    /// Its id.
    pub id: ProfileId,
    /// Its name.
    pub name: String,
    /// Its environment tag.
    pub environment: Option<Environment>,
    /// Whether it only reads.
    pub read_only: bool,
}

impl KnownConnection {
    /// The parts of `profile`, saved as `id`, that the tools use.
    pub fn of(id: &ProfileId, profile: &ConnectionProfile) -> Self {
        Self {
            id: id.clone(),
            name: profile.name.clone(),
            environment: profile.environment,
            read_only: profile.read_only,
        }
    }
}

/// A change to the scripts that the app shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// The assistant created this script.
    Created(SavedQuery),
    /// The assistant changed this script; it is shown as it is now.
    Updated(SavedQuery),
    /// The assistant deleted this script; it is shown as it was.
    Deleted(SavedQuery),
}

/// What a successful tool call returns, and what it changed.
#[derive(Clone, Debug, PartialEq)]
pub struct Executed {
    /// The result for the assistant: a JSON object.
    pub result: Value,
    /// The change to show, if the call changed anything.
    pub change: Option<Change>,
}

impl Executed {
    fn read(result: Value) -> Self {
        Self {
            result,
            change: None,
        }
    }
}

/// Runs `call` for the assistant `client` against `store`. `connections` are the saved
/// connections; `now` is when a deleted script counts as deleted.
pub fn execute(
    store: &mut QueryStore,
    client: &str,
    call: ToolCall,
    connections: &[KnownConnection],
    now: SystemTime,
) -> Result<Executed, ToolError> {
    call.check()?;
    match call {
        ToolCall::ListConnections {} => {
            let listed: Vec<ConnectionSummary> = connections
                .iter()
                .map(|connection| ConnectionSummary {
                    id: connection.id.as_str().to_owned(),
                    name: connection.name.clone(),
                    environment: connection
                        .environment
                        .map(|environment| environment.key().to_owned()),
                    read_only: connection.read_only,
                })
                .collect();
            Ok(Executed::read(json!({ "connections": listed })))
        }
        ToolCall::ListScripts {} => {
            let scripts: Vec<ScriptSummary> = store
                .assistant_scripts()
                .map_err(unavailable)?
                .iter()
                .map(|script| summary(script, connections, false))
                .collect();
            Ok(Executed::read(json!({ "scripts": scripts })))
        }
        ToolCall::ReadScript { id } => {
            let script = store
                .assistant_script(SavedQueryId(id))
                .map_err(unavailable)?
                .ok_or_else(|| ToolError::not_found(id))?;
            Ok(Executed::read(to_value(&summary(
                &script,
                connections,
                true,
            ))))
        }
        ToolCall::CreateScript {
            name,
            sql,
            connection,
            description,
        } => {
            let connection = connection
                .map(|wanted| resolve(&wanted, connections))
                .transpose()?;
            let script = store
                .create_script(&NewScript {
                    name: name.trim().to_owned(),
                    sql,
                    description,
                    connection,
                    client: client.to_owned(),
                })
                .map_err(unavailable)?;
            Ok(Executed {
                result: to_value(&summary(&script, connections, false)),
                change: Some(Change::Created(script)),
            })
        }
        ToolCall::UpdateScript {
            id,
            revision,
            sql,
            name,
            description,
        } => {
            let change = ScriptChange {
                sql,
                name: name.map(|name| name.trim().to_owned()),
                description,
            };
            let script = store
                .update_script(SavedQueryId(id), revision, &change, client)
                .map_err(|err| script_error(err, id, revision))?;
            Ok(Executed {
                result: to_value(&summary(&script, connections, false)),
                change: Some(Change::Updated(script)),
            })
        }
        ToolCall::DeleteScript { id, revision } => {
            let script = store
                .delete_script(SavedQueryId(id), revision, now)
                .map_err(|err| script_error(err, id, revision.unwrap_or_default()))?;
            Ok(Executed {
                result: json!({ "deleted": id, "restorable": true }),
                change: Some(Change::Deleted(script)),
            })
        }
    }
}

/// The connection `wanted` names: its id, or its name ignoring case.
fn resolve(wanted: &str, connections: &[KnownConnection]) -> Result<ProfileId, ToolError> {
    let wanted = wanted.trim();
    connections
        .iter()
        .find(|connection| connection.id.as_str() == wanted)
        .or_else(|| {
            connections
                .iter()
                .find(|connection| connection.name.to_lowercase() == wanted.to_lowercase())
        })
        .map(|connection| connection.id.clone())
        .ok_or_else(|| {
            ToolError::invalid(format!(
                "There is no connection named {wanted}. Use list_connections to see them, or \
                 leave the connection out to let the user choose."
            ))
        })
}

/// `script` as the assistant sees it, with its text when `with_sql`.
fn summary(script: &SavedQuery, connections: &[KnownConnection], with_sql: bool) -> ScriptSummary {
    let connection = script.connection.as_ref().and_then(|id| {
        connections
            .iter()
            .find(|connection| &connection.id == id)
            .map(|connection| connection.name.clone())
    });
    ScriptSummary {
        id: script.id.0,
        name: script.name.clone(),
        description: script.description.clone(),
        connection,
        revision: script.revision,
        created_by: script.created_by.clone().unwrap_or_default(),
        changed_by: script.changed_by.clone(),
        sql: with_sql.then(|| script.sql.clone()),
    }
}

fn to_value(summary: &ScriptSummary) -> Value {
    serde_json::to_value(summary).unwrap_or_else(|_| json!({}))
}

fn unavailable(err: QueryStoreError) -> ToolError {
    tracing::warn!(%err, "an assistant's call could not be answered");
    ToolError::unavailable("its script storage failed. Try again.")
}

fn script_error(err: ScriptError, id: i64, base: u64) -> ToolError {
    match err {
        ScriptError::NotFound => ToolError::not_found(id),
        ScriptError::Conflict { current } => ToolError::conflict(base, current),
        ScriptError::Store(err) => unavailable(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sextant_mcp::tools::ErrorKind;
    use sextant_store::queries::NewSavedQuery;
    use std::time::UNIX_EPOCH;

    fn connections() -> Vec<KnownConnection> {
        let mut prod = ConnectionProfile::new("Shop prod", "db.example.test");
        prod.environment = Some(Environment::Production);
        prod.read_only = true;
        prod.user = String::from("app_user");
        let dev = ConnectionProfile::new("Local dev", "localhost");
        vec![
            KnownConnection::of(&ProfileId::new("prod-id"), &prod),
            KnownConnection::of(&ProfileId::new("dev-id"), &dev),
        ]
    }

    fn run(store: &mut QueryStore, call: ToolCall) -> Result<Executed, ToolError> {
        execute(store, "Claude Code", call, &connections(), UNIX_EPOCH)
    }

    fn create(store: &mut QueryStore, name: &str, sql: &str) -> i64 {
        let executed = run(
            store,
            ToolCall::CreateScript {
                name: name.into(),
                sql: sql.into(),
                connection: Some("shop PROD".into()),
                description: Some("Change the date".into()),
            },
        )
        .unwrap();
        executed.result["id"].as_i64().unwrap()
    }

    #[test]
    fn lists_connections_without_hosts_users_or_secrets() {
        let mut store = QueryStore::open_in_memory().unwrap();
        let listed = run(&mut store, ToolCall::ListConnections {}).unwrap();
        assert_eq!(listed.change, None);
        assert_eq!(
            listed.result,
            json!({ "connections": [
                { "id": "prod-id", "name": "Shop prod", "environment": "production", "read_only": true },
                { "id": "dev-id", "name": "Local dev", "environment": null, "read_only": false },
            ]})
        );
        let text = listed.result.to_string();
        for private in ["db.example.test", "localhost", "app_user", "5432"] {
            assert!(!text.contains(private), "{private} leaked: {text}");
        }
    }

    #[test]
    fn creates_reads_lists_updates_and_deletes_a_script() {
        let mut store = QueryStore::open_in_memory().unwrap();
        let created = run(
            &mut store,
            ToolCall::CreateScript {
                name: "  Overdue orders ".into(),
                sql: "SELECT * FROM orders WHERE due < '2026-01-01'".into(),
                connection: Some("prod-id".into()),
                description: None,
            },
        )
        .unwrap();
        let Some(Change::Created(script)) = &created.change else {
            panic!("no change: {created:?}");
        };
        assert_eq!(script.name, "Overdue orders");
        assert_eq!(script.connection, Some(ProfileId::new("prod-id")));
        assert_eq!(script.created_by.as_deref(), Some("Claude Code"));
        let id = script.id.0;
        assert_eq!(created.result["revision"], 1);
        assert_eq!(created.result["connection"], "Shop prod");
        assert!(created.result.get("sql").is_none());

        let read = run(&mut store, ToolCall::ReadScript { id }).unwrap();
        assert_eq!(read.change, None);
        assert_eq!(
            read.result["sql"],
            "SELECT * FROM orders WHERE due < '2026-01-01'"
        );

        let listed = run(&mut store, ToolCall::ListScripts {}).unwrap();
        assert_eq!(listed.result["scripts"].as_array().unwrap().len(), 1);
        assert!(listed.result["scripts"][0].get("sql").is_none());

        let updated = run(
            &mut store,
            ToolCall::UpdateScript {
                id,
                revision: 1,
                sql: Some("SELECT 2".into()),
                name: Some("Overdue ".into()),
                description: None,
            },
        )
        .unwrap();
        assert_eq!(updated.result["revision"], 2);
        assert_eq!(updated.result["changed_by"], "Claude Code");
        let Some(Change::Updated(script)) = &updated.change else {
            panic!("no change: {updated:?}");
        };
        assert_eq!(
            (script.sql.as_str(), script.name.as_str()),
            ("SELECT 2", "Overdue")
        );

        let deleted = run(
            &mut store,
            ToolCall::DeleteScript {
                id,
                revision: Some(2),
            },
        )
        .unwrap();
        assert_eq!(deleted.result, json!({ "deleted": id, "restorable": true }));
        assert!(matches!(deleted.change, Some(Change::Deleted(_))));
        assert_eq!(
            run(&mut store, ToolCall::ReadScript { id })
                .unwrap_err()
                .kind,
            ErrorKind::NotFound
        );
        assert_eq!(store.deleted_scripts().unwrap().len(), 1);
    }

    #[test]
    fn the_users_own_queries_are_never_listed_read_or_changed() {
        let mut store = QueryStore::open_in_memory().unwrap();
        let mine = store
            .save_query(&NewSavedQuery {
                name: "Mine".into(),
                sql: "SELECT salary FROM staff".into(),
                tags: Vec::new(),
                connection: None,
            })
            .unwrap();
        create(&mut store, "Theirs", "SELECT 1");
        let listed = run(&mut store, ToolCall::ListScripts {}).unwrap();
        assert!(!listed.result.to_string().contains("salary"));
        assert_eq!(listed.result["scripts"].as_array().unwrap().len(), 1);
        let id = mine.id.0;
        for call in [
            ToolCall::ReadScript { id },
            ToolCall::UpdateScript {
                id,
                revision: 1,
                sql: Some("DELETE FROM staff".into()),
                name: None,
                description: None,
            },
            ToolCall::DeleteScript { id, revision: None },
        ] {
            assert_eq!(run(&mut store, call).unwrap_err().kind, ErrorKind::NotFound);
        }
        assert_eq!(
            store.saved_query(mine.id).unwrap().unwrap().sql,
            "SELECT salary FROM staff"
        );
    }

    #[test]
    fn an_update_on_an_old_revision_is_a_conflict_and_changes_nothing() {
        let mut store = QueryStore::open_in_memory().unwrap();
        let id = create(&mut store, "Report", "SELECT 1");
        store
            .save_script_text(SavedQueryId(id), "SELECT 1 -- typed by the user")
            .unwrap();
        let err = run(
            &mut store,
            ToolCall::UpdateScript {
                id,
                revision: 1,
                sql: Some("SELECT 2".into()),
                name: None,
                description: None,
            },
        )
        .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Conflict);
        assert!(err.message.contains("revision 2"), "{}", err.message);
        assert_eq!(
            store.saved_query(SavedQueryId(id)).unwrap().unwrap().sql,
            "SELECT 1 -- typed by the user"
        );
        let err = run(
            &mut store,
            ToolCall::DeleteScript {
                id,
                revision: Some(1),
            },
        )
        .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Conflict);
    }

    #[test]
    fn bad_arguments_are_refused() {
        let mut store = QueryStore::open_in_memory().unwrap();
        let err = run(
            &mut store,
            ToolCall::CreateScript {
                name: "x".into(),
                sql: "SELECT 1".into(),
                connection: Some("staging".into()),
                description: None,
            },
        )
        .unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidArguments);
        assert!(err.message.contains("list_connections"));
        let err = run(
            &mut store,
            ToolCall::UpdateScript {
                id: 1,
                revision: 1,
                sql: None,
                name: None,
                description: None,
            },
        )
        .unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidArguments);
        assert!(store.saved_queries().unwrap().is_empty());
    }

    #[test]
    fn a_script_on_a_deleted_connection_names_none() {
        let mut store = QueryStore::open_in_memory().unwrap();
        let id = create(&mut store, "Report", "SELECT 1");
        let read = execute(
            &mut store,
            "Other",
            ToolCall::ReadScript { id },
            &[],
            UNIX_EPOCH,
        )
        .unwrap();
        assert_eq!(read.result["connection"], Value::Null);
        assert_eq!(read.result["created_by"], "Claude Code");
        assert_eq!(read.result["description"], "Change the date");
    }

    #[test]
    fn store_failures_are_reported_as_unavailable() {
        let err = unavailable(QueryStoreError::NewerVersion { found: 9 });
        assert_eq!(err.kind, ErrorKind::Unavailable);
        let err = script_error(
            ScriptError::Store(QueryStoreError::NewerVersion { found: 9 }),
            1,
            1,
        );
        assert_eq!(err.kind, ErrorKind::Unavailable);
    }
}
