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
    p.options
        .insert("application_name".into(), "Sextant test".into());
    p.options.insert("connect_timeout".into(), "10".into());
    p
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
    let text = serialize(&saved).unwrap();
    let expected = r#"# Sextant connection profiles.
# Passwords are not stored in this file: they are kept in the system keychain.

version = 1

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
    assert_eq!(parse(Path::new("x"), &text).unwrap(), saved);
    assert_eq!(
        serialize(&[]).unwrap(),
        format!("{FILE_HEADER}\nversion = 1\n")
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
    let saved = parse(Path::new("x"), text).unwrap();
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
    let saved = parse(Path::new("x"), text).unwrap();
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
    let rewritten = serialize(&saved).unwrap();
    assert_eq!(rewritten, format!("{FILE_HEADER}\n{text}"));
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
    let err = open_error("version = 2\n[[connection]]\nfuture = true\n");
    assert!(matches!(err, StoreError::NewerVersion { found: 2, .. }));
    assert!(
        err.to_string()
            .ends_with("has format version 2, but this version of the app reads up to 1"),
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
