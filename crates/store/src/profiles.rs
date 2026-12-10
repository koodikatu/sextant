//! Saved connection profiles: settings in a TOML file, passwords in the keychain.
//!
//! [`ProfileStore`] owns the profile file and keeps it in sync with every change. Its writes
//! are atomic. Passwords never go into the file: they are saved in a [`Keychain`], filed under
//! the profile's [`ProfileId`]. When there is no keychain, passwords are kept in memory until the
//! app quits, and nothing else is written.
//!
//! The file also holds the folders that group connections in the sidebar. A folder exists as long
//! as the user keeps it, with or without connections; a profile names the folder it is in.
//!
//! All methods do blocking I/O (files, and D-Bus or Keychain Services calls). Call them off the
//! UI thread.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sextant_core::connection::{
    ConnectionProfile, Environment, ProfileColor, ProfileError, ProfileId, SslMode, TlsSettings,
};
use sextant_core::folder::FolderPath;
use sextant_core::secret::Secret;

use crate::fs::{read_optional, write_atomic};
use crate::keychain::{Keychain, KeychainError};

/// The name of the profile file inside the configuration directory.
pub const PROFILES_FILE: &str = "connections.toml";

/// The version of the profile file format this build writes. Files with a newer version are
/// refused rather than overwritten, so an older build never destroys a newer one's profiles.
///
/// Version 2 added folders. A version 1 file loads with every connection at the top level, and
/// the next write saves version 2.
pub const FORMAT_VERSION: u32 = 2;

/// The comment at the top of every profile file.
const FILE_HEADER: &str = "\
# Sextant connection profiles.
# Passwords are not stored in this file: they are kept in the system keychain.
";

/// A profile together with its identity in the store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedProfile {
    /// The profile's stable identity.
    pub id: ProfileId,
    /// The profile's settings.
    pub profile: ConnectionProfile,
}

/// Where a password given to the store ended up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordStorage {
    /// Saved in the OS keychain.
    Keychain,
    /// Kept in memory until the app quits: there is no usable keychain, or the profile doesn't
    /// save its password.
    Session,
}

/// What to do with a profile's password when the profile is updated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PasswordChange {
    /// Keep the password as it is.
    Keep,
    /// Replace the password.
    Set(Secret),
    /// Forget the password, in the keychain and in memory.
    Clear,
}

/// Why the store couldn't do what was asked.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The profile file couldn't be read or written.
    #[error("cannot access the connection file {}: {source}", path.display())]
    Io {
        /// The profile file.
        path: PathBuf,
        /// What went wrong.
        source: io::Error,
    },
    /// The profile file isn't valid. It is left untouched.
    #[error("the connection file {} is not valid: {reason}", path.display())]
    Invalid {
        /// The profile file.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
    /// The profile file was written by a newer version of the app. It is left untouched.
    #[error(
        "the connection file {} has format version {found}, but this version of the app reads \
         up to {FORMAT_VERSION}",
        path.display()
    )]
    NewerVersion {
        /// The profile file.
        path: PathBuf,
        /// The file's format version.
        found: i64,
    },
    /// The profile can't be saved.
    #[error(transparent)]
    Profile(#[from] ProfileError),
    /// No profile has this id.
    #[error("no connection has the id {0}")]
    NotFound(ProfileId),
    /// No folder has this path.
    #[error("there is no folder named {0}")]
    FolderNotFound(FolderPath),
    /// Another folder already has this name, ignoring case.
    #[error("a folder named {0} already exists")]
    FolderExists(FolderPath),
    /// The keychain failed for a reason other than being unavailable.
    #[error(transparent)]
    Keychain(#[from] KeychainError),
}

/// The saved connection profiles, and their passwords.
pub struct ProfileStore<K> {
    path: PathBuf,
    keychain: K,
    profiles: Vec<SavedProfile>,
    /// Every folder, sorted by name, without duplicates.
    folders: Vec<FolderPath>,
    /// Passwords kept for this run of the app only.
    session: HashMap<ProfileId, Secret>,
}

impl<K: Keychain> ProfileStore<K> {
    /// Opens the profile file at `path`, which need not exist yet. Passwords go to `keychain`.
    ///
    /// Fails without changing anything when the file can't be read, isn't valid, or was written
    /// by a newer version of the app.
    pub fn open(path: impl Into<PathBuf>, keychain: K) -> Result<Self, StoreError> {
        let path = path.into();
        let text = read_optional(&path).map_err(|source| StoreError::Io {
            path: path.clone(),
            source,
        })?;
        let (profiles, folders) = match text {
            Some(text) => parse(&path, &text)?,
            None => (Vec::new(), Vec::new()),
        };
        Ok(Self {
            path,
            keychain,
            profiles,
            folders,
            session: HashMap::new(),
        })
    }

    /// The profile file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Every profile, in the order they were created.
    pub fn list(&self) -> &[SavedProfile] {
        &self.profiles
    }

    /// The profile with this id.
    pub fn get(&self, id: &ProfileId) -> Option<&ConnectionProfile> {
        self.position(id).ok().map(|i| &self.profiles[i].profile)
    }

    /// Every folder, sorted by name: those with connections and those without.
    pub fn folders(&self) -> &[FolderPath] {
        &self.folders
    }

    /// Creates the folder `folder`, empty.
    ///
    /// Fails with [`StoreError::FolderExists`] when a folder has the same name, ignoring case.
    pub fn create_folder(&mut self, folder: FolderPath) -> Result<(), StoreError> {
        if let Some(existing) = self.folders.iter().find(|f| f.same_name(&folder)) {
            return Err(StoreError::FolderExists(existing.clone()));
        }
        let mut folders = self.folders.clone();
        insert_folder(&mut folders, folder);
        self.write(&self.profiles, &folders)?;
        self.folders = folders;
        tracing::debug!("folder created");
        Ok(())
    }

    /// Renames the folder `from` to `to`, and moves its connections along.
    ///
    /// A change of case only is allowed. Fails with [`StoreError::FolderExists`] when another
    /// folder has the name `to`, ignoring case.
    pub fn rename_folder(&mut self, from: &FolderPath, to: FolderPath) -> Result<(), StoreError> {
        self.folder_position(from)?;
        if let Some(existing) = self.folders.iter().find(|f| *f != from && f.same_name(&to)) {
            return Err(StoreError::FolderExists(existing.clone()));
        }
        if *from == to {
            return Ok(());
        }
        let mut folders: Vec<FolderPath> = self
            .folders
            .iter()
            .filter(|f| *f != from)
            .cloned()
            .collect();
        insert_folder(&mut folders, to.clone());
        let mut profiles = self.profiles.clone();
        for saved in &mut profiles {
            if saved.profile.folder.as_ref() == Some(from) {
                saved.profile.folder = Some(to.clone());
            }
        }
        self.write(&profiles, &folders)?;
        self.profiles = profiles;
        self.folders = folders;
        tracing::debug!("folder renamed");
        Ok(())
    }

    /// Deletes the folder `folder`. Its connections are kept: they move to the top level.
    /// Returns how many moved.
    pub fn delete_folder(&mut self, folder: &FolderPath) -> Result<usize, StoreError> {
        let index = self.folder_position(folder)?;
        let mut folders = self.folders.clone();
        folders.remove(index);
        let mut profiles = self.profiles.clone();
        let mut moved = 0;
        for saved in &mut profiles {
            if saved.profile.folder.as_ref() == Some(folder) {
                saved.profile.folder = None;
                moved += 1;
            }
        }
        self.write(&profiles, &folders)?;
        self.profiles = profiles;
        self.folders = folders;
        tracing::debug!(moved, "folder deleted");
        Ok(moved)
    }

    /// Moves the profile `id` into `folder`, or to the top level with `None`. A folder that
    /// doesn't exist yet is created.
    pub fn move_to_folder(
        &mut self,
        id: &ProfileId,
        folder: Option<FolderPath>,
    ) -> Result<(), StoreError> {
        let index = self.position(id)?;
        let mut profiles = self.profiles.clone();
        profiles[index].profile.folder = folder;
        let folders = self.folders_with(&profiles[index].profile);
        self.write(&profiles, &folders)?;
        self.profiles = profiles;
        self.folders = folders;
        tracing::debug!(%id, "connection moved");
        Ok(())
    }

    /// Saves a new profile and, if given, its password. Returns the new profile's id and where
    /// the password went.
    ///
    /// The password goes to the keychain when the profile saves its password and a keychain is
    /// available, and is kept in memory for this session otherwise.
    pub fn create(
        &mut self,
        profile: ConnectionProfile,
        password: Option<Secret>,
    ) -> Result<(ProfileId, Option<PasswordStorage>), StoreError> {
        profile.validate()?;
        let id = ProfileId::new(uuid::Uuid::new_v4().to_string());
        // The password first: if it can't be stored, no profile is created.
        let storage = match password {
            Some(password) => Some(self.store_password(&id, &profile, password)?),
            None => None,
        };
        let folders = self.folders_with(&profile);
        let mut profiles = self.profiles.clone();
        profiles.push(SavedProfile {
            id: id.clone(),
            profile,
        });
        if let Err(err) = self.write(&profiles, &folders) {
            // Undo the password, so no keychain entry outlives its missing profile. The write
            // error is the one to report; a failure to undo only leaves an unused entry.
            self.session.remove(&id);
            if storage == Some(PasswordStorage::Keychain) {
                let _ignored = self.keychain.delete(id.as_str());
            }
            return Err(err);
        }
        self.profiles = profiles;
        self.folders = folders;
        tracing::debug!(%id, ?storage, "connection profile created");
        Ok((id, storage))
    }

    /// Replaces the settings of the profile `id`, and changes its password as asked. Returns
    /// where a new password went.
    ///
    /// When the profile no longer saves its password, its keychain entry is deleted.
    pub fn update(
        &mut self,
        id: &ProfileId,
        profile: ConnectionProfile,
        password: PasswordChange,
    ) -> Result<Option<PasswordStorage>, StoreError> {
        profile.validate()?;
        let index = self.position(id)?;
        let folders = self.folders_with(&profile);
        let mut profiles = self.profiles.clone();
        profiles[index].profile = profile.clone();
        self.write(&profiles, &folders)?;
        self.profiles = profiles;
        self.folders = folders;

        let storage = match password {
            PasswordChange::Keep => None,
            PasswordChange::Set(password) => Some(self.store_password(id, &profile, password)?),
            PasswordChange::Clear => {
                self.session.remove(id);
                self.delete_from_keychain(id)?;
                None
            }
        };
        if !profile.save_password {
            self.delete_from_keychain(id)?;
        }
        tracing::debug!(%id, ?storage, "connection profile updated");
        Ok(storage)
    }

    /// Deletes the profile `id` and its password, from the keychain and from memory.
    ///
    /// The keychain entry is deleted first, so a profile is only removed once its password is
    /// gone. When there is no keychain at all, the profile is removed anyway.
    pub fn delete(&mut self, id: &ProfileId) -> Result<(), StoreError> {
        let index = self.position(id)?;
        self.delete_from_keychain(id)?;
        self.session.remove(id);
        let mut profiles = self.profiles.clone();
        profiles.remove(index);
        self.write(&profiles, &self.folders)?;
        self.profiles = profiles;
        tracing::debug!(%id, "connection profile deleted");
        Ok(())
    }

    /// The password of the profile `id`: the one kept for this session, or else the one in the
    /// keychain. `None` when there is neither: the app then asks for it, and can keep the
    /// answer with [`ProfileStore::remember_for_session`].
    pub fn password(&self, id: &ProfileId) -> Result<Option<Secret>, StoreError> {
        let index = self.position(id)?;
        if let Some(password) = self.session.get(id) {
            return Ok(Some(password.clone()));
        }
        if !self.profiles[index].profile.save_password {
            return Ok(None);
        }
        match self.keychain.get(id.as_str()) {
            Ok(password) => Ok(password),
            Err(KeychainError::Unavailable(reason)) => {
                tracing::warn!(%id, %reason, "cannot read the password from the keychain");
                Ok(None)
            }
            Err(err) => Err(err.into()),
        }
    }

    /// Keeps `password` in memory for the profile `id` until the app quits. Nothing is written.
    pub fn remember_for_session(
        &mut self,
        id: &ProfileId,
        password: Secret,
    ) -> Result<(), StoreError> {
        self.position(id)?;
        self.session.insert(id.clone(), password);
        Ok(())
    }

    fn folder_position(&self, folder: &FolderPath) -> Result<usize, StoreError> {
        self.folders
            .iter()
            .position(|f| f == folder)
            .ok_or_else(|| StoreError::FolderNotFound(folder.clone()))
    }

    /// The folders, with `profile`'s folder added if it is new.
    fn folders_with(&self, profile: &ConnectionProfile) -> Vec<FolderPath> {
        let mut folders = self.folders.clone();
        if let Some(folder) = &profile.folder {
            insert_folder(&mut folders, folder.clone());
        }
        folders
    }

    fn position(&self, id: &ProfileId) -> Result<usize, StoreError> {
        self.profiles
            .iter()
            .position(|saved| &saved.id == id)
            .ok_or_else(|| StoreError::NotFound(id.clone()))
    }

    fn store_password(
        &mut self,
        id: &ProfileId,
        profile: &ConnectionProfile,
        password: Secret,
    ) -> Result<PasswordStorage, StoreError> {
        if profile.save_password {
            match self.keychain.set(id.as_str(), &password) {
                Ok(()) => {
                    self.session.remove(id);
                    return Ok(PasswordStorage::Keychain);
                }
                Err(KeychainError::Unavailable(reason)) => {
                    tracing::warn!(
                        %id,
                        %reason,
                        "no keychain: keeping the password in memory for this session"
                    );
                }
                Err(err) => return Err(err.into()),
            }
        }
        self.session.insert(id.clone(), password);
        Ok(PasswordStorage::Session)
    }

    fn delete_from_keychain(&self, id: &ProfileId) -> Result<(), StoreError> {
        match self.keychain.delete(id.as_str()) {
            Ok(()) => Ok(()),
            Err(KeychainError::Unavailable(reason)) => {
                tracing::warn!(%id, %reason, "cannot delete the password from the keychain");
                Ok(())
            }
            Err(err) => Err(err.into()),
        }
    }

    fn write(&self, profiles: &[SavedProfile], folders: &[FolderPath]) -> Result<(), StoreError> {
        let text = serialize(profiles, folders).map_err(|err| StoreError::Invalid {
            path: self.path.clone(),
            reason: err.to_string(),
        })?;
        write_atomic(&self.path, text.as_bytes()).map_err(|source| StoreError::Io {
            path: self.path.clone(),
            source,
        })
    }
}

/// Adds `folder` to the sorted `folders`, unless it is there already.
fn insert_folder(folders: &mut Vec<FolderPath>, folder: FolderPath) {
    if let Err(index) = folders.binary_search(&folder) {
        folders.insert(index, folder);
    }
}

/// The profile file, as written to disk. Separate from the domain types so that the file format
/// only changes on purpose, with a new [`FORMAT_VERSION`].
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileV2 {
    version: u32,
    /// Every folder, also those without connections. Added in version 2.
    #[serde(default, rename = "folder", skip_serializing_if = "Vec::is_empty")]
    folders: Vec<FolderV2>,
    #[serde(default, rename = "connection", skip_serializing_if = "Vec::is_empty")]
    connections: Vec<RecordV2>,
}

/// A folder: its path from the top level, one name per level.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FolderV2 {
    path: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordV2 {
    id: String,
    name: String,
    host: String,
    port: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    database: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    user: String,
    save_password: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    environment: Option<String>,
    #[serde(default)]
    read_only: bool,
    /// The user's protected mark. Absent means it follows the environment, so files written
    /// before the mark existed load unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    protected: Option<bool>,
    /// Written only when off, so files of users who never turn it off stay as they were.
    #[serde(default = "keep_history_default", skip_serializing_if = "is_true")]
    history: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    color: Option<String>,
    /// The path of the folder the connection is in; absent at the top level. Added in version 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder: Option<Vec<String>>,
    #[serde(default)]
    tls: TlsV1,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    options: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TlsV1 {
    #[serde(default = "default_sslmode")]
    sslmode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root_cert: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_cert: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_key: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    crl: Option<PathBuf>,
}

impl Default for TlsV1 {
    fn default() -> Self {
        Self {
            sslmode: default_sslmode(),
            root_cert: None,
            client_cert: None,
            client_key: None,
            crl: None,
        }
    }
}

fn keep_history_default() -> bool {
    true
}

// serde's `skip_serializing_if` passes a reference.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_true(value: &bool) -> bool {
    *value
}

fn default_sslmode() -> String {
    SslMode::default().as_str().to_owned()
}

impl From<&SavedProfile> for RecordV2 {
    fn from(saved: &SavedProfile) -> Self {
        let p = &saved.profile;
        Self {
            id: saved.id.as_str().to_owned(),
            name: p.name.clone(),
            host: p.host.clone(),
            port: p.port,
            database: p.database.clone(),
            user: p.user.clone(),
            save_password: p.save_password,
            environment: p.environment.map(|env| env.key().to_owned()),
            read_only: p.read_only,
            protected: p.protected,
            history: p.keep_history,
            color: p.color.map(|color| color.key().to_owned()),
            folder: p.folder.as_ref().map(|folder| folder.names().to_vec()),
            tls: TlsV1 {
                sslmode: p.tls.mode.as_str().to_owned(),
                root_cert: p.tls.root_cert.clone(),
                client_cert: p.tls.client_cert.clone(),
                client_key: p.tls.client_key.clone(),
                crl: p.tls.crl.clone(),
            },
            options: p.options.clone(),
        }
    }
}

impl TryFrom<RecordV2> for SavedProfile {
    type Error = String;

    fn try_from(record: RecordV2) -> Result<Self, Self::Error> {
        let environment = record
            .environment
            .map(|key| Environment::from_key(&key).ok_or(format!("unknown environment `{key}`")))
            .transpose()?;
        let color = record
            .color
            .map(|key| ProfileColor::from_key(&key).ok_or(format!("unknown color `{key}`")))
            .transpose()?;
        let folder = record
            .folder
            .map(|path| FolderPath::from_names(path).map_err(|err| err.to_string()))
            .transpose()?;
        let mode = record
            .tls
            .sslmode
            .parse::<SslMode>()
            .map_err(|err| err.to_string())?;
        let profile = ConnectionProfile {
            name: record.name,
            host: record.host,
            port: record.port,
            database: record.database,
            user: record.user,
            save_password: record.save_password,
            tls: TlsSettings {
                mode,
                root_cert: record.tls.root_cert,
                client_cert: record.tls.client_cert,
                client_key: record.tls.client_key,
                crl: record.tls.crl,
            },
            environment,
            read_only: record.read_only,
            protected: record.protected,
            keep_history: record.history,
            color,
            folder,
            options: record.options,
        };
        profile.validate().map_err(|err| err.to_string())?;
        if record.id.is_empty() {
            return Err(String::from("a connection has an empty id"));
        }
        Ok(Self {
            id: ProfileId::new(record.id),
            profile,
        })
    }
}

/// Reads a profile file, upgrading older formats. Returns the profiles and the folders, sorted.
fn parse(path: &Path, text: &str) -> Result<(Vec<SavedProfile>, Vec<FolderPath>), StoreError> {
    let invalid = |reason: String| StoreError::Invalid {
        path: path.to_owned(),
        reason,
    };
    let table: toml::Table = toml::from_str(text).map_err(|err| invalid(err.to_string()))?;
    let version = match table.get("version") {
        Some(toml::Value::Integer(version)) => *version,
        Some(_) => return Err(invalid(String::from("`version` is not a number"))),
        None => return Err(invalid(String::from("`version` is missing"))),
    };
    if version > i64::from(FORMAT_VERSION) {
        return Err(StoreError::NewerVersion {
            path: path.to_owned(),
            found: version,
        });
    }
    if version < 1 {
        return Err(invalid(format!("unknown format version {version}")));
    }
    // Each migration turns `table` into the next version.
    if version == 1 {
        upgrade_from_v1(&table).map_err(invalid)?;
    }
    let file: FileV2 = table
        .try_into()
        .map_err(|err: toml::de::Error| invalid(err.to_string()))?;

    let mut folders: Vec<FolderPath> = Vec::with_capacity(file.folders.len());
    for (index, record) in file.folders.into_iter().enumerate() {
        let folder = FolderPath::from_names(record.path)
            .map_err(|err| invalid(format!("folder {}: {err}", index + 1)))?;
        if folders.contains(&folder) {
            return Err(invalid(format!(
                "folder {}: the folder {folder} is listed twice",
                index + 1
            )));
        }
        folders.push(folder);
    }
    folders.sort();

    let mut profiles: Vec<SavedProfile> = Vec::with_capacity(file.connections.len());
    for (index, record) in file.connections.into_iter().enumerate() {
        let saved = SavedProfile::try_from(record)
            .map_err(|reason| invalid(format!("connection {}: {reason}", index + 1)))?;
        if profiles.iter().any(|other| other.id == saved.id) {
            return Err(invalid(format!(
                "connection {}: the id {} is used twice",
                index + 1,
                saved.id
            )));
        }
        if let Some(folder) = &saved.profile.folder {
            insert_folder(&mut folders, folder.clone());
        }
        profiles.push(saved);
    }
    Ok((profiles, folders))
}

/// Checks that a version 1 file holds nothing that came with version 2, so that a file mixing
/// the two is refused as any file with unknown keys is. Its connections have no folder: they all
/// load at the top level, with no other change.
fn upgrade_from_v1(table: &toml::Table) -> Result<(), String> {
    let unknown = || String::from("unknown field `folder` in format version 1");
    if table.contains_key("folder") {
        return Err(unknown());
    }
    let has_folder = |record: &toml::Value| {
        record
            .as_table()
            .is_some_and(|record| record.contains_key("folder"))
    };
    match table.get("connection") {
        Some(toml::Value::Array(records)) if records.iter().any(has_folder) => Err(unknown()),
        _ => Ok(()),
    }
}

/// Writes profiles and folders in the current file format.
fn serialize(
    profiles: &[SavedProfile],
    folders: &[FolderPath],
) -> Result<String, toml::ser::Error> {
    let file = FileV2 {
        version: FORMAT_VERSION,
        folders: folders
            .iter()
            .map(|folder| FolderV2 {
                path: folder.names().to_vec(),
            })
            .collect(),
        connections: profiles.iter().map(RecordV2::from).collect(),
    };
    Ok(format!("{FILE_HEADER}\n{}", toml::to_string_pretty(&file)?))
}

#[cfg(test)]
mod tests;
