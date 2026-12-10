//! The connection manager: the saved profiles, and the connections that are open.
//!
//! One [`ConnectionManager`] serves the whole app. It owns the [`ProfileStore`], whose methods do
//! blocking I/O (files, keychain), so every store call runs on the background executor and its
//! result comes back as a [`Task`]. Opening a connection runs on the `sextant-pg` runtime. The
//! manager tells the windows what happened through [`ManagerEvent`]s.
//!
//! A saved connection can also be opened on another database of its server, from the schema
//! browser. That connection has a profile of its own, kept in memory only: the saved profile's
//! settings with the other database, under an id made from the saved profile's. It opens,
//! closes and keeps its transaction state like any other, and follows the saved profile when
//! that is edited or deleted. The saved profile itself never changes.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, EventEmitter, Global, SharedString,
    Task,
};
use sextant_core::connection::{ConnectionProfile, ProfileId};
use sextant_core::folder::FolderPath;
use sextant_core::secret::Secret;
use sextant_core::transaction::TransactionState;
use sextant_pg::{
    ConnectError, ConnectParams, Connection, ExecuteOptions, LostReason, QueryError, Runtime,
};
use sextant_store::keychain::{Keychain, KeychainError};
use sextant_store::profiles::{PasswordChange, ProfileStore, SavedProfile, StoreError};

use super::problem::ConnectionFailure;
use crate::t;

/// Why the profile store couldn't do what was asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreFailure {
    /// There is no profile file: the configuration directory is unknown, or the file hasn't
    /// been read yet.
    Unavailable,
    /// The store reported an error. The text describes it and holds no secret.
    Failed(String),
    /// Another folder already has the name, ignoring case: the folder named here.
    FolderExists(String),
}

impl StoreFailure {
    fn from_error(err: &StoreError) -> Self {
        match err {
            StoreError::FolderExists(existing) => Self::FolderExists(existing.to_string()),
            _ => Self::Failed(err.to_string()),
        }
    }

    /// The failure described for the user.
    pub fn message(&self, cx: &App) -> SharedString {
        match self {
            Self::Unavailable => t!(cx, "connection-store-unavailable"),
            Self::Failed(detail) => t!(cx, "connection-store-failed", detail = detail.as_str()),
            Self::FolderExists(name) => t!(cx, "connection-folder-exists", name = name.as_str()),
        }
    }
}

/// Where the profile file stands.
#[derive(Clone)]
enum StoreState {
    /// No file was given.
    Missing,
    /// The file is being read.
    Loading,
    /// The file was read.
    Ready(Arc<Mutex<ProfileStore<DynKeychain>>>),
    /// The file couldn't be read. It is left untouched.
    Failed(StoreFailure),
}

/// Whether a profile's connection is open.
#[derive(Clone, Debug)]
pub enum SessionState {
    /// The connection is being opened.
    Connecting,
    /// The connection is open.
    Open(Arc<Connection>),
    /// The connection was open and was lost.
    Lost(LostReason),
    /// The last attempt to open it failed.
    Failed(ConnectionFailure),
}

/// Where an open connection's user session stands with transactions, as the server reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransactionStatus {
    /// Whether a transaction block is open, or failed.
    pub state: TransactionState,
    /// Whether the open transaction has changed anything: `Some(true)` once it has written,
    /// `Some(false)` while it has only read, `None` while unknown.
    pub changes: Option<bool>,
    /// Whether statements commit on their own. With auto-commit off, the first statement opens
    /// a transaction that waits for a commit.
    pub auto_commit: bool,
    /// A commit or rollback that is running.
    pub ending: Option<Ending>,
}

impl TransactionStatus {
    /// Whether there is something to commit or roll back.
    pub fn is_open(&self) -> bool {
        self.state.is_open()
    }

    /// Whether the open transaction has written, or may have.
    pub fn may_have_changes(&self) -> bool {
        self.is_open() && self.changes != Some(false)
    }
}

/// How an open transaction is ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ending {
    /// `COMMIT`.
    Commit,
    /// `ROLLBACK`.
    Rollback,
}

/// What the manager tells the windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManagerEvent {
    /// The profile's connection is open. `origin` is the window that asked for it.
    Opened {
        /// The profile.
        id: ProfileId,
        /// The window that opened it.
        origin: Option<AnyWindowHandle>,
    },
    /// The server asks for a password, and none is saved.
    PasswordNeeded {
        /// The profile.
        id: ProfileId,
        /// The window that opened it.
        origin: Option<AnyWindowHandle>,
    },
    /// Opening the connection failed. See [`ConnectionManager::state`].
    Failed {
        /// The profile.
        id: ProfileId,
        /// The window that opened it.
        origin: Option<AnyWindowHandle>,
    },
    /// The profile was deleted.
    Deleted(ProfileId),
}

/// A keychain of any type, so the store has one type whatever keychain the app or a test uses.
struct DynKeychain(Box<dyn Keychain>);

impl Keychain for DynKeychain {
    fn get(&self, account: &str) -> Result<Option<Secret>, KeychainError> {
        self.0.get(account)
    }

    fn set(&self, account: &str, secret: &Secret) -> Result<(), KeychainError> {
        self.0.set(account, secret)
    }

    fn delete(&self, account: &str) -> Result<(), KeychainError> {
        self.0.delete(account)
    }
}

impl std::fmt::Debug for DynKeychain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DynKeychain")
    }
}

type SharedStore = Arc<Mutex<ProfileStore<DynKeychain>>>;

/// A saved connection opened on another database of its server.
#[derive(Clone, Debug)]
struct OnDatabase {
    /// The saved profile it is made from.
    saved: ProfileId,
    /// The database it opens on.
    database: String,
    /// Its own id, and the saved profile's settings with `database`.
    profile: SavedProfile,
}

/// The saved profiles and the open connections.
pub struct ConnectionManager {
    store: StoreState,
    profiles: Vec<SavedProfile>,
    /// Every folder, sorted by name.
    folders: Vec<FolderPath>,
    sessions: HashMap<ProfileId, SessionState>,
    runtime: Option<Arc<Runtime>>,
    /// Watches each open connection, and ends with it.
    watchers: HashMap<ProfileId, Task<()>>,
    /// The transaction state of each open connection.
    transactions: HashMap<ProfileId, TransactionStatus>,
    /// Watches each open connection's transaction state, and ends with it.
    transaction_watchers: HashMap<ProfileId, Task<()>>,
    /// The connections whose auto-commit the user turned off, for as long as the app runs.
    manual_commit: HashSet<ProfileId>,
    /// Saved connections opened on other databases of their server, in the order they were
    /// opened.
    on_databases: Vec<OnDatabase>,
    /// The settings each open connection was opened with.
    opened_with: HashMap<ProfileId, ConnectionProfile>,
    /// The connections, open or opening, whose password was changed since they started
    /// opening: they logged in with the previous one.
    password_changed: HashSet<ProfileId>,
}

impl EventEmitter<ManagerEvent> for ConnectionManager {}

/// The app's connection manager.
struct GlobalManager(Entity<ConnectionManager>);

impl Global for GlobalManager {}

/// Creates the app's connection manager, with no profile file yet. Called by
/// [`super::init`].
pub(crate) fn init(cx: &mut App) {
    let manager = cx.new(|_| ConnectionManager {
        store: StoreState::Missing,
        profiles: Vec::new(),
        folders: Vec::new(),
        sessions: HashMap::new(),
        runtime: None,
        watchers: HashMap::new(),
        transactions: HashMap::new(),
        transaction_watchers: HashMap::new(),
        manual_commit: HashSet::new(),
        on_databases: Vec::new(),
        opened_with: HashMap::new(),
        password_changed: HashSet::new(),
    });
    cx.set_global(GlobalManager(manager));
}

/// The saved profile `saved` with `database` as its database, named after both.
fn on_database_profile(saved: &ConnectionProfile, database: &str, cx: &App) -> ConnectionProfile {
    let mut profile = saved.clone();
    profile.name = on_database_name(saved, database, cx);
    profile.database = database.to_owned();
    profile
}

/// The name of the saved profile `saved` opened on `database`: "saved name · database".
fn on_database_name(saved: &ConnectionProfile, database: &str, cx: &App) -> String {
    t!(
        cx,
        "connection-on-database",
        name = saved.name.as_str(),
        database = database
    )
    .to_string()
}

/// The app's connection manager. Call [`crate::init`] first.
pub fn manager(cx: &App) -> Entity<ConnectionManager> {
    cx.global::<GlobalManager>().0.clone()
}

/// Where the saved connections live on this machine: the profile file in the configuration
/// directory. `None` when the home directory is unknown.
pub fn default_path() -> Option<PathBuf> {
    sextant_store::fs::default_config_dir()
        .map(|dir| dir.join(sextant_store::profiles::PROFILES_FILE))
}

/// Reads the profiles saved in `path`, with passwords in the operating system's keychain.
pub fn load_with_os_keychain(path: PathBuf, cx: &mut App) -> Task<()> {
    load(path, sextant_store::keychain::OsKeychain::new, cx)
}

/// Reads the profiles saved in `path`, off the UI thread, with passwords in the keychain
/// `keychain` makes. The keychain is made off the UI thread too: connecting to it can block.
pub fn load<K: Keychain + 'static>(
    path: PathBuf,
    keychain: impl FnOnce() -> K + Send + 'static,
    cx: &mut App,
) -> Task<()> {
    let manager = manager(cx);
    manager.update(cx, |manager, _| manager.store = StoreState::Loading);
    let opening = cx.background_spawn(async move {
        let keychain = DynKeychain(Box::new(keychain()));
        ProfileStore::open(path, keychain)
    });
    cx.spawn(async move |cx| {
        let opened = opening.await;
        manager.update(cx, |manager, cx| {
            match opened {
                Ok(store) => {
                    manager.profiles = store.list().to_vec();
                    manager.folders = store.folders().to_vec();
                    manager.store = StoreState::Ready(Arc::new(Mutex::new(store)));
                    tracing::info!(profiles = manager.profiles.len(), "connections loaded");
                }
                Err(err) => {
                    tracing::warn!("cannot read the connection file");
                    manager.store = StoreState::Failed(StoreFailure::from_error(&err));
                }
            }
            cx.notify();
        });
    })
}

impl ConnectionManager {
    /// Every saved profile, in the order they were created.
    pub fn profiles(&self) -> &[SavedProfile] {
        &self.profiles
    }

    /// Every folder, sorted by name: those with connections and those without.
    pub fn folders(&self) -> &[FolderPath] {
        &self.folders
    }

    /// The profile `id`: a saved one, or a saved one opened on another database.
    pub fn profile(&self, id: &ProfileId) -> Option<&ConnectionProfile> {
        self.profiles
            .iter()
            .chain(self.on_databases.iter().map(|on| &on.profile))
            .find(|saved| &saved.id == id)
            .map(|saved| &saved.profile)
    }

    /// The saved connections opened on other databases of their server, in the order they
    /// were opened. They are not saved: they last as long as the app runs.
    pub fn on_databases(&self) -> impl Iterator<Item = &SavedProfile> {
        self.on_databases.iter().map(|on| &on.profile)
    }

    /// The saved profile `id` is made from: itself for a saved profile, the saved profile for
    /// one opened on another database.
    pub fn saved_id<'a>(&'a self, id: &'a ProfileId) -> &'a ProfileId {
        self.on_databases
            .iter()
            .find(|on| &on.profile.id == id)
            .map_or(id, |on| &on.saved)
    }

    /// The profile that opens the saved connection behind `id` on `database`: the saved
    /// profile itself when that is its database, else one kept in memory with the saved
    /// profile's settings and `database`, made the first time it is asked for. `None` when
    /// the saved profile doesn't exist.
    pub fn on_database(
        &mut self,
        id: &ProfileId,
        database: &str,
        cx: &mut Context<Self>,
    ) -> Option<ProfileId> {
        let saved_id = self.saved_id(id).clone();
        let saved = self
            .profiles
            .iter()
            .find(|profile| profile.id == saved_id)?;
        if saved.profile.database == database {
            return Some(saved_id);
        }
        if let Some(on) = self
            .on_databases
            .iter()
            .find(|on| on.saved == saved_id && on.database == database)
        {
            return Some(on.profile.id.clone());
        }
        let profile = SavedProfile {
            id: ProfileId::on_database(&saved_id, database),
            profile: on_database_profile(&saved.profile, database, cx),
        };
        let id = profile.id.clone();
        self.on_databases.push(OnDatabase {
            saved: saved_id,
            database: database.to_owned(),
            profile,
        });
        cx.notify();
        Some(id)
    }

    /// The name of the connection `id`: a saved profile's, or "saved name · database" for one
    /// opened on another database, also when `id` was recorded in an earlier run of the app and
    /// that database is not open now. `None` when its saved profile doesn't exist (any more).
    pub fn connection_name(&self, id: &ProfileId, cx: &App) -> Option<String> {
        if let Some(profile) = self.profile(id) {
            return Some(profile.name.clone());
        }
        let (saved_id, database) = id.on_database_of()?;
        let saved = self.profiles.iter().find(|saved| saved.id == saved_id)?;
        Some(on_database_name(&saved.profile, database, cx))
    }

    /// The connection to use for `id`, which may have been recorded in an earlier run of the
    /// app (in the query history or a saved query): `id` itself while it exists; for a saved
    /// connection opened on another database, the profile that opens it there again, made like
    /// the schema browser makes it ([`ConnectionManager::on_database`]). `None` when its saved
    /// profile doesn't exist (any more).
    pub fn resolve(&mut self, id: &ProfileId, cx: &mut Context<Self>) -> Option<ProfileId> {
        if self.profile(id).is_some() {
            return Some(id.clone());
        }
        let (saved_id, database) = id.on_database_of()?;
        self.on_database(&saved_id, database, cx)
    }

    /// Brings the profiles opened on other databases up to date with their saved profiles,
    /// and closes and forgets those whose saved profile was deleted.
    fn sync_on_databases(&mut self, cx: &mut Context<Self>) {
        let mut gone = Vec::new();
        let profiles = &self.profiles;
        self.on_databases.retain_mut(|on| {
            match profiles.iter().find(|saved| saved.id == on.saved) {
                Some(saved) => {
                    on.profile.profile = on_database_profile(&saved.profile, &on.database, cx);
                    true
                }
                None => {
                    gone.push(on.profile.id.clone());
                    false
                }
            }
        });
        for id in gone {
            self.disconnect(&id, cx);
            cx.emit(ManagerEvent::Deleted(id));
        }
    }

    /// Whether the profile file is still being read.
    pub fn is_loading(&self) -> bool {
        matches!(self.store, StoreState::Loading)
    }

    /// Why the profile file couldn't be read, if it couldn't.
    pub fn load_failure(&self) -> Option<&StoreFailure> {
        match &self.store {
            StoreState::Failed(failure) => Some(failure),
            _ => None,
        }
    }

    /// Whether `id`'s connection is open, opening, lost or failed; `None` when it was never
    /// opened.
    pub fn state(&self, id: &ProfileId) -> Option<&SessionState> {
        self.sessions.get(id)
    }

    /// `id`'s connection, while it is open.
    pub fn connection(&self, id: &ProfileId) -> Option<Arc<Connection>> {
        match self.sessions.get(id) {
            Some(SessionState::Open(connection)) => Some(connection.clone()),
            _ => None,
        }
    }

    fn store(&self) -> Result<SharedStore, StoreFailure> {
        match &self.store {
            StoreState::Ready(store) => Ok(store.clone()),
            StoreState::Failed(failure) => Err(failure.clone()),
            StoreState::Missing | StoreState::Loading => Err(StoreFailure::Unavailable),
        }
    }

    /// Runs `operation` on the store off the UI thread, then takes over the store's profiles.
    fn with_store<R: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        operation: impl FnOnce(&mut ProfileStore<DynKeychain>) -> Result<R, StoreError> + Send + 'static,
    ) -> Task<Result<R, StoreFailure>> {
        let store = match self.store() {
            Ok(store) => store,
            Err(failure) => return Task::ready(Err(failure)),
        };
        let running = cx.background_spawn(async move {
            let mut store = store.lock().unwrap_or_else(PoisonError::into_inner);
            let result = operation(&mut store).map_err(|err| StoreFailure::from_error(&err));
            (result, store.list().to_vec(), store.folders().to_vec())
        });
        cx.spawn(async move |this, cx| {
            let (result, profiles, folders) = running.await;
            this.update(cx, |this, cx| {
                this.profiles = profiles;
                this.folders = folders;
                this.sync_on_databases(cx);
                cx.notify();
            })
            .ok();
            result
        })
    }

    /// Saves a new profile, and its password if one is given.
    pub fn create(
        &mut self,
        profile: ConnectionProfile,
        password: Option<Secret>,
        cx: &mut Context<Self>,
    ) -> Task<Result<ProfileId, StoreFailure>> {
        self.with_store(cx, move |store| {
            store.create(profile, password).map(|(id, _)| id)
        })
    }

    /// Replaces the profile `id`'s settings, and changes its password as asked. An open
    /// connection keeps the settings it was opened with until it is opened again: see
    /// [`ConnectionManager::is_outdated`].
    pub fn update(
        &mut self,
        id: ProfileId,
        profile: ConnectionProfile,
        password: PasswordChange,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), StoreFailure>> {
        let changes_password = !matches!(password, PasswordChange::Keep);
        let updating = self.with_store(cx, {
            let id = id.clone();
            move |store| store.update(&id, profile, password).map(|_| ())
        });
        cx.spawn(async move |this, cx| {
            let result = updating.await;
            if result.is_ok() && changes_password {
                this.update(cx, |this, cx| this.password_saved(id, cx)).ok();
            }
            result
        })
    }

    /// Records that the saved profile `id`'s password changed: its connections that are open,
    /// or opening, logged in with the previous one. That includes the ones opened on other
    /// databases of its server.
    fn password_saved(&mut self, id: ProfileId, cx: &mut Context<Self>) {
        let affected: Vec<ProfileId> = self
            .sessions
            .iter()
            .filter(|(session, state)| {
                matches!(state, SessionState::Open(_) | SessionState::Connecting)
                    && self.saved_id(session) == &id
            })
            .map(|(session, _)| session.clone())
            .collect();
        let mut changed = false;
        for session in affected {
            changed |= self.password_changed.insert(session);
        }
        if changed {
            cx.notify();
        }
    }

    /// Whether `id`'s connection is open with settings that are no longer the saved ones: its
    /// server, database, role, TLS settings, read-only mode, extra options or password were
    /// changed since it was opened. Opening it again applies them.
    pub fn is_outdated(&self, id: &ProfileId) -> bool {
        if !matches!(self.sessions.get(id), Some(SessionState::Open(_))) {
            return false;
        }
        if self.password_changed.contains(id) {
            return true;
        }
        match (self.opened_with.get(id), self.profile(id)) {
            (Some(opened), Some(saved)) => !opened.connects_like(saved),
            _ => false,
        }
    }

    /// Saves a copy of the profile `id`, with its password, named `name`.
    pub fn duplicate(
        &mut self,
        id: ProfileId,
        name: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<ProfileId, StoreFailure>> {
        self.with_store(cx, move |store| {
            let mut profile = store
                .get(&id)
                .cloned()
                .ok_or_else(|| StoreError::NotFound(id.clone()))?;
            profile.name = name;
            let password = store.password(&id)?;
            store.create(profile, password).map(|(id, _)| id)
        })
    }

    /// Deletes the profile `id` and its password, closing its connection first.
    pub fn delete(
        &mut self,
        id: ProfileId,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), StoreFailure>> {
        self.disconnect(&id, cx);
        let deleting = self.with_store(cx, {
            let id = id.clone();
            move |store| store.delete(&id)
        });
        cx.spawn(async move |this, cx| {
            let result = deleting.await;
            if result.is_ok() {
                this.update(cx, |_, cx| cx.emit(ManagerEvent::Deleted(id)))
                    .ok();
            }
            result
        })
    }

    /// Creates the empty folder `folder`. Fails when a folder has the same name, ignoring case.
    pub fn create_folder(
        &mut self,
        folder: FolderPath,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), StoreFailure>> {
        self.with_store(cx, move |store| store.create_folder(folder))
    }

    /// Renames the folder `from` to `to`, moving its connections along. Its collapsed state
    /// follows it.
    pub fn rename_folder(
        &mut self,
        from: FolderPath,
        to: FolderPath,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), StoreFailure>> {
        let renaming = self.with_store(cx, {
            let (from, to) = (from.clone(), to.clone());
            move |store| store.rename_folder(&from, to)
        });
        cx.spawn(async move |_, cx| {
            let result = renaming.await;
            if result.is_ok() {
                cx.update(|cx| super::folders::renamed(&from, to, cx));
            }
            result
        })
    }

    /// Deletes the folder `folder`, moving its connections to the top level. Returns how many
    /// moved.
    pub fn delete_folder(
        &mut self,
        folder: FolderPath,
        cx: &mut Context<Self>,
    ) -> Task<Result<usize, StoreFailure>> {
        let deleting = self.with_store(cx, {
            let folder = folder.clone();
            move |store| store.delete_folder(&folder)
        });
        cx.spawn(async move |_, cx| {
            let result = deleting.await;
            if result.is_ok() {
                cx.update(|cx| super::folders::forget(&folder, cx));
            }
            result
        })
    }

    /// Moves the profile `id` into `folder`, created if it is new, or to the top level with
    /// `None`.
    pub fn move_to_folder(
        &mut self,
        id: ProfileId,
        folder: Option<FolderPath>,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), StoreFailure>> {
        self.with_store(cx, move |store| store.move_to_folder(&id, folder))
    }

    /// The password saved for `id`, from this session or the keychain. A profile opened on
    /// another database uses its saved profile's.
    pub fn password(
        &mut self,
        id: ProfileId,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<Secret>, StoreFailure>> {
        let id = self.saved_id(&id).clone();
        self.with_store(cx, move |store| store.password(&id))
    }

    /// The connection runtime, started on first use.
    pub fn runtime(&mut self) -> Result<Arc<Runtime>, ConnectionFailure> {
        if let Some(runtime) = &self.runtime {
            return Ok(runtime.clone());
        }
        let runtime =
            Arc::new(Runtime::new().map_err(|err| ConnectionFailure::no_runtime(err.to_string()))?);
        self.runtime = Some(runtime.clone());
        Ok(runtime)
    }

    /// Opens the connection of profile `id`, with its saved password, or with `password` when
    /// one is given. A connection that is already open is reported as opened again.
    ///
    /// The result comes as a [`ManagerEvent`]: opened, failed, or a password is needed. A
    /// password given here is kept once the connection opens: in the keychain when the profile
    /// saves its password, otherwise for this session.
    pub fn open(
        &mut self,
        id: ProfileId,
        password: Option<Secret>,
        origin: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let Some(profile) = self.profile(&id).cloned() else {
            return Task::ready(());
        };
        match self.sessions.get(&id) {
            Some(SessionState::Open(_)) => {
                cx.emit(ManagerEvent::Opened { id, origin });
                return Task::ready(());
            }
            Some(SessionState::Connecting) => return Task::ready(()),
            _ => {}
        }
        let runtime = match self.runtime() {
            Ok(runtime) => runtime,
            Err(failure) => {
                self.fail(id, failure, origin, cx);
                return Task::ready(());
            }
        };
        self.sessions.insert(id.clone(), SessionState::Connecting);
        self.password_changed.remove(&id);
        cx.notify();
        let given = password.clone();
        let saved = match password {
            Some(password) => Task::ready(Ok(Some(password))),
            None => self.password(id.clone(), cx),
        };
        cx.spawn(async move |this, cx| {
            // Without a readable keychain, connect without the password: the server asks for
            // one if it needs it, and the user is asked in turn.
            let password = saved.await.unwrap_or_else(|_| {
                tracing::warn!("cannot read the saved password");
                None
            });
            let had_password = password.is_some();
            let params = match ConnectParams::from_profile(&profile, password) {
                Ok(params) => params,
                Err(err) => {
                    let failure = ConnectionFailure::from_error(&ConnectError::Config(err));
                    this.update(cx, |this, cx| this.fail(id.clone(), failure, origin, cx))
                        .ok();
                    return;
                }
            };
            let result = runtime.connect(params).await;
            this.update(cx, |this, cx| match result {
                Ok(connection) => this.opened(id, profile, connection, given, origin, cx),
                Err(ConnectError::PasswordRequired) if !had_password => {
                    this.sessions.remove(&id);
                    cx.emit(ManagerEvent::PasswordNeeded { id, origin });
                    cx.notify();
                }
                Err(err) => {
                    this.fail(id, ConnectionFailure::from_error(&err), origin, cx);
                }
            })
            .ok();
        })
    }

    fn fail(
        &mut self,
        id: ProfileId,
        failure: ConnectionFailure,
        origin: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) {
        self.sessions
            .insert(id.clone(), SessionState::Failed(failure));
        cx.emit(ManagerEvent::Failed { id, origin });
        cx.notify();
    }

    fn opened(
        &mut self,
        id: ProfileId,
        profile: ConnectionProfile,
        connection: Connection,
        password: Option<Secret>,
        origin: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) {
        let connection = Arc::new(connection);
        let lost = connection.lost();
        self.sessions
            .insert(id.clone(), SessionState::Open(connection.clone()));
        self.opened_with.insert(id.clone(), profile);
        let watched = Arc::downgrade(&connection);
        self.watchers.insert(
            id.clone(),
            cx.spawn({
                let id = id.clone();
                async move |this, cx| {
                    let (_, reason) = lost.await;
                    this.update(cx, |this, cx| {
                        // Only if the connection that was lost is still the one in use.
                        let current = matches!(
                            this.sessions.get(&id),
                            Some(SessionState::Open(open)) if Arc::as_ptr(open) == watched.as_ptr()
                        );
                        if current {
                            tracing::info!("connection lost");
                            this.sessions.insert(id.clone(), SessionState::Lost(reason));
                            this.watchers.remove(&id);
                            this.transaction_watchers.remove(&id);
                            this.transactions.remove(&id);
                            this.opened_with.remove(&id);
                            this.password_changed.remove(&id);
                            cx.notify();
                        }
                    })
                    .ok();
                }
            }),
        );
        self.transactions.insert(
            id.clone(),
            TransactionStatus {
                state: connection.user().transaction(),
                changes: Some(false),
                auto_commit: !self.manual_commit.contains(&id),
                ending: None,
            },
        );
        let watching = self.watch_transaction(id.clone(), &connection, cx);
        self.transaction_watchers.insert(id.clone(), watching);
        if let Some(password) = password {
            self.keep_password(id.clone(), password, cx);
        }
        cx.emit(ManagerEvent::Opened { id, origin });
        cx.notify();
    }

    /// Keeps a password the user typed for a connection that then opened: for its saved
    /// profile, when it was opened on another database.
    fn keep_password(&mut self, id: ProfileId, password: Secret, cx: &mut Context<Self>) {
        let id = self.saved_id(&id).clone();
        let keeping = self.with_store(cx, move |store| {
            let profile = store
                .get(&id)
                .cloned()
                .ok_or_else(|| StoreError::NotFound(id.clone()))?;
            if profile.save_password {
                store.update(&id, profile, PasswordChange::Set(password))?;
            } else {
                store.remember_for_session(&id, password)?;
            }
            Ok(())
        });
        cx.background_spawn(async move {
            if keeping.await.is_err() {
                tracing::warn!("cannot keep the password");
            }
        })
        .detach();
    }

    /// Follows the transaction state the server reports for `connection`'s user session, and
    /// asks whether an open transaction has written yet, until the connection ends.
    fn watch_transaction(
        &mut self,
        id: ProfileId,
        connection: &Arc<Connection>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let mut watch = connection.user().watch_transaction();
        let watched = Arc::downgrade(connection);
        cx.spawn(async move |this, cx| {
            while let Some(state) = watch.next().await {
                let ask = this
                    .update(cx, |this, cx| this.transaction_reported(&id, state, cx))
                    .unwrap_or(false);
                if !ask {
                    continue;
                }
                let Some(connection) = watched.upgrade() else {
                    break;
                };
                let asking = connection.uncommitted_changes();
                drop(connection);
                let changes = asking.await.ok().flatten();
                this.update(cx, |this, cx| this.changes_reported(&id, changes, cx))
                    .ok();
            }
        })
    }

    /// Records a state the server reported. Returns whether to ask if the transaction has
    /// written yet.
    fn transaction_reported(
        &mut self,
        id: &ProfileId,
        state: TransactionState,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(status) = self.transactions.get_mut(id) else {
            return false;
        };
        let before = *status;
        status.state = state;
        if state == TransactionState::Idle {
            status.changes = Some(false);
        }
        if *status != before {
            cx.notify();
        }
        state == TransactionState::InTransaction && status.changes != Some(true)
    }

    fn changes_reported(&mut self, id: &ProfileId, changes: Option<bool>, cx: &mut Context<Self>) {
        if let Some(status) = self.transactions.get_mut(id)
            && status.state.is_open()
            && status.changes != changes
        {
            status.changes = changes;
            cx.notify();
        }
    }

    /// The transaction state of `id`'s connection, while it is open.
    pub fn transaction(&self, id: &ProfileId) -> Option<&TransactionStatus> {
        self.transactions.get(id)
    }

    /// The connections whose transaction is open, in the order their profiles were created.
    pub fn open_transactions(&self) -> Vec<ProfileId> {
        self.profiles
            .iter()
            .map(|saved| &saved.id)
            .filter(|id| {
                self.transactions
                    .get(*id)
                    .is_some_and(TransactionStatus::is_open)
            })
            .cloned()
            .collect()
    }

    /// How statements on `id`'s connection run: with or without auto-commit.
    pub fn execute_options(&self, id: &ProfileId) -> ExecuteOptions {
        ExecuteOptions {
            auto_commit: !self.manual_commit.contains(id),
        }
    }

    /// Turns auto-commit on or off for `id`'s connection, for as long as the app runs. A
    /// transaction that is open stays open: turning auto-commit on commits nothing.
    pub fn set_auto_commit(&mut self, id: &ProfileId, on: bool, cx: &mut Context<Self>) {
        let changed = if on {
            self.manual_commit.remove(id)
        } else {
            self.manual_commit.insert(id.clone())
        };
        if let Some(status) = self.transactions.get_mut(id) {
            status.auto_commit = on;
        }
        if changed {
            cx.notify();
        }
    }

    /// Commits or rolls back the open transaction of `id`'s connection. Resolves when the
    /// server has done it, with the server's error if it refused, such as a deferred
    /// constraint that fails at `COMMIT`.
    pub fn end_transaction(
        &mut self,
        id: &ProfileId,
        ending: Ending,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), QueryError>> {
        let Some(connection) = self.connection(id) else {
            return Task::ready(Ok(()));
        };
        let running = match ending {
            Ending::Commit => connection.user().commit(),
            Ending::Rollback => connection.user().rollback(),
        };
        if let Some(status) = self.transactions.get_mut(id) {
            status.ending = Some(ending);
            cx.notify();
        }
        let id = id.clone();
        cx.spawn(async move |this, cx| {
            let result = running.await;
            this.update(cx, |this, cx| {
                // The session's state is exact once the command has its answer; the watch may
                // report it a moment later.
                let state = this.connection(&id).map(|c| c.user().transaction());
                if let Some(status) = this.transactions.get_mut(&id) {
                    status.ending = None;
                    if let Some(state) = state {
                        status.state = state;
                        if state == TransactionState::Idle {
                            status.changes = Some(false);
                        }
                    }
                    cx.notify();
                }
            })
            .ok();
            result
        })
    }

    /// Closes the connection of profile `id`, if it is open, and forgets a failed attempt. An
    /// open transaction is rolled back by the server.
    pub fn disconnect(&mut self, id: &ProfileId, cx: &mut Context<Self>) {
        self.watchers.remove(id);
        self.transaction_watchers.remove(id);
        self.transactions.remove(id);
        self.opened_with.remove(id);
        self.password_changed.remove(id);
        if self.sessions.remove(id).is_some() {
            cx.notify();
        }
    }
}
