//! Inline row editing in the results grid: where a result's changes go, whether it can be
//! edited, and why not.
//!
//! A result shown with an [`EditBackend`] (the connection its query ran on) finds out, as soon
//! as its columns arrive, which table it reads and whether that table's key is shown
//! ([`sextant_core::edit`]). The lookup runs on the connection's metadata session, so it never
//! touches the user's session. Until it is done, and when the answer is no, the result is
//! read-only, and [`Editability::reason`] says why in words.
//!
//! Changes are staged in the result ([`super::ResultSet`]), reviewed as the exact SQL, and
//! applied through the backend in one transaction (`sextant_pg::edit`).

use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use gpui_kit::{App, SharedString};
use sextant_core::connection::{ConnectionProfile, ProfileId};
use sextant_core::edit::{EditTarget, Mapping, NotEditable, RelationKind};
use sextant_core::schema::Oid;
use sextant_core::transaction::TransactionState;
use sextant_pg::QueryError;
use sextant_pg::ddl::Keywords;
use sextant_pg::edit::{Applied, ApplyOptions, EditError, EditFailure, EditPlan};

use crate::connections::{SessionState, manager};
use crate::t;

/// A result that resolves later, on the UI thread.
pub type Pending<T> = Pin<Box<dyn Future<Output = T>>>;

/// Where the user session of a result's connection stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionStatus {
    /// Its transaction state, as the server reports it.
    pub transaction: TransactionState,
    /// Whether statements commit on their own.
    pub auto_commit: bool,
}

/// Changes being applied: the result, and a way to cancel.
pub struct Applying {
    /// Resolves when the changes are applied, or nothing was changed.
    pub result: Pending<Result<Applied, EditFailure>>,
    /// Cancels applying, with a cancel request to the server.
    pub cancel: Box<dyn Fn()>,
}

/// Where a result's changes go: the connection that ran its query. The app uses the connection
/// manager ([`ManagerBackend`]); tests use their own.
pub trait EditBackend: 'static {
    /// The connection's saved profile: its name, environment and read-only setting. `None`
    /// once it is deleted.
    fn profile(&self, cx: &App) -> Option<ConnectionProfile>;

    /// Where the user session stands, while the connection is open.
    fn session(&self, cx: &App) -> Option<SessionStatus>;

    /// Loads the table `table` (`None` when it no longer exists) and the server's keywords, to
    /// quote names, on the metadata session.
    fn load(
        &self,
        table: u32,
        cx: &mut App,
    ) -> Pending<Result<(Option<EditTarget>, Keywords), QueryError>>;

    /// Starts applying `plan` on the user session. `None` when the connection is not open.
    fn apply(&self, plan: &EditPlan, options: ApplyOptions, cx: &mut App) -> Option<Applying>;
}

/// The connection of a saved profile, as the connection manager has it.
pub struct ManagerBackend {
    connection: ProfileId,
}

impl ManagerBackend {
    /// The backend of the profile `connection`'s connection.
    pub fn shared(connection: ProfileId) -> Rc<dyn EditBackend> {
        Rc::new(ManagerBackend { connection })
    }
}

impl EditBackend for ManagerBackend {
    fn profile(&self, cx: &App) -> Option<ConnectionProfile> {
        manager(cx).read(cx).profile(&self.connection).cloned()
    }

    fn session(&self, cx: &App) -> Option<SessionStatus> {
        let manager = manager(cx);
        let manager = manager.read(cx);
        let Some(SessionState::Open(connection)) = manager.state(&self.connection) else {
            return None;
        };
        Some(SessionStatus {
            transaction: connection.user().transaction(),
            auto_commit: manager.execute_options(&self.connection).auto_commit,
        })
    }

    fn load(
        &self,
        table: u32,
        cx: &mut App,
    ) -> Pending<Result<(Option<EditTarget>, Keywords), QueryError>> {
        let Some(connection) = manager(cx).read(cx).connection(&self.connection) else {
            return Box::pin(async { Err(QueryError::ConnectionLost) });
        };
        let introspector = connection.introspector();
        let target = introspector.edit_target(Oid(table));
        let keywords = introspector.keywords();
        Box::pin(async move { Ok((target.await?, keywords.await?)) })
    }

    fn apply(&self, plan: &EditPlan, options: ApplyOptions, cx: &mut App) -> Option<Applying> {
        let connection = manager(cx).read(cx).connection(&self.connection)?;
        let operation = connection.user().apply_edits(plan, options);
        let handle = operation.cancel_handle();
        Some(Applying {
            result: Box::pin(operation),
            cancel: Box::new(move || handle.cancel()),
        })
    }
}

/// What editing a result's rows needs, once it is known to be editable.
#[derive(Clone, Debug)]
pub struct Editable {
    /// How the result's columns map onto their table.
    pub mapping: Mapping,
    /// The server's keywords, to quote names in the generated SQL.
    pub keywords: Keywords,
}

/// Whether a result's rows can be edited.
#[derive(Clone, Debug)]
pub enum Editability {
    /// The result was shown without a connection to write through.
    NoConnection,
    /// Finding out which table the result reads.
    Checking,
    /// The rows can be edited.
    Editable(Rc<Editable>),
    /// The rows can't be edited, for this reason.
    ReadOnly(ReadOnlyReason),
}

/// Why a result's rows can't be edited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadOnlyReason {
    /// The result doesn't map onto one table with a key.
    Result(NotEditable),
    /// The connection is read-only.
    ReadOnlyConnection,
    /// Loading the table's description failed; the text says why.
    LoadFailed(SharedString),
}

impl Editability {
    /// What editing needs, if the result can be edited.
    pub fn editable(&self) -> Option<&Editable> {
        match self {
            Editability::Editable(editable) => Some(editable),
            _ => None,
        }
    }

    /// Why the result can't be edited, in words; `None` when it can.
    pub fn reason(&self, cx: &App) -> Option<SharedString> {
        Some(match self {
            Editability::Editable(_) => return None,
            Editability::NoConnection => t!(cx, "results-edit-no-connection"),
            Editability::Checking => t!(cx, "results-edit-checking"),
            Editability::ReadOnly(ReadOnlyReason::ReadOnlyConnection) => {
                t!(cx, "results-edit-read-only-connection")
            }
            Editability::ReadOnly(ReadOnlyReason::LoadFailed(reason)) => {
                t!(cx, "results-edit-load-failed", reason = reason.to_string())
            }
            Editability::ReadOnly(ReadOnlyReason::Result(reason)) => match reason {
                NotEditable::NoTable => t!(cx, "results-edit-no-table"),
                NotEditable::SeveralTables => t!(cx, "results-edit-several-tables"),
                NotEditable::TableGone => t!(cx, "results-edit-table-gone"),
                NotEditable::NotATable { table, kind } => t!(
                    cx,
                    "results-edit-not-a-table",
                    table = table.clone(),
                    kind = relation_kind(*kind)
                ),
                NotEditable::NoKey { table } => {
                    t!(cx, "results-edit-no-key", table = table.clone())
                }
                NotEditable::KeyNotShown { table, columns } => t!(
                    cx,
                    "results-edit-key-not-shown",
                    table = table.clone(),
                    columns = columns.join(", ")
                ),
            },
        })
    }
}

/// The kind of a relation, as the message catalog selects on it.
fn relation_kind(kind: RelationKind) -> &'static str {
    match kind {
        RelationKind::Table | RelationKind::PartitionedTable => "table",
        RelationKind::View => "view",
        RelationKind::MaterializedView => "materialized-view",
        RelationKind::ForeignTable => "foreign-table",
        RelationKind::Other => "other",
    }
}

/// A failure to apply changes, in words: the server's message (with its detail and hint), or
/// what else went wrong.
pub fn failure_text(error: &EditError, cx: &App) -> SharedString {
    match error {
        EditError::RowNotFound => t!(cx, "results-apply-row-not-found"),
        EditError::Query(QueryError::Server(server)) => {
            let mut text = server.message.clone();
            for extra in [&server.detail, &server.hint].into_iter().flatten() {
                text.push_str(" — ");
                text.push_str(extra);
            }
            text.into()
        }
        EditError::Query(QueryError::Canceled) => t!(cx, "results-error-canceled"),
        EditError::Query(QueryError::ConnectionLost) => t!(cx, "results-error-connection-lost"),
        EditError::Query(QueryError::RuntimeStopped) => t!(cx, "results-error-runtime-stopped"),
        EditError::Query(_) => t!(cx, "results-error-protocol"),
    }
}

#[cfg(test)]
mod tests {
    use sextant_pg::ServerError;

    use super::*;

    fn reason(editability: Editability, cx: &App) -> String {
        editability.reason(cx).map(String::from).unwrap_or_default()
    }

    fn result(reason: NotEditable) -> Editability {
        Editability::ReadOnly(ReadOnlyReason::Result(reason))
    }

    #[gpui_kit::test]
    fn every_reason_says_what_is_wrong(cx: &mut gpui_kit::TestAppContext) {
        cx.update(crate::init);
        cx.update(|cx| {
            let not_a_table = |kind| {
                reason(
                    result(NotEditable::NotATable {
                        table: "s.r".into(),
                        kind,
                    }),
                    cx,
                )
            };
            assert_eq!(
                not_a_table(RelationKind::MaterializedView),
                "s.r is a materialized view; only tables can be edited."
            );
            assert_eq!(
                not_a_table(RelationKind::ForeignTable),
                "s.r is a foreign table; only tables can be edited."
            );
            assert_eq!(
                not_a_table(RelationKind::Other),
                "s.r is not a table; only tables can be edited."
            );
            assert_eq!(
                reason(result(NotEditable::SeveralTables), cx),
                "These results come from more than one table."
            );
            assert_eq!(
                reason(result(NotEditable::TableGone), cx),
                "The table these results come from no longer exists."
            );
            assert_eq!(
                reason(
                    result(NotEditable::KeyNotShown {
                        table: "s.t".into(),
                        columns: vec!["a".into(), "b".into()],
                    }),
                    cx
                ),
                "To edit s.t, select its key columns too: a, b."
            );
            assert_eq!(
                reason(Editability::Checking, cx),
                "Checking whether these results can be edited…"
            );
            assert!(Editability::Checking.editable().is_none());
        });
    }

    #[gpui_kit::test]
    fn failures_show_the_servers_message_detail_and_hint(cx: &mut gpui_kit::TestAppContext) {
        cx.update(crate::init);
        cx.update(|cx| {
            let server = ServerError {
                code: "23505".into(),
                severity: "ERROR".into(),
                message: "duplicate key value".into(),
                detail: Some("Key (id)=(2) already exists.".into()),
                hint: Some("Pick another id.".into()),
                position: None,
                context: None,
            };
            let text = |error: EditError| failure_text(&error, cx).to_string();
            assert_eq!(
                text(EditError::Query(QueryError::Server(Box::new(server)))),
                "duplicate key value — Key (id)=(2) already exists. — Pick another id."
            );
            assert_eq!(
                text(EditError::Query(QueryError::ConnectionLost)),
                "The connection to the server was lost."
            );
            assert_eq!(
                text(EditError::Query(QueryError::RuntimeStopped)),
                "Sextant stopped the connection."
            );
            assert_eq!(
                text(EditError::Query(QueryError::Protocol("odd".into()))),
                "The server sent an unexpected response."
            );
        });
    }
}
