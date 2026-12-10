use std::ffi::OsString;
use std::fs;
use std::sync::{Arc, Mutex, PoisonError};

use super::*;

const PASSWORD: &str = "correct-horse-battery-staple";

/// An in-memory keychain whose availability and failures the test controls. Clones share their
/// entries, so a test can look inside after handing one to the store.
#[derive(Clone, Default)]
struct FakeKeychain(Arc<Mutex<FakeState>>);

#[derive(Default)]
struct FakeState {
    entries: HashMap<String, Secret>,
    unavailable: bool,
    fail_next: Option<KeychainError>,
}

impl FakeKeychain {
    fn unavailable() -> Self {
        let keychain = Self::default();
        keychain.state().unavailable = true;
        keychain
    }

    fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn entry(&self, id: &ProfileId) -> Option<Secret> {
        self.state().entries.get(id.as_str()).cloned()
    }

    fn len(&self) -> usize {
        self.state().entries.len()
    }

    fn fail_next(&self, err: KeychainError) {
        self.state().fail_next = Some(err);
    }

    fn check(&self) -> Result<std::sync::MutexGuard<'_, FakeState>, KeychainError> {
        let mut state = self.state();
        if let Some(err) = state.fail_next.take() {
            return Err(err);
        }
        if state.unavailable {
            return Err(KeychainError::Unavailable("no keychain in tests".into()));
        }
        Ok(state)
    }
}

impl Keychain for FakeKeychain {
    fn get(&self, account: &str) -> Result<Option<Secret>, KeychainError> {
        Ok(self.check()?.entries.get(account).cloned())
    }

    fn set(&self, account: &str, secret: &Secret) -> Result<(), KeychainError> {
        self.check()?.entries.insert(account.into(), secret.clone());
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<(), KeychainError> {
        self.check()?.entries.remove(account);
        Ok(())
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    keychain: FakeKeychain,
    store: ProfileStore<FakeKeychain>,
}

impl Fixture {
    fn new(keychain: FakeKeychain) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = ProfileStore::open(dir.path().join(PROFILES_FILE), keychain.clone()).unwrap();
        Self {
            dir,
            keychain,
            store,
        }
    }

    fn file(&self) -> String {
        fs::read_to_string(self.store.path()).unwrap()
    }

    /// Every file and directory under the fixture's directory.
    fn files(&self) -> Vec<OsString> {
        fs::read_dir(self.dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect()
    }

    fn reopen(&self) -> ProfileStore<FakeKeychain> {
        ProfileStore::open(self.store.path(), self.keychain.clone()).unwrap()
    }
}

fn profile(name: &str) -> ConnectionProfile {
    let mut profile = ConnectionProfile::new(name, "db.test");
    profile.database = "shop".into();
    profile.user = "app".into();
    profile
}

/// A profile with every field set, to check nothing is lost on disk.
fn full_profile() -> ConnectionProfile {
    let mut p = profile("Shop (production)");
    p.port = 6432;
    p.save_password = true;
    p.tls = TlsSettings {
        mode: SslMode::VerifyFull,
        root_cert: Some("/certs/root.crt".into()),
        client_cert: Some("/certs/client.crt".into()),
        client_key: Some("/certs/client.key".into()),
        crl: Some("/certs/root.crl".into()),
    };
    p.environment = Some(Environment::Production);
    p.read_only = true;
    p.protected = Some(false);
    p.keep_history = false;
    p.color = Some(ProfileColor::Violet);
    p.folder = Some(folder("Clients \"EU\""));
    p.options
        .insert("application_name".into(), "Sextant test".into());
    p.options.insert("connect_timeout".into(), "10".into());
    p
}

fn folder(name: &str) -> FolderPath {
    FolderPath::new(name).unwrap()
}

fn secret() -> Secret {
    Secret::new(PASSWORD)
}

#[test]
fn create_list_update_and_delete_profiles() {
    let mut f = Fixture::new(FakeKeychain::default());
    assert!(f.store.list().is_empty());

    let (shop, _) = f.store.create(profile("Shop"), None).unwrap();
    let (blog, _) = f.store.create(full_profile(), None).unwrap();
    assert_ne!(shop, blog);
    let names: Vec<_> = f.store.list().iter().map(|s| &s.profile.name).collect();
    assert_eq!(names, ["Shop", "Shop (production)"]);
    assert_eq!(f.store.get(&blog), Some(&full_profile()));

    let mut renamed = profile("Shop (dev)");
    renamed.environment = Some(Environment::Development);
    f.store
        .update(&shop, renamed.clone(), PasswordChange::Keep)
        .unwrap();
    assert_eq!(f.store.get(&shop), Some(&renamed));

    // Everything survives a restart.
    let reopened = f.reopen();
    assert_eq!(reopened.list(), f.store.list());

    f.store.delete(&shop).unwrap();
    assert_eq!(f.store.get(&shop), None);
    assert_eq!(f.store.list().len(), 1);
    assert_eq!(f.reopen().list(), f.store.list());
}

#[test]
fn passwords_live_in_the_keychain() {
    let mut f = Fixture::new(FakeKeychain::default());
    let (id, storage) = f.store.create(profile("Shop"), Some(secret())).unwrap();
    assert_eq!(storage, Some(PasswordStorage::Keychain));
    assert_eq!(f.keychain.entry(&id), Some(secret()));
    assert_eq!(f.store.password(&id).unwrap(), Some(secret()));
    // A restart still finds it.
    assert_eq!(f.reopen().password(&id).unwrap(), Some(secret()));

    let changed = Secret::new("new-password");
    let storage = f
        .store
        .update(&id, profile("Shop"), PasswordChange::Set(changed.clone()))
        .unwrap();
    assert_eq!(storage, Some(PasswordStorage::Keychain));
    assert_eq!(f.keychain.entry(&id), Some(changed.clone()));
    assert_eq!(f.store.password(&id).unwrap(), Some(changed));

    f.store
        .update(&id, profile("Shop"), PasswordChange::Clear)
        .unwrap();
    assert_eq!(f.keychain.entry(&id), None);
    assert_eq!(f.store.password(&id).unwrap(), None);
}

#[test]
fn deleting_a_profile_deletes_its_keychain_entry() {
    let mut f = Fixture::new(FakeKeychain::default());
    let (shop, _) = f.store.create(profile("Shop"), Some(secret())).unwrap();
    let (blog, _) = f
        .store
        .create(profile("Blog"), Some(Secret::new("other")))
        .unwrap();
    assert_eq!(f.keychain.len(), 2);

    f.store.delete(&shop).unwrap();
    assert_eq!(f.keychain.entry(&shop), None);
    assert_eq!(f.keychain.entry(&blog), Some(Secret::new("other")));
    assert!(matches!(
        f.store.password(&shop),
        Err(StoreError::NotFound(id)) if id == shop
    ));
}

#[test]
fn the_profile_file_never_contains_a_password() {
    for keychain in [FakeKeychain::default(), FakeKeychain::unavailable()] {
        let mut f = Fixture::new(keychain);
        let (id, _) = f.store.create(full_profile(), Some(secret())).unwrap();
        let mut not_saved = profile("Not saved");
        not_saved.save_password = false;
        f.store.create(not_saved, Some(secret())).unwrap();
        f.store
            .update(&id, full_profile(), PasswordChange::Set(secret()))
            .unwrap();

        let file = f.file();
        assert!(file.contains("Shop (production)"), "{file}");
        assert!(!file.contains(PASSWORD), "{file}");
        assert!(
            !file
                .lines()
                .any(|line| line.trim_start().starts_with("password")),
            "{file}"
        );
        assert_eq!(f.files(), [OsString::from(PROFILES_FILE)]);
    }
}

#[test]
fn without_a_keychain_passwords_stay_in_memory_only() {
    let mut f = Fixture::new(FakeKeychain::unavailable());
    let (id, storage) = f.store.create(profile("Shop"), Some(secret())).unwrap();
    assert_eq!(storage, Some(PasswordStorage::Session));
    assert_eq!(f.store.password(&id).unwrap(), Some(secret()));
    assert_eq!(f.keychain.len(), 0);
    assert_eq!(f.files(), [OsString::from(PROFILES_FILE)]);

    // After a restart the password is gone and has to be asked for again.
    let mut reopened = f.reopen();
    assert_eq!(reopened.password(&id).unwrap(), None);
    reopened.remember_for_session(&id, secret()).unwrap();
    assert_eq!(reopened.password(&id).unwrap(), Some(secret()));

    // Deleting works without a keychain too.
    f.store.delete(&id).unwrap();
    assert!(f.store.list().is_empty());
}

#[test]
fn a_keychain_that_comes_back_takes_over_from_memory() {
    let mut f = Fixture::new(FakeKeychain::unavailable());
    let (id, _) = f.store.create(profile("Shop"), Some(secret())).unwrap();
    f.keychain.state().unavailable = false;
    let changed = Secret::new("changed");
    let storage = f
        .store
        .update(&id, profile("Shop"), PasswordChange::Set(changed.clone()))
        .unwrap();
    assert_eq!(storage, Some(PasswordStorage::Keychain));
    assert_eq!(f.store.password(&id).unwrap(), Some(changed));
}

#[test]
fn profiles_that_dont_save_the_password_keep_it_for_the_session() {
    let mut f = Fixture::new(FakeKeychain::default());
    let (id, _) = f.store.create(profile("Shop"), Some(secret())).unwrap();
    assert!(f.keychain.entry(&id).is_some());

    let mut ask = profile("Shop");
    ask.save_password = false;
    let storage = f
        .store
        .update(&id, ask.clone(), PasswordChange::Keep)
        .unwrap();
    assert_eq!(storage, None);
    assert_eq!(f.keychain.entry(&id), None, "the saved password is removed");
    assert_eq!(f.store.password(&id).unwrap(), None);

    let storage = f
        .store
        .update(&id, ask.clone(), PasswordChange::Set(secret()))
        .unwrap();
    assert_eq!(storage, Some(PasswordStorage::Session));
    assert_eq!(f.keychain.entry(&id), None);
    assert_eq!(f.store.password(&id).unwrap(), Some(secret()));

    let (other, storage) = f.store.create(ask, Some(secret())).unwrap();
    assert_eq!(storage, Some(PasswordStorage::Session));
    assert_eq!(f.keychain.entry(&other), None);
    assert_eq!(f.reopen().password(&other).unwrap(), None);
}

#[test]
fn keychain_failures_are_reported_and_change_nothing() {
    let failed = || KeychainError::Failed("denied".into());
    let mut f = Fixture::new(FakeKeychain::default());

    f.keychain.fail_next(failed());
    assert!(matches!(
        f.store.create(profile("Shop"), Some(secret())),
        Err(StoreError::Keychain(KeychainError::Failed(_)))
    ));
    assert!(f.store.list().is_empty());
    assert!(f.files().is_empty(), "nothing was written");

    let (id, _) = f.store.create(profile("Shop"), Some(secret())).unwrap();
    f.keychain.fail_next(failed());
    assert!(matches!(f.store.delete(&id), Err(StoreError::Keychain(_))));
    assert_eq!(f.reopen().list().len(), 1, "the profile is kept");
    assert_eq!(f.keychain.entry(&id), Some(secret()));

    f.keychain.fail_next(failed());
    assert!(matches!(
        f.store.password(&id),
        Err(StoreError::Keychain(_))
    ));

    f.keychain.fail_next(failed());
    assert!(matches!(
        f.store.update(&id, profile("Shop"), PasswordChange::Clear),
        Err(StoreError::Keychain(_))
    ));
}

#[test]
fn an_unavailable_keychain_on_read_means_no_password() {
    let mut f = Fixture::new(FakeKeychain::default());
    let (id, _) = f.store.create(profile("Shop"), Some(secret())).unwrap();
    f.keychain
        .fail_next(KeychainError::Unavailable("locked".into()));
    assert_eq!(f.store.password(&id).unwrap(), None);
    assert_eq!(f.store.password(&id).unwrap(), Some(secret()));
}

#[test]
fn a_failed_write_changes_nothing() {
    let mut f = Fixture::new(FakeKeychain::default());
    let (kept, _) = f.store.create(profile("Kept"), None).unwrap();
    let before = f.store.list().to_vec();

    // Replace the profile file with a directory: every write now fails.
    fs::remove_file(f.store.path()).unwrap();
    fs::create_dir(f.store.path()).unwrap();
    fs::write(f.store.path().join("blocker"), "").unwrap();

    assert!(matches!(
        f.store.create(profile("Shop"), Some(secret())),
        Err(StoreError::Io { .. })
    ));
    assert_eq!(f.keychain.len(), 0, "the new password was rolled back");

    let mut unavailable = Fixture::new(FakeKeychain::unavailable());
    fs::create_dir(unavailable.store.path()).unwrap();
    fs::write(unavailable.store.path().join("blocker"), "").unwrap();
    assert!(
        unavailable
            .store
            .create(profile("Shop"), Some(secret()))
            .is_err()
    );
    assert!(unavailable.store.session.is_empty());

    assert!(matches!(
        f.store
            .update(&kept, profile("Renamed"), PasswordChange::Keep),
        Err(StoreError::Io { .. })
    ));
    assert!(matches!(f.store.delete(&kept), Err(StoreError::Io { .. })));
    assert_eq!(f.store.list(), before);
}

#[test]
fn invalid_profiles_are_refused() {
    let mut f = Fixture::new(FakeKeychain::default());
    let mut nameless = profile("x");
    nameless.name.clear();
    assert!(matches!(
        f.store.create(nameless.clone(), Some(secret())),
        Err(StoreError::Profile(ProfileError::EmptyName))
    ));
    assert_eq!(f.keychain.len(), 0);
    assert!(f.files().is_empty());

    let (id, _) = f.store.create(profile("Shop"), None).unwrap();
    let mut secret_option = profile("Shop");
    secret_option
        .options
        .insert("password".into(), PASSWORD.into());
    assert!(matches!(
        f.store.update(&id, secret_option, PasswordChange::Keep),
        Err(StoreError::Profile(ProfileError::SecretOption(_)))
    ));
    assert!(!f.file().contains(PASSWORD));
}

#[test]
fn unknown_ids_are_reported() {
    let mut f = Fixture::new(FakeKeychain::default());
    let missing = ProfileId::new("missing");
    let not_found = |result: Result<(), StoreError>| {
        assert!(matches!(result, Err(StoreError::NotFound(id)) if id.as_str() == "missing"));
    };
    not_found(f.store.delete(&missing));
    not_found(
        f.store
            .update(&missing, profile("x"), PasswordChange::Keep)
            .map(|_| ()),
    );
    not_found(f.store.password(&missing).map(|_| ()));
    not_found(f.store.remember_for_session(&missing, secret()));
    assert_eq!(f.store.get(&missing), None);
    assert_eq!(
        StoreError::NotFound(missing).to_string(),
        "no connection has the id missing"
    );
}

#[test]
fn the_file_format_is_stable() {
    let saved = [
        SavedProfile {
            id: ProfileId::new("0c5a7f4e-0000-4000-8000-000000000001"),
            profile: full_profile(),
        },
        SavedProfile {
            id: ProfileId::new("0c5a7f4e-0000-4000-8000-000000000002"),
            profile: ConnectionProfile::new("Local", "localhost"),
        },
    ];
    let folders = [folder("Clients \"EU\""), folder("Empty, for now")];
    let text = serialize(&saved, &folders).unwrap();
    let expected = r#"# Sextant connection profiles.
# Passwords are not stored in this file: they are kept in the system keychain.

version = 2

[[folder]]
path = ['Clients "EU"']

[[folder]]
path = ["Empty, for now"]

[[connection]]
id = "0c5a7f4e-0000-4000-8000-000000000001"
name = "Shop (production)"
host = "db.test"
port = 6432
database = "shop"
user = "app"
save_password = true
environment = "production"
read_only = true
protected = false
history = false
color = "violet"
folder = ['Clients "EU"']

[connection.tls]
sslmode = "verify-full"
root_cert = "/certs/root.crt"
client_cert = "/certs/client.crt"
client_key = "/certs/client.key"
crl = "/certs/root.crl"

[connection.options]
application_name = "Sextant test"
connect_timeout = "10"

[[connection]]
id = "0c5a7f4e-0000-4000-8000-000000000002"
name = "Local"
host = "localhost"
port = 5432
save_password = true
read_only = false

[connection.tls]
sslmode = "prefer"
"#;
    assert_eq!(text, expected);
    assert_eq!(
        parse(Path::new("x"), &text).unwrap(),
        (saved.to_vec(), folders.to_vec())
    );
    assert_eq!(
        serialize(&[], &[]).unwrap(),
        format!("{FILE_HEADER}\nversion = 2\n")
    );
}

#[test]
fn minimal_hand_written_profiles_get_defaults() {
    let text = r#"
version = 1

[[connection]]
id = "a"
name = "Local"
host = "localhost"
port = 5432
save_password = false
"#;
    let (saved, folders) = parse(Path::new("x"), text).unwrap();
    assert!(folders.is_empty());
    let mut expected = ConnectionProfile::new("Local", "localhost");
    expected.save_password = false;
    assert_eq!(saved[0].profile, expected);
    assert!(
        saved[0].profile.keep_history,
        "history is kept unless turned off"
    );
    assert_eq!(saved[0].profile.protected, None);
}

/// Files written before the protected mark existed have no `protected` key: they load with the
/// mark unset, so production stays protected and other environments don't, and saving them
/// again writes no `protected` key either.
#[test]
fn files_without_the_protected_mark_keep_todays_behavior() {
    let text = r#"version = 1

[[connection]]
id = "a"
name = "Shop"
host = "db.test"
port = 5432
save_password = true
environment = "production"
read_only = false

[connection.tls]
sslmode = "prefer"

[[connection]]
id = "b"
name = "Shop copy"
host = "db.test"
port = 5432
save_password = true
environment = "staging"
read_only = false

[connection.tls]
sslmode = "prefer"
"#;
    let (saved, folders) = parse(Path::new("x"), text).unwrap();
    assert_eq!(saved[0].profile.protected, None);
    assert!(
        saved[0].profile.is_protected(),
        "production stays protected"
    );
    assert_eq!(saved[1].profile.protected, None);
    assert!(
        !saved[1].profile.is_protected(),
        "staging stays unprotected"
    );
    // Saved again, only the version changes.
    let rewritten = serialize(&saved, &folders).unwrap();
    assert_eq!(
        rewritten,
        format!(
            "{FILE_HEADER}\n{}",
            text.replace("version = 1", "version = 2")
        )
    );
}

#[test]
fn the_protected_mark_round_trips_through_the_file() {
    let mut f = Fixture::new(FakeKeychain::default());
    let mut staging = profile("Shop copy");
    staging.environment = Some(Environment::Staging);
    staging.protected = Some(true);
    let mut production = profile("Shop");
    production.environment = Some(Environment::Production);
    production.protected = Some(false);
    let (staging_id, _) = f.store.create(staging.clone(), None).unwrap();
    let (production_id, _) = f.store.create(production.clone(), None).unwrap();

    let file = f.file();
    assert!(file.contains("protected = true"), "{file}");
    assert!(file.contains("protected = false"), "{file}");
    let reopened = f.reopen();
    assert_eq!(reopened.get(&staging_id), Some(&staging));
    assert!(staging.is_protected());
    assert_eq!(reopened.get(&production_id), Some(&production));
    assert!(!production.is_protected());
}

/// Opens a store on a file with `text`, which must fail; returns the error message. The file
/// must be left as it was.
fn open_error(text: &str) -> StoreError {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(PROFILES_FILE);
    fs::write(&path, text).unwrap();
    let Err(err) = ProfileStore::open(&path, FakeKeychain::default()) else {
        panic!("opened an invalid file: {text}");
    };
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    err
}

fn invalid_reason(text: &str) -> String {
    match open_error(text) {
        StoreError::Invalid { reason, .. } => reason,
        other => panic!("expected an invalid file, got {other:?}"),
    }
}

const RECORD: &str =
    "[[connection]]\nid = \"a\"\nname = \"n\"\nhost = \"h\"\nport = 1\nsave_password = true\n";

#[test]
fn invalid_files_are_refused_and_left_alone() {
    assert!(invalid_reason("version = ").contains("TOML parse error"));
    assert_eq!(invalid_reason(""), "`version` is missing");
    assert_eq!(
        invalid_reason("version = \"1\""),
        "`version` is not a number"
    );
    assert_eq!(invalid_reason("version = 0"), "unknown format version 0");
    assert!(invalid_reason("version = 1\nextra = 2").contains("extra"));
    assert!(invalid_reason(&format!("version = 1\n{RECORD}colour = \"red\"")).contains("colour"));
    assert_eq!(
        invalid_reason(&format!("version = 1\n{RECORD}environment = \"prod\"")),
        "connection 1: unknown environment `prod`"
    );
    assert_eq!(
        invalid_reason(&format!("version = 1\n{RECORD}color = \"pink\"")),
        "connection 1: unknown color `pink`"
    );
    assert!(
        invalid_reason(&format!(
            "version = 1\n{RECORD}[connection.tls]\nsslmode = \"on\""
        ))
        .starts_with("connection 1: `on` is not an sslmode")
    );
    assert_eq!(
        invalid_reason(&format!("version = 1\n{}", RECORD.replace("\"n\"", "\"\""))),
        "connection 1: the connection needs a name"
    );
    assert_eq!(
        invalid_reason(&format!("version = 1\n{}", RECORD.replace("\"a\"", "\"\""))),
        "connection 1: a connection has an empty id"
    );
    assert_eq!(
        invalid_reason(&format!("version = 1\n{RECORD}{RECORD}")),
        "connection 2: the id a is used twice"
    );
}

#[test]
fn newer_files_are_refused_and_left_alone() {
    let err = open_error("version = 3\n[[connection]]\nfuture = true\n");
    assert!(matches!(err, StoreError::NewerVersion { found: 3, .. }));
    assert!(
        err.to_string()
            .ends_with("has format version 3, but this version of the app reads up to 2"),
        "{err}"
    );
}

#[test]
fn unreadable_files_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    let Err(err) = ProfileStore::open(dir.path(), FakeKeychain::default()) else {
        panic!("a directory opened as a profile file");
    };
    assert!(matches!(err, StoreError::Io { .. }));
    assert!(
        err.to_string()
            .starts_with("cannot access the connection file")
    );
}

/// A profile file as version 1 wrote it, with two connections.
const VERSION_1_FILE: &str = r#"# Sextant connection profiles.
# Passwords are not stored in this file: they are kept in the system keychain.

version = 1

[[connection]]
id = "a"
name = "Shop"
host = "db.test"
port = 5432
save_password = true
environment = "production"
read_only = false

[connection.tls]
sslmode = "prefer"

[[connection]]
id = "b"
name = "Blog"
host = "blog.test"
port = 5432
save_password = false
read_only = false

[connection.tls]
sslmode = "require"
"#;

#[test]
fn a_version_1_file_loads_with_every_connection_at_the_top_level() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(PROFILES_FILE);
    fs::write(&path, VERSION_1_FILE).unwrap();
    let mut store = ProfileStore::open(&path, FakeKeychain::default()).unwrap();
    let names: Vec<_> = store
        .list()
        .iter()
        .map(|s| s.profile.name.as_str())
        .collect();
    assert_eq!(names, ["Shop", "Blog"]);
    assert!(store.list().iter().all(|s| s.profile.folder.is_none()));
    assert!(store.folders().is_empty());
    // Reading doesn't write.
    assert_eq!(fs::read_to_string(&path).unwrap(), VERSION_1_FILE);

    // The next write saves version 2, with the connections exactly as they were.
    store.create_folder(folder("Later")).unwrap();
    let written = fs::read_to_string(&path).unwrap();
    assert!(written.contains("version = 2\n"), "{written}");
    let expected = VERSION_1_FILE.replace(
        "version = 1\n",
        "version = 2\n\n[[folder]]\npath = [\"Later\"]\n",
    );
    assert_eq!(written, expected);
}

#[test]
fn a_version_1_file_with_folders_is_refused() {
    let with_folder = format!("version = 1\n{RECORD}folder = [\"Shop\"]\n");
    assert!(invalid_reason(&with_folder).contains("`folder`"));
    let with_folders = "version = 1\n[[folder]]\npath = [\"Shop\"]\n";
    assert!(invalid_reason(with_folders).contains("`folder`"));
}

#[test]
fn invalid_folders_are_refused() {
    assert_eq!(
        invalid_reason("version = 2\n[[folder]]\npath = []\n"),
        "folder 1: folders can't be nested"
    );
    assert_eq!(
        invalid_reason("version = 2\n[[folder]]\npath = [\"Clients\", \"EU\"]\n"),
        "folder 1: folders can't be nested"
    );
    assert_eq!(
        invalid_reason("version = 2\n[[folder]]\npath = [\" \"]\n"),
        "folder 1: a folder needs a name"
    );
    assert_eq!(
        invalid_reason("version = 2\n[[folder]]\npath = [\"a\\nb\"]\n"),
        "folder 1: a folder name can't hold control characters"
    );
    assert_eq!(
        invalid_reason(
            "version = 2\n[[folder]]\npath = [\"Shop\"]\n[[folder]]\npath = [\"Shop\"]\n"
        ),
        "folder 2: the folder Shop is listed twice"
    );
    assert!(invalid_reason("version = 2\n[[folder]]\nname = \"Shop\"\n").contains("name"));
    assert_eq!(
        invalid_reason(&format!("version = 2\n{RECORD}folder = []\n")),
        "connection 1: folders can't be nested"
    );
}

#[test]
fn a_connection_in_an_unlisted_folder_adds_the_folder() {
    let text =
        format!("version = 2\n[[folder]]\npath = [\"Zeta\"]\n{RECORD}folder = [\" Alpha \"]\n");
    let (profiles, folders) = parse(Path::new("x"), &text).unwrap();
    assert_eq!(profiles[0].profile.folder, Some(folder("Alpha")));
    assert_eq!(folders, [folder("Alpha"), folder("Zeta")]);
}

#[test]
fn folders_and_their_connections_survive_a_restart() {
    let mut f = Fixture::new(FakeKeychain::default());
    let mut shop = profile("Shop");
    shop.folder = Some(folder("Clients"));
    let (shop_id, _) = f.store.create(shop, None).unwrap();
    let (blog_id, _) = f.store.create(profile("Blog"), None).unwrap();
    // A folder that only comes with a connection is created with it.
    assert_eq!(f.store.folders(), [folder("Clients")]);

    // Empty folders and names that need escaping in TOML are kept.
    for name in [
        "Empty",
        "Quotes \"and\" 'more'",
        "back\\slash",
        "数据库 🐘",
        "#hash = [x]",
    ] {
        f.store.create_folder(folder(name)).unwrap();
    }
    f.store
        .move_to_folder(&blog_id, Some(folder("back\\slash")))
        .unwrap();

    let reopened = f.reopen();
    assert_eq!(reopened.list(), f.store.list());
    assert_eq!(reopened.folders(), f.store.folders());
    let names: Vec<&str> = reopened.folders().iter().map(FolderPath::name).collect();
    assert_eq!(
        names,
        [
            "#hash = [x]",
            "back\\slash",
            "Clients",
            "Empty",
            "Quotes \"and\" 'more'",
            "数据库 🐘"
        ]
    );
    assert_eq!(
        reopened.get(&shop_id).unwrap().folder,
        Some(folder("Clients"))
    );
    assert_eq!(
        reopened.get(&blog_id).unwrap().folder,
        Some(folder("back\\slash"))
    );
}

#[test]
fn connections_move_in_and_out_of_folders() {
    let mut f = Fixture::new(FakeKeychain::default());
    let (id, _) = f.store.create(profile("Shop"), Some(secret())).unwrap();
    f.store.move_to_folder(&id, Some(folder("New"))).unwrap();
    assert_eq!(f.store.get(&id).unwrap().folder, Some(folder("New")));
    assert_eq!(f.store.folders(), [folder("New")], "the folder is created");

    f.store.move_to_folder(&id, None).unwrap();
    assert_eq!(f.store.get(&id).unwrap().folder, None);
    assert_eq!(
        f.store.folders(),
        [folder("New")],
        "an emptied folder stays until it is deleted"
    );
    // Moving keeps the password.
    assert_eq!(f.store.password(&id).unwrap(), Some(secret()));
    assert!(matches!(
        f.store.move_to_folder(&ProfileId::new("missing"), None),
        Err(StoreError::NotFound(_))
    ));
    assert_eq!(f.reopen().list(), f.store.list());
}

#[test]
fn renaming_a_folder_moves_its_connections_along() {
    let mut f = Fixture::new(FakeKeychain::default());
    let mut shop = profile("Shop");
    shop.folder = Some(folder("Clients"));
    let (shop_id, _) = f.store.create(shop, None).unwrap();
    let (blog_id, _) = f.store.create(profile("Blog"), None).unwrap();
    f.store.create_folder(folder("Internal")).unwrap();

    f.store
        .rename_folder(&folder("Clients"), folder("Customers"))
        .unwrap();
    assert_eq!(f.store.folders(), [folder("Customers"), folder("Internal")]);
    assert_eq!(
        f.store.get(&shop_id).unwrap().folder,
        Some(folder("Customers"))
    );
    assert_eq!(f.store.get(&blog_id).unwrap().folder, None);

    // Changing only the case is a rename; another folder's name is refused, ignoring case.
    f.store
        .rename_folder(&folder("Customers"), folder("customers"))
        .unwrap();
    assert_eq!(f.store.folders(), [folder("customers"), folder("Internal")]);
    let err = f
        .store
        .rename_folder(&folder("customers"), folder("INTERNAL"))
        .unwrap_err();
    assert!(matches!(&err, StoreError::FolderExists(existing) if existing == &folder("Internal")));
    assert_eq!(err.to_string(), "a folder named Internal already exists");
    // The same name is no change.
    f.store
        .rename_folder(&folder("Internal"), folder("Internal"))
        .unwrap();
    let err = f
        .store
        .rename_folder(&folder("Missing"), folder("Other"))
        .unwrap_err();
    assert_eq!(err.to_string(), "there is no folder named Missing");

    let reopened = f.reopen();
    assert_eq!(reopened.folders(), f.store.folders());
    assert_eq!(reopened.list(), f.store.list());
}

#[test]
fn deleting_a_folder_keeps_its_connections_at_the_top_level() {
    let mut f = Fixture::new(FakeKeychain::default());
    let mut ids = Vec::new();
    for name in ["Shop", "Shop copy"] {
        let mut p = profile(name);
        p.folder = Some(folder("Clients"));
        ids.push(f.store.create(p, Some(secret())).unwrap().0);
    }
    let (other, _) = f.store.create(profile("Blog"), None).unwrap();
    f.store
        .move_to_folder(&other, Some(folder("Internal")))
        .unwrap();

    assert_eq!(f.store.delete_folder(&folder("Clients")).unwrap(), 2);
    assert_eq!(f.store.folders(), [folder("Internal")]);
    assert_eq!(f.store.list().len(), 3, "no connection is deleted");
    for id in &ids {
        assert_eq!(f.store.get(id).unwrap().folder, None);
        assert_eq!(f.store.password(id).unwrap(), Some(secret()));
    }
    assert_eq!(
        f.store.get(&other).unwrap().folder,
        Some(folder("Internal"))
    );
    assert_eq!(f.store.delete_folder(&folder("Internal")).unwrap(), 1);
    assert!(matches!(
        f.store.delete_folder(&folder("Internal")),
        Err(StoreError::FolderNotFound(_))
    ));
    let reopened = f.reopen();
    assert!(reopened.folders().is_empty());
    assert_eq!(reopened.list(), f.store.list());
}

#[test]
fn a_folder_name_is_taken_ignoring_case() {
    let mut f = Fixture::new(FakeKeychain::default());
    f.store.create_folder(folder("Clients")).unwrap();
    let err = f.store.create_folder(folder("CLIENTS")).unwrap_err();
    assert!(matches!(&err, StoreError::FolderExists(existing) if existing == &folder("Clients")));
    assert_eq!(f.store.folders(), [folder("Clients")]);
}

#[test]
fn a_failed_folder_change_changes_nothing() {
    let mut f = Fixture::new(FakeKeychain::default());
    let mut shop = profile("Shop");
    shop.folder = Some(folder("Clients"));
    let (id, _) = f.store.create(shop, None).unwrap();
    let before = (f.store.list().to_vec(), f.store.folders().to_vec());
    // Replace the profile file with a directory: every write now fails.
    fs::remove_file(f.store.path()).unwrap();
    fs::create_dir(f.store.path()).unwrap();
    fs::write(f.store.path().join("blocker"), "").unwrap();

    assert!(f.store.create_folder(folder("New")).is_err());
    assert!(
        f.store
            .rename_folder(&folder("Clients"), folder("Customers"))
            .is_err()
    );
    assert!(f.store.delete_folder(&folder("Clients")).is_err());
    assert!(f.store.move_to_folder(&id, None).is_err());
    assert_eq!(
        (f.store.list().to_vec(), f.store.folders().to_vec()),
        before
    );
}
