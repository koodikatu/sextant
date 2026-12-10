//! Transactions and safety checks in the UI against a real PostgreSQL server: the status bar
//! follows the state the server reports, commit, rollback and auto-commit work from the
//! keyboard, closing an open transaction or quitting warns first, and the safety checks guard
//! statements that run on the query engine. The UI runs headless; the connections are real.

// The harness below is shared by the tests, which clippy doesn't count as test code; a failed
// setup step should fail the test loudly.
#![allow(clippy::unwrap_used)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, ElementId, Entity, TestAppContext, Window};
use sextant_core::connection::{ConnectionProfile, Environment, ProfileId, SslMode};
use sextant_core::secret::Secret;
use sextant_core::transaction::TransactionState::{self, Failed, Idle, InTransaction};
use sextant_pg::sql::Script;
use sextant_pg::test_support::TestDatabase;
use sextant_pg::{Connection, Event, Execution, Outcome, QueryError};
use sextant_store::keychain::{Keychain, KeychainError};
use sextant_store::profiles::PROFILES_FILE;
use sextant_ui::connections::{self, ConnectionManager, SessionState};
use sextant_ui::workspace::Workspace;
use sextant_ui::{prompts, safety, settings};
use tempfile::TempDir;

#[derive(Clone, Default)]
struct FakeKeychain(Arc<Mutex<HashMap<String, Secret>>>);

impl Keychain for FakeKeychain {
    fn get(&self, account: &str) -> Result<Option<Secret>, KeychainError> {
        Ok(self.0.lock().unwrap().get(account).cloned())
    }

    fn set(&self, account: &str, secret: &Secret) -> Result<(), KeychainError> {
        self.0
            .lock()
            .unwrap()
            .insert(account.into(), secret.clone());
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<(), KeychainError> {
        self.0.lock().unwrap().remove(account);
        Ok(())
    }
}

/// A test database, with the Tokio runtime its container needs while it lives.
struct Database {
    runtime: tokio::runtime::Runtime,
    db: Option<TestDatabase>,
}

impl Database {
    fn create() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let db = runtime.block_on(TestDatabase::create()).unwrap();
        Self {
            runtime,
            db: Some(db),
        }
    }

    /// The database as a saved profile, without a password.
    fn profile(&self, name: &str) -> ConnectionProfile {
        let params = self.db.as_ref().unwrap().connect_params();
        let mut profile = ConnectionProfile::new(name, params.host.clone());
        profile.port = params.port;
        profile.database = params.database.clone();
        profile.user = params.user.clone();
        profile.tls.mode = SslMode::Disable;
        profile
    }

    fn password(&self) -> Secret {
        let params = self.db.as_ref().unwrap().connect_params();
        params.password.unwrap()
    }

    /// How many rows of `table` another session sees: only committed ones. -1 when the table
    /// doesn't exist for other sessions.
    fn committed_rows(&self, table: &str) -> i64 {
        let db = self.db.as_ref().unwrap();
        self.runtime.block_on(async {
            let client = db.connect().await.unwrap();
            let exists = client
                .query_one("SELECT to_regclass($1) IS NOT NULL", &[&table])
                .await
                .unwrap()
                .get::<_, bool>(0);
            if !exists {
                return -1;
            }
            client
                .query_one(&format!("SELECT count(*) FROM {table}"), &[])
                .await
                .unwrap()
                .get(0)
        })
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        let db = self.db.take();
        self.runtime.block_on(async move { drop(db) });
    }
}

/// Where the window shows its questions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Questions {
    /// In Sextant's prompt, as on Linux.
    Prompt,
    /// In the platform's own dialog, as on macOS. Headless, that is the test platform's.
    Platform,
}

struct Harness {
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
    questions: Questions,
    _dir: TempDir,
}

impl Harness {
    async fn open(cx: &mut TestAppContext) -> Self {
        Self::open_with(cx, Questions::Prompt).await
    }

    async fn open_with(cx: &mut TestAppContext, questions: Questions) -> Self {
        // Connections run on the pg crate's own threads; the test waits for them.
        cx.executor().allow_parking();
        cx.update(|cx| {
            sextant_ui::init(cx);
            if questions == Questions::Prompt {
                prompts::use_themed_prompts(cx);
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PROFILES_FILE);
        cx.update(|cx| connections::load(path, FakeKeychain::default, cx))
            .await;
        let (window, workspace) = cx.update(sextant_ui::open_main_window).await.unwrap();
        let harness = Self {
            window,
            workspace,
            questions,
            _dir: dir,
        };
        harness.render(cx);
        harness
    }

    /// Saves `profile`, opens its connection in this window and waits until it is open.
    async fn connect(
        &self,
        cx: &mut TestAppContext,
        db: &Database,
        profile: ConnectionProfile,
    ) -> (ProfileId, Arc<Connection>) {
        let password = Some(db.password());
        let creating = cx.update(|cx| {
            manager(cx).update(cx, |manager, cx| manager.create(profile, password, cx))
        });
        let id = creating.await.unwrap();
        let origin = Some(self.window);
        let opening = cx.update(|cx| {
            manager(cx).update(cx, |manager, cx| manager.open(id.clone(), None, origin, cx))
        });
        opening.await;
        self.render(cx);
        let connection = match cx.update(|cx| manager(cx).read(cx).state(&id).cloned()) {
            Some(SessionState::Open(connection)) => Some(connection),
            _ => None,
        };
        // The connection opened.
        let connection = connection.unwrap();
        assert!(self.shows(cx, "connection-tab"));
        (id, connection)
    }

    fn render(&self, cx: &mut TestAppContext) {
        cx.run_until_parked();
        cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    fn window<R>(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        cx.update_window(self.window, |_, window, cx| f(window, cx))
            .unwrap()
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        cx.simulate_keystrokes(self.window, keys);
        self.render(cx);
    }

    fn click(&self, cx: &mut TestAppContext, id: &str) {
        self.window(cx, |window, cx| window.click(element(id), cx));
        self.render(cx);
    }

    fn label(&self, cx: &mut TestAppContext, id: &str) -> Option<String> {
        self.window(cx, |window, _| {
            window
                .try_find(element(id))
                .and_then(|found| found.label().map(str::to_owned))
        })
    }

    /// The answer that rolls back, of the warning about an open transaction that the window's
    /// prompt shows, if it shows one.
    fn warning(&self, cx: &mut TestAppContext) -> Option<String> {
        self.window(cx, |window, _| {
            window
                .try_find(prompts::answer_id(0))
                .and_then(|found| found.label().map(str::to_owned))
        })
    }

    /// Answers the warning about an open transaction by rolling back.
    fn roll_back(&self, cx: &mut TestAppContext) {
        self.window(cx, |window, cx| window.click(prompts::answer_id(0), cx));
        self.render(cx);
    }

    /// The question the window shows, if any, wherever it shows its questions.
    fn question(&self, cx: &mut TestAppContext) -> Option<String> {
        match self.questions {
            Questions::Platform => cx.pending_prompt().map(|(message, _)| message),
            Questions::Prompt => self.window(cx, |window, _| {
                window
                    .try_find(prompts::PANEL_ID)
                    .and_then(|panel| panel.label().map(str::to_owned))
            }),
        }
    }

    /// Answers the question the window shows with the answer labelled `label`.
    fn answer(&self, cx: &mut TestAppContext, label: &str) {
        match self.questions {
            Questions::Platform => cx.simulate_prompt_answer(label),
            Questions::Prompt => self.window(cx, |window, cx| {
                let answer = (0..)
                    .map(prompts::answer_id)
                    .map_while(|id| {
                        let found = window.try_find(id.clone())?;
                        Some((id, found.label() == Some(label)))
                    })
                    .find_map(|(id, matches)| matches.then_some(id))
                    .unwrap();
                window.click(answer, cx);
            }),
        }
        self.render(cx);
    }

    fn shows(&self, cx: &mut TestAppContext, id: &str) -> bool {
        self.window(cx, |window, _| window.try_find(element(id)).is_some())
    }

    /// The transaction state the status bar shows.
    fn transaction_label(&self, cx: &mut TestAppContext) -> String {
        self.render(cx);
        self.label(cx, "workspace-status-transaction")
            .unwrap_or_default()
    }

    /// Runs `sql` on the connection `id` as running statements from the editor does: with the
    /// connection's auto-commit setting, after the safety checks. Returns the error code of a
    /// statement the server refused, if any.
    async fn run(
        &self,
        cx: &mut TestAppContext,
        id: &ProfileId,
        connection: &Connection,
        sql: &str,
    ) -> Option<String> {
        let options = cx.update(|cx| manager(cx).read(cx).execute_options(id));
        let execution = connection.user().execute_with(Script::new(sql), options);
        let code = finish(execution).await;
        self.render(cx);
        code
    }
}

fn element(id: &str) -> ElementId {
    ElementId::Name(id.to_owned().into())
}

fn manager(cx: &App) -> Entity<ConnectionManager> {
    connections::manager(cx)
}

/// Runs `execution` to the end. Returns the error code of a statement the server refused.
async fn finish(mut execution: Execution) -> Option<String> {
    let mut code = None;
    while let Some(event) = execution.next().await {
        match event {
            Event::Finished {
                result: Err(failure),
                ..
            } => {
                if let QueryError::Server(server) = failure.error {
                    code = Some(server.code);
                }
            }
            Event::Ended(outcome) => {
                assert!(
                    !matches!(outcome, Outcome::Interrupted(_)),
                    "interrupted: {outcome:?}"
                );
            }
            _ => {}
        }
    }
    code
}

/// Waits until the manager's transaction state of `id` satisfies `done`, re-checking each time
/// the manager changes.
async fn wait_for(
    cx: &mut TestAppContext,
    id: &ProfileId,
    mut done: impl FnMut(Option<&connections::TransactionStatus>) -> bool,
) {
    let manager = cx.update(|cx| manager(cx));
    let (changed, mut changes) = tokio::sync::mpsc::unbounded_channel();
    let _observing = cx.update(|cx| {
        cx.observe(&manager, move |_, _| {
            changed.send(()).ok();
        })
    });
    loop {
        cx.run_until_parked();
        if cx.update(|cx| done(manager.read(cx).transaction(id))) {
            return;
        }
        changes.recv().await;
    }
}

async fn wait_for_state(cx: &mut TestAppContext, id: &ProfileId, state: TransactionState) {
    wait_for(cx, id, |status| {
        status.is_some_and(|s| s.state == state && s.ending.is_none())
    })
    .await;
}

async fn wait_for_changes(cx: &mut TestAppContext, id: &ProfileId) {
    wait_for(cx, id, |status| {
        status.is_some_and(|s| s.changes == Some(true))
    })
    .await;
}

#[gpui_kit::test]
async fn the_status_bar_follows_the_server_through_commit_rollback_and_errors(
    cx: &mut TestAppContext,
) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let (id, connection) = app.connect(cx, &db, db.profile("Shop")).await;
    assert_eq!(app.transaction_label(cx), "Auto-commit");
    assert!(!app.shows(cx, "workspace-status-commit"));
    assert!(
        app.label(cx, "workspace-status-bar")
            .unwrap()
            .ends_with("Connected, not encrypted, Auto-commit")
    );

    app.run(cx, &id, &connection, "CREATE TABLE orders (id int)")
        .await;
    // An explicit block is open; it has only read so far.
    app.run(cx, &id, &connection, "BEGIN; SELECT 1").await;
    wait_for_state(cx, &id, InTransaction).await;
    assert_eq!(app.transaction_label(cx), "Auto-commit, transaction open");
    assert!(app.shows(cx, "workspace-status-commit"));
    assert!(app.shows(cx, "workspace-status-rollback"));

    // Once it writes, the changes show; Commit from the keyboard saves them.
    app.run(cx, &id, &connection, "INSERT INTO orders VALUES (1)")
        .await;
    wait_for_changes(cx, &id).await;
    assert_eq!(
        app.transaction_label(cx),
        "Auto-commit, uncommitted changes"
    );
    assert_eq!(db.committed_rows("orders"), 0);
    app.press(cx, "secondary-alt-x c");
    wait_for_state(cx, &id, Idle).await;
    assert_eq!(app.transaction_label(cx), "Auto-commit");
    assert_eq!(db.committed_rows("orders"), 1);

    // An error in the block fails it: only a rollback helps, and Commit is refused.
    app.run(cx, &id, &connection, "BEGIN; INSERT INTO orders VALUES (2)")
        .await;
    let code = app.run(cx, &id, &connection, "SELECT 1 / 0").await;
    assert_eq!(code.as_deref(), Some("22012"));
    wait_for_state(cx, &id, Failed).await;
    assert_eq!(
        app.transaction_label(cx),
        "Auto-commit, transaction failed, roll back"
    );
    assert!(!app.shows(cx, "workspace-status-commit"));
    app.press(cx, "secondary-alt-x c");
    assert_eq!(connection.user().transaction(), Failed, "not committed");
    app.click(cx, "workspace-status-rollback");
    wait_for_state(cx, &id, Idle).await;
    assert_eq!(app.transaction_label(cx), "Auto-commit");
    assert_eq!(db.committed_rows("orders"), 1);

    // A commit the server refuses ends the transaction too; the indicator follows.
    app.run(
        cx,
        &id,
        &connection,
        "CREATE TABLE codes (code int UNIQUE DEFERRABLE INITIALLY DEFERRED); \
         BEGIN; INSERT INTO codes VALUES (1), (1)",
    )
    .await;
    wait_for_changes(cx, &id).await;
    app.click(cx, "workspace-status-commit");
    wait_for_state(cx, &id, Idle).await;
    assert_eq!(db.committed_rows("codes"), 0);
    assert_eq!(app.transaction_label(cx), "Auto-commit");
}

#[gpui_kit::test]
async fn with_auto_commit_off_changes_wait_for_commit(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let (id, connection) = app.connect(cx, &db, db.profile("Shop")).await;

    app.press(cx, "secondary-alt-x a");
    assert_eq!(app.transaction_label(cx), "Manual commit");
    app.run(
        cx,
        &id,
        &connection,
        "CREATE TABLE items (id int); INSERT INTO items VALUES (1)",
    )
    .await;
    wait_for_changes(cx, &id).await;
    assert_eq!(
        app.transaction_label(cx),
        "Manual commit, uncommitted changes"
    );
    assert_eq!(db.committed_rows("items"), -1, "nothing is committed yet");

    app.press(cx, "secondary-alt-x r");
    wait_for_state(cx, &id, Idle).await;
    assert_eq!(app.transaction_label(cx), "Manual commit");
    assert_eq!(db.committed_rows("items"), -1, "rolled back");

    app.run(
        cx,
        &id,
        &connection,
        "CREATE TABLE items (id int); INSERT INTO items VALUES (1)",
    )
    .await;
    wait_for_changes(cx, &id).await;
    app.press(cx, "secondary-alt-x c");
    wait_for_state(cx, &id, Idle).await;
    assert_eq!(db.committed_rows("items"), 1);

    // Turning auto-commit back on applies to the next statement.
    app.press(cx, "secondary-alt-x a");
    assert_eq!(app.transaction_label(cx), "Auto-commit");
    app.run(cx, &id, &connection, "INSERT INTO items VALUES (2)")
        .await;
    assert_eq!(connection.user().transaction(), Idle);
    assert_eq!(db.committed_rows("items"), 2);
}

#[gpui_kit::test]
async fn closing_an_open_transaction_warns_and_rolls_it_back(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let (id, connection) = app.connect(cx, &db, db.profile("Shop")).await;
    app.run(cx, &id, &connection, "CREATE TABLE notes (id int)")
        .await;
    app.run(cx, &id, &connection, "BEGIN; INSERT INTO notes VALUES (1)")
        .await;
    wait_for_changes(cx, &id).await;

    // Closing the last tab asks; cancelling keeps the tab and the transaction.
    app.press(cx, "secondary-w");
    assert!(app.warning(cx).is_some(), "the warning is open");
    assert_eq!(app.warning(cx).as_deref(), Some("Roll back and close"));
    app.press(cx, "escape");
    assert!(app.shows(cx, "connection-tab"));
    assert_eq!(connection.user().transaction(), InTransaction);

    // Confirming rolls back, then closes the tab; the connection stays open.
    app.press(cx, "secondary-w");
    app.roll_back(cx);
    wait_for_state(cx, &id, Idle).await;
    app.render(cx);
    assert!(!app.shows(cx, "connection-tab"));
    assert!(matches!(
        cx.update(|cx| manager(cx).read(cx).state(&id).cloned()),
        Some(SessionState::Open(_))
    ));
    assert_eq!(db.committed_rows("notes"), 0);

    // Closing the window asks too.
    let workspace = app.workspace.clone();
    app.window(cx, |window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_connection_tab(id.clone(), window, cx)
        })
    });
    app.render(cx);
    app.run(cx, &id, &connection, "BEGIN; SELECT 1").await;
    wait_for_state(cx, &id, InTransaction).await;
    app.press(cx, "secondary-shift-w");
    assert_eq!(app.warning(cx).as_deref(), Some("Roll back and close"));
    app.press(cx, "escape");
    assert_eq!(cx.update(|cx| cx.windows().len()), 1, "the window stays");

    // Reconnecting asks; confirming rolls back and opens a new session.
    let before = connection.user().process_id();
    app.click(cx, "connection-tab-reconnect");
    assert_eq!(app.warning(cx).as_deref(), Some("Roll back and reconnect"));
    app.roll_back(cx);
    let manager_entity = cx.update(|cx| manager(cx));
    let (changed, mut changes) = tokio::sync::mpsc::unbounded_channel();
    let _observing = cx.update(|cx| {
        cx.observe(&manager_entity, move |_, _| {
            changed.send(()).ok();
        })
    });
    let connection = loop {
        cx.run_until_parked();
        let state = cx.update(|cx| manager_entity.read(cx).state(&id).cloned());
        if let Some(SessionState::Open(reopened)) = state
            && reopened.user().process_id() != before
        {
            break reopened;
        }
        changes.recv().await;
    };
    app.render(cx);
    assert_eq!(app.transaction_label(cx), "Auto-commit");
    assert_eq!(db.committed_rows("notes"), 0);

    // Disconnecting asks; confirming rolls back and disconnects.
    app.run(cx, &id, &connection, "BEGIN; INSERT INTO notes VALUES (2)")
        .await;
    wait_for_changes(cx, &id).await;
    app.click(cx, "connection-tab-disconnect");
    assert_eq!(app.warning(cx).as_deref(), Some("Roll back and disconnect"));
    app.roll_back(cx);
    wait_for(cx, &id, |status| status.is_none()).await;
    app.render(cx);
    assert!(cx.update(|cx| manager(cx).read(cx).state(&id).is_none()));
    assert_eq!(db.committed_rows("notes"), 0);
}

#[gpui_kit::test]
async fn quitting_warns_about_each_open_transaction_and_rolls_it_back(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let (shop, shop_session) = app.connect(cx, &db, db.profile("Shop")).await;
    let (stock, stock_session) = app.connect(cx, &db, db.profile("Stock")).await;
    // Stock's tab closes while nothing is open: its connection stays open, shown in no tab.
    app.press(cx, "secondary-w");
    assert!(app.warning(cx).is_none(), "nothing to warn about");
    assert!(cx.update(|cx| {
        app.workspace.read(cx).connection_tab(&stock).is_none()
            && app.workspace.read(cx).connection_tab(&shop).is_some()
    }));

    // Quitting with nothing open goes ahead at once.
    let quit = Rc::new(std::cell::Cell::new(0));
    let ask = |cx: &mut TestAppContext| {
        let counted = quit.clone();
        cx.update(|cx| sextant_ui::confirm_quit(cx, move |_| counted.set(counted.get() + 1)));
        app.render(cx);
    };
    ask(cx);
    assert_eq!(quit.get(), 1);
    assert!(app.warning(cx).is_none());

    app.run(cx, &shop, &shop_session, "CREATE TABLE orders (id int)")
        .await;
    app.run(
        cx,
        &shop,
        &shop_session,
        "BEGIN; INSERT INTO orders VALUES (1)",
    )
    .await;
    wait_for_changes(cx, &shop).await;
    app.run(cx, &stock, &stock_session, "BEGIN; SELECT 1").await;
    wait_for_state(cx, &stock, InTransaction).await;

    // The Quit shortcut warns; cancelling keeps the app and both transactions.
    app.press(cx, "secondary-q");
    assert!(app.warning(cx).is_some(), "the warning is open");
    assert_eq!(app.warning(cx).as_deref(), Some("Roll back and quit"));
    app.press(cx, "escape");
    assert!(app.warning(cx).is_none());
    assert_eq!(cx.update(|cx| cx.windows().len()), 1, "the app stays");
    assert_eq!(shop_session.user().transaction(), InTransaction);
    assert_eq!(stock_session.user().transaction(), InTransaction);

    // Cancelling the second warning keeps the second transaction; the first is let go.
    ask(cx);
    app.roll_back(cx);
    wait_for_state(cx, &shop, Idle).await;
    app.render(cx);
    assert!(app.warning(cx).is_some(), "the warning about Stock");
    assert_eq!(stock_session.user().transaction(), InTransaction);
    app.press(cx, "escape");
    assert_eq!(quit.get(), 1, "cancelled: not quit");
    assert_eq!(stock_session.user().transaction(), InTransaction);
    assert_eq!(db.committed_rows("orders"), 0);

    // Confirming each warning rolls each transaction back, then quits.
    app.run(
        cx,
        &shop,
        &shop_session,
        "BEGIN; INSERT INTO orders VALUES (2)",
    )
    .await;
    wait_for_changes(cx, &shop).await;
    ask(cx);
    app.roll_back(cx);
    wait_for_state(cx, &shop, Idle).await;
    app.render(cx);
    assert_eq!(quit.get(), 1, "Stock is still open");
    app.roll_back(cx);
    wait_for_state(cx, &stock, Idle).await;
    app.render(cx);
    assert_eq!(quit.get(), 2);
    assert!(app.warning(cx).is_none());
    assert_eq!(shop_session.user().transaction(), Idle);
    assert_eq!(stock_session.user().transaction(), Idle);
    assert_eq!(db.committed_rows("orders"), 0, "nothing was committed");
}

#[gpui_kit::test]
async fn a_system_quit_with_an_open_transaction_rolls_back_once_confirmed(cx: &mut TestAppContext) {
    use sextant_ui::system_quit::{Answer, answer};

    let db = Database::create();
    let app = Harness::open(cx).await;
    let (id, session) = app.connect(cx, &db, db.profile("Shop")).await;
    app.run(cx, &id, &session, "CREATE TABLE orders (id int)")
        .await;
    let ask = |cx: &mut TestAppContext| {
        let replies: Rc<RefCell<Vec<bool>>> = Rc::default();
        let sent = replies.clone();
        let answered = cx.update(|cx| answer(cx, move |quit| sent.borrow_mut().push(quit)));
        app.render(cx);
        (answered, replies)
    };

    // With no transaction open, the system may quit at once: a logout is not delayed.
    let (answered, replies) = ask(cx);
    assert_eq!(answered, Answer::Now);
    assert!(app.warning(cx).is_none());

    app.run(cx, &id, &session, "BEGIN; INSERT INTO orders VALUES (1)")
        .await;
    wait_for_changes(cx, &id).await;

    // Cancelling the warning replies "don't quit" and keeps the transaction.
    let (answered, replies_after_cancel) = ask(cx);
    assert_eq!(answered, Answer::Later);
    assert_eq!(app.warning(cx).as_deref(), Some("Roll back and quit"));
    app.press(cx, "escape");
    assert!(app.warning(cx).is_none());
    assert_eq!(*replies_after_cancel.borrow(), [false]);
    assert_eq!(session.user().transaction(), InTransaction);

    // Confirming rolls the transaction back, then replies "quit".
    let (answered, replies_after_confirm) = ask(cx);
    assert_eq!(answered, Answer::Later);
    app.roll_back(cx);
    wait_for_state(cx, &id, Idle).await;
    app.render(cx);
    assert_eq!(*replies_after_confirm.borrow(), [true]);
    assert_eq!(session.user().transaction(), Idle);
    assert_eq!(db.committed_rows("orders"), 0, "nothing was committed");
    assert!(replies.borrow().is_empty());
}

/// Quit, the window's close button and the system's quit, used while the warning about an open
/// transaction is open as the last question of quitting, ask nothing new and leave it open.
async fn quitting_again_leaves_the_transaction_warning_open(
    cx: &mut TestAppContext,
    questions: Questions,
) {
    use sextant_ui::system_quit::{Answer, answer};

    let db = Database::create();
    let app = Harness::open_with(cx, questions).await;
    let (id, session) = app.connect(cx, &db, db.profile("Shop")).await;
    app.run(cx, &id, &session, "CREATE TABLE orders (id int)")
        .await;
    app.run(cx, &id, &session, "BEGIN; INSERT INTO orders VALUES (1)")
        .await;
    wait_for_changes(cx, &id).await;
    // An editor with text never saved: quitting asks about it before the transaction.
    app.press(cx, "secondary-n");
    cx.simulate_input(app.window, "SELECT 1;");
    app.render(cx);

    app.press(cx, "secondary-q");
    assert_eq!(
        app.question(cx).as_deref(),
        Some("A tab has unsaved changes.")
    );
    app.answer(cx, "Quit without saving");
    let warning = Some("\"Shop\" has uncommitted changes");
    assert_eq!(app.question(cx).as_deref(), warning);

    // Quit again: the warning stays, and nothing is asked over it or after it.
    app.press(cx, "secondary-q");
    assert_eq!(app.question(cx).as_deref(), warning);

    // The window's close button: the window and the warning stay.
    let mut window = gpui_kit::VisualTestContext::from_window(app.window, cx);
    assert!(!window.simulate_close(), "the window stays open");
    app.render(cx);
    assert_eq!(app.question(cx).as_deref(), warning);

    // The system's quit (macOS's Dock menu, a logout) is refused at once.
    let replies: Rc<RefCell<Vec<bool>>> = Rc::default();
    let sent = replies.clone();
    let answered = cx.update(|cx| answer(cx, move |quit| sent.borrow_mut().push(quit)));
    app.render(cx);
    assert_eq!(answered, Answer::Cancel);
    assert!(replies.borrow().is_empty());
    assert_eq!(app.question(cx).as_deref(), warning);

    // Cancelling the warning ends quitting: no question was waiting behind it.
    app.answer(cx, "Cancel");
    assert_eq!(app.question(cx), None);
    assert_eq!(cx.update(|cx| cx.windows().len()), 1, "the app stays");
    assert_eq!(session.user().transaction(), InTransaction);
    assert_eq!(db.committed_rows("orders"), 0);
    let unsaved = cx.update(|cx| app.workspace.read(cx).dirty_tab_count(cx));
    assert_eq!(unsaved, 1, "the editor keeps its text");
}

#[gpui_kit::test]
async fn quitting_again_leaves_the_warning_open_in_sextants_prompt(cx: &mut TestAppContext) {
    quitting_again_leaves_the_transaction_warning_open(cx, Questions::Prompt).await;
}

#[gpui_kit::test]
async fn quitting_again_leaves_the_warning_open_in_the_platforms_dialog(cx: &mut TestAppContext) {
    quitting_again_leaves_the_transaction_warning_open(cx, Questions::Platform).await;
}

#[gpui_kit::test]
async fn destructive_statements_on_production_run_only_once_confirmed(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let mut profile = db.profile("Billing");
    profile.environment = Some(Environment::Production);
    let (id, connection) = app.connect(cx, &db, profile.clone()).await;
    app.run(
        cx,
        &id,
        &connection,
        "CREATE TABLE invoices (id int); INSERT INTO invoices VALUES (1), (2), (3)",
    )
    .await;

    // Guards `sql`, and starts it on the query engine if the guard lets it run.
    let guarded = |cx: &mut TestAppContext, profile: &ConnectionProfile, sql: &str| {
        let started: Rc<RefCell<Option<Execution>>> = Rc::default();
        let slot = started.clone();
        let session = connection.user().clone();
        let script = Script::new(sql);
        let run = script.clone();
        app.window(cx, |window, cx| {
            safety::guard(profile, &script, window, cx, move |_, _| {
                *slot.borrow_mut() = Some(session.execute(run));
            })
        });
        app.render(cx);
        started
    };

    // Cancelling runs nothing.
    let started = guarded(cx, &profile, "DELETE FROM invoices");
    assert!(app.shows(cx, "ok"), "the confirmation is open");
    app.press(cx, "escape");
    assert!(started.borrow().is_none());
    assert_eq!(db.committed_rows("invoices"), 3);

    // Confirming runs it.
    let started = guarded(cx, &profile, "DELETE FROM invoices");
    app.click(cx, "ok");
    let execution = started.borrow_mut().take().unwrap();
    assert_eq!(finish(execution).await, None);
    assert_eq!(db.committed_rows("invoices"), 0);

    // With the setting off, it runs without asking.
    cx.update(|cx| {
        settings::update(cx, |settings| {
            settings.confirm_destructive_statements = false
        })
    });
    let started = guarded(cx, &profile, "TRUNCATE invoices");
    assert!(!app.shows(cx, "ok"));
    let execution = started.borrow_mut().take().unwrap();
    assert_eq!(finish(execution).await, None);
}

#[gpui_kit::test]
async fn the_protected_mark_decides_which_connections_ask(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let mut staging = db.profile("Billing copy");
    staging.environment = Some(Environment::Staging);
    staging.protected = Some(true);
    let (id, connection) = app.connect(cx, &db, staging.clone()).await;
    app.run(
        cx,
        &id,
        &connection,
        "CREATE TABLE invoices (id int); INSERT INTO invoices VALUES (1), (2), (3)",
    )
    .await;

    let guarded = |cx: &mut TestAppContext, profile: &ConnectionProfile, sql: &str| {
        let started: Rc<RefCell<Option<Execution>>> = Rc::default();
        let slot = started.clone();
        let session = connection.user().clone();
        let script = Script::new(sql);
        let run = script.clone();
        app.window(cx, |window, cx| {
            safety::guard(profile, &script, window, cx, move |_, _| {
                *slot.borrow_mut() = Some(session.execute(run));
            })
        });
        app.render(cx);
        started
    };

    // The staging connection marked protected asks; declining leaves the rows alone.
    let started = guarded(cx, &staging, "UPDATE invoices SET id = 0");
    assert!(app.shows(cx, "ok"), "the confirmation is open");
    app.press(cx, "escape");
    assert!(started.borrow().is_none());
    assert_eq!(db.committed_rows("invoices"), 3);

    // Confirming runs it.
    let started = guarded(
        cx,
        &staging,
        "DELETE FROM invoices WHERE id = 1; DELETE FROM invoices",
    );
    app.click(cx, "ok");
    let execution = started.borrow_mut().take().unwrap();
    assert_eq!(finish(execution).await, None);
    assert_eq!(db.committed_rows("invoices"), 0);

    // Production with the mark turned off runs without asking.
    let mut production = staging.clone();
    production.environment = Some(Environment::Production);
    production.protected = Some(false);
    app.run(cx, &id, &connection, "INSERT INTO invoices VALUES (4), (5)")
        .await;
    assert_eq!(db.committed_rows("invoices"), 2);
    let started = guarded(cx, &production, "TRUNCATE invoices");
    assert!(!app.shows(cx, "ok"));
    let execution = started.borrow_mut().take().unwrap();
    assert_eq!(finish(execution).await, None);
    assert_eq!(db.committed_rows("invoices"), 0);
}

#[gpui_kit::test]
async fn read_only_connections_are_enforced_by_the_server(cx: &mut TestAppContext) {
    let db = Database::create();
    let app = Harness::open(cx).await;
    let mut profile = db.profile("Reports");
    profile.read_only = true;
    let (id, connection) = app.connect(cx, &db, profile.clone()).await;

    // Writes reach the server, which refuses them.
    let code = app
        .run(cx, &id, &connection, "CREATE TABLE reports (id int)")
        .await;
    assert_eq!(code.as_deref(), Some("25006"));
    assert_eq!(db.committed_rows("reports"), -1);

    // Statements that would lift read-only never run.
    let ran = Rc::new(std::cell::Cell::new(false));
    let flag = ran.clone();
    let script = Script::new("SET default_transaction_read_only = off");
    app.window(cx, |window, cx| {
        safety::guard(&profile, &script, window, cx, move |_, _| flag.set(true))
    });
    app.render(cx);
    assert!(!ran.get());
    assert!(connection.user().is_read_only());
}
