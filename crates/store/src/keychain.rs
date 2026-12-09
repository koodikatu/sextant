//! Where passwords are kept: the OS keychain, behind a small trait.
//!
//! [`Keychain`] is what [`ProfileStore`](crate::profiles::ProfileStore) talks to. [`OsKeychain`]
//! implements it with the macOS Keychain or the Linux Secret Service, through `keyring-core`.
//! Tests use their own implementation.

use std::sync::Arc;

use keyring_core::{CredentialStore, Entry};
use sextant_core::APP_NAME;
use sextant_core::secret::Secret;

/// Why a keychain operation failed. Never contains a secret.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum KeychainError {
    /// There is no usable keychain: none is installed or running, or access to it was refused.
    /// Passwords are then kept in memory only.
    #[error("no keychain is available: {0}")]
    Unavailable(String),
    /// The keychain is there, but the operation failed.
    #[error("the keychain operation failed: {0}")]
    Failed(String),
}

/// A place to keep secrets, each filed under an account name.
pub trait Keychain: Send + Sync {
    /// The secret saved for `account`, or `None` when there is none.
    fn get(&self, account: &str) -> Result<Option<Secret>, KeychainError>;

    /// Saves `secret` for `account`, replacing any secret saved before.
    fn set(&self, account: &str, secret: &Secret) -> Result<(), KeychainError>;

    /// Deletes the secret saved for `account`. Deleting a secret that doesn't exist succeeds.
    fn delete(&self, account: &str) -> Result<(), KeychainError>;
}

/// The operating system's keychain: Keychain Services on macOS, the Secret Service (GNOME
/// Keyring, KWallet) on Linux.
///
/// Entries are filed under the service [`APP_NAME`], so users find them in their keychain app
/// under the app's name.
pub struct OsKeychain {
    store: Result<Arc<CredentialStore>, KeychainError>,
}

impl OsKeychain {
    /// Connects to the platform keychain. Never fails: when there is no keychain, every
    /// operation reports [`KeychainError::Unavailable`].
    ///
    /// On Linux this talks to the Secret Service over D-Bus, so call it off the UI thread.
    pub fn new() -> Self {
        Self {
            store: platform_store().map_err(|err| map_error(&err)),
        }
    }

    /// A keychain backed by any `keyring-core` credential store.
    pub fn with_store(store: Arc<CredentialStore>) -> Self {
        Self { store: Ok(store) }
    }

    fn entry(&self, account: &str) -> Result<Entry, KeychainError> {
        let store = self.store.as_ref().map_err(Clone::clone)?;
        Entry::new_in_store(store, APP_NAME, account).map_err(|err| map_error(&err))
    }
}

impl Default for OsKeychain {
    fn default() -> Self {
        Self::new()
    }
}

impl Keychain for OsKeychain {
    fn get(&self, account: &str) -> Result<Option<Secret>, KeychainError> {
        match self.entry(account)?.get_password() {
            Ok(password) => Ok(Some(Secret::new(password))),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(err) => Err(map_error(&err)),
        }
    }

    fn set(&self, account: &str, secret: &Secret) -> Result<(), KeychainError> {
        self.entry(account)?
            .set_password(secret.expose())
            .map_err(|err| map_error(&err))
    }

    fn delete(&self, account: &str) -> Result<(), KeychainError> {
        match self.entry(account)?.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(err) => Err(map_error(&err)),
        }
    }
}

#[cfg(target_os = "macos")]
fn platform_store() -> keyring_core::Result<Arc<CredentialStore>> {
    let store: Arc<CredentialStore> = apple_native_keyring_store::keychain::Store::new()?;
    Ok(store)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_store() -> keyring_core::Result<Arc<CredentialStore>> {
    let store: Arc<CredentialStore> = zbus_secret_service_keyring_store::Store::new()?;
    Ok(store)
}

#[cfg(not(unix))]
fn platform_store() -> keyring_core::Result<Arc<CredentialStore>> {
    Err(keyring_core::Error::NoDefaultStore)
}

/// Turns a `keyring-core` error into a [`KeychainError`] that can't contain secret data.
///
/// Errors about the data read back (`BadEncoding`, `BadDataFormat`) carry the raw secret bytes,
/// so they are replaced by a fixed message.
fn map_error(err: &keyring_core::Error) -> KeychainError {
    use keyring_core::Error;
    match err {
        Error::NoStorageAccess(_) | Error::PlatformFailure(_) | Error::NoDefaultStore => {
            KeychainError::Unavailable(err.to_string())
        }
        Error::BadEncoding(_) | Error::BadDataFormat(..) => {
            KeychainError::Failed(String::from("the saved password could not be read"))
        }
        Error::Ambiguous(_) => KeychainError::Failed(String::from(
            "the keychain holds more than one entry for this connection",
        )),
        other => KeychainError::Failed(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyring_core::mock;

    fn keychain() -> (OsKeychain, Arc<mock::Store>) {
        let store = mock::Store::new().unwrap();
        (OsKeychain::with_store(store.clone()), store)
    }

    /// Makes the next operation on `account` in `store` fail with `err`.
    fn fail_next(store: &Arc<mock::Store>, account: &str, err: keyring_core::Error) {
        let entry =
            Entry::new_in_store(&(store.clone() as Arc<CredentialStore>), APP_NAME, account)
                .unwrap();
        let cred: &mock::Cred = entry.as_any().downcast_ref().unwrap();
        cred.set_error(err);
    }

    #[test]
    fn set_get_and_delete_a_password() {
        let (keychain, _) = keychain();
        assert_eq!(keychain.get("a").unwrap(), None);

        keychain.set("a", &Secret::new("hunter2")).unwrap();
        keychain.set("b", &Secret::new("other")).unwrap();
        assert_eq!(keychain.get("a").unwrap(), Some(Secret::new("hunter2")));

        keychain.set("a", &Secret::new("changed")).unwrap();
        assert_eq!(keychain.get("a").unwrap(), Some(Secret::new("changed")));

        keychain.delete("a").unwrap();
        assert_eq!(keychain.get("a").unwrap(), None);
        assert_eq!(keychain.get("b").unwrap(), Some(Secret::new("other")));
        // Deleting what isn't there is fine.
        keychain.delete("a").unwrap();
    }

    #[test]
    fn entries_are_filed_under_the_app_name() {
        let (keychain, store) = keychain();
        keychain.set("account", &Secret::new("pw")).unwrap();
        let entry =
            Entry::new_in_store(&(store as Arc<CredentialStore>), APP_NAME, "account").unwrap();
        assert_eq!(entry.get_password().unwrap(), "pw");
    }

    #[test]
    fn storage_errors_mean_the_keychain_is_unavailable() {
        let (keychain, store) = keychain();
        fail_next(
            &store,
            "a",
            keyring_core::Error::NoStorageAccess("locked".into()),
        );
        assert!(matches!(
            keychain.set("a", &Secret::new("pw")),
            Err(KeychainError::Unavailable(message)) if message.contains("locked")
        ));
        fail_next(
            &store,
            "a",
            keyring_core::Error::PlatformFailure("no bus".into()),
        );
        assert!(matches!(
            keychain.get("a"),
            Err(KeychainError::Unavailable(_))
        ));
        fail_next(
            &store,
            "a",
            keyring_core::Error::PlatformFailure("no bus".into()),
        );
        assert!(matches!(
            keychain.delete("a"),
            Err(KeychainError::Unavailable(_))
        ));
    }

    #[test]
    fn errors_never_carry_the_secret_bytes() {
        let secret = b"hunter2".to_vec();
        for err in [
            keyring_core::Error::BadEncoding(secret.clone()),
            keyring_core::Error::BadDataFormat(secret.clone(), "bad".into()),
        ] {
            let mapped = map_error(&err);
            let shown = format!("{mapped} {mapped:?}");
            assert!(!shown.contains("hunter2"), "{shown}");
            assert!(!shown.contains("104"), "byte values leaked: {shown}");
            assert!(matches!(mapped, KeychainError::Failed(_)));
        }

        let (keychain, store) = keychain();
        fail_next(&store, "a", keyring_core::Error::BadEncoding(secret));
        let err = keychain.get("a").unwrap_err();
        assert_eq!(
            err,
            KeychainError::Failed("the saved password could not be read".into())
        );
    }

    #[test]
    fn other_errors_are_failures() {
        assert!(matches!(
            map_error(&keyring_core::Error::Ambiguous(Vec::new())),
            KeychainError::Failed(message) if message.contains("more than one")
        ));
        assert_eq!(
            map_error(&keyring_core::Error::TooLong("user".into(), 4)),
            KeychainError::Failed(
                "Value of 'user' is longer than the platform limit of 4 chars".into()
            )
        );
        assert!(matches!(
            map_error(&keyring_core::Error::NoDefaultStore),
            KeychainError::Unavailable(_)
        ));
        assert_eq!(
            KeychainError::Unavailable("no bus".into()).to_string(),
            "no keychain is available: no bus"
        );
    }

    #[test]
    fn a_missing_store_makes_every_operation_unavailable() {
        let keychain = OsKeychain {
            store: Err(KeychainError::Unavailable("none".into())),
        };
        let unavailable = KeychainError::Unavailable("none".into());
        assert_eq!(keychain.get("a"), Err(unavailable.clone()));
        assert_eq!(
            keychain.set("a", &Secret::new("pw")),
            Err(unavailable.clone())
        );
        assert_eq!(keychain.delete("a"), Err(unavailable));
    }

    #[test]
    fn the_platform_keychain_can_be_created_without_one() {
        // Whether or not this machine has a keychain, creating the handle must not fail or
        // panic. No entry is read or written, so a developer's real keychain is untouched.
        let keychain = OsKeychain::default();
        if let Err(err) = &keychain.store {
            assert!(matches!(err, KeychainError::Unavailable(_)), "{err:?}");
        }
    }
}
