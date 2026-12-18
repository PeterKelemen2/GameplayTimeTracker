//! The OS credential store behind a trait, so that tests never touch the real one.
//!
//! [`OsKeyring`] goes through the `keyring` crate (its `v1` mode): the Windows Credential Manager,
//! or the Secret Service on Linux (over zbus, with pure-Rust crypto). [`MemoryStore`] keeps the
//! entries in memory: [`Core::open_temporary`](crate::Core::open_temporary) and the tests use it.
//!
//! The `keyring` errors are never formatted as a whole: `BadEncoding` and `BadDataFormat` carry the
//! raw bytes of the stored secret. [`describe`] turns each error into a fixed text, with the
//! platform's own message where it cannot hold the secret.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use zeroize::Zeroizing;

use super::SecretName;

/// The service name of every entry in the OS store. The entry's user name is the
/// [`SecretName`].
const SERVICE: &str = "GameplayTimeTracker";

/// Why a credential store call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StoreError {
    /// No credential store answers: on Linux, no session bus or no Secret Service provider on it;
    /// on Windows, the Credential Manager cannot be opened. Only this error lets a secret go to
    /// the fallback file.
    Unavailable(String),
    /// The store answered with an error: locked, a dismissed prompt, a platform failure.
    Failed(String),
}

/// A credential store: one secret per [`SecretName`]. The calls block; the
/// [`Secrets`](super::Secrets) service runs them on the blocking thread pool.
pub(crate) trait CredentialStore: fmt::Debug + Send + Sync + 'static {
    /// The stored bytes, or `None` if there is no entry.
    fn get(&self, name: SecretName) -> Result<Option<Zeroizing<Vec<u8>>>, StoreError>;
    /// Stores `value`, replacing an entry that exists.
    fn set(&self, name: SecretName, value: &str) -> Result<(), StoreError>;
    /// Deletes the entry. No entry is not an error.
    fn delete(&self, name: SecretName) -> Result<(), StoreError>;
}

/// The OS credential store through the `keyring` crate.
///
/// The crate opens the store once per process, on first use, and keeps the result: a store that
/// cannot be opened then stays unavailable until the app restarts. That keeps the choice between
/// the store and the fallback file the same for a whole run.
#[derive(Debug, Default)]
pub(crate) struct OsKeyring;

impl OsKeyring {
    fn entry(name: SecretName) -> Result<keyring::Entry, StoreError> {
        if let Err(error) = keyring::Entry::store_status() {
            return Err(StoreError::Unavailable(describe(error)));
        }
        keyring::Entry::new(SERVICE, &name.as_str()).map_err(|e| StoreError::Failed(describe(&e)))
    }
}

impl CredentialStore for OsKeyring {
    fn get(&self, name: SecretName) -> Result<Option<Zeroizing<Vec<u8>>>, StoreError> {
        match Self::entry(name)?.get_secret() {
            Ok(bytes) => Ok(Some(Zeroizing::new(bytes))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(StoreError::Failed(describe(&error))),
        }
    }

    fn set(&self, name: SecretName, value: &str) -> Result<(), StoreError> {
        Self::entry(name)?
            .set_password(value)
            .map_err(|e| StoreError::Failed(describe(&e)))
    }

    fn delete(&self, name: SecretName) -> Result<(), StoreError> {
        match Self::entry(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(StoreError::Failed(describe(&error))),
        }
    }
}

/// A `keyring` error as text for the log. Never holds the secret: the variants that carry the
/// stored bytes get a fixed text.
pub(crate) fn describe(error: &keyring::Error) -> String {
    use keyring::Error;
    match error {
        Error::PlatformFailure(source) => format!("platform failure: {source}"),
        Error::NoStorageAccess(source) => format!("no access to the store: {source}"),
        Error::NoEntry => "no entry".to_owned(),
        Error::BadEncoding(_) => "the stored value is not UTF-8".to_owned(),
        Error::BadDataFormat(_, _) => "the stored value has an unexpected format".to_owned(),
        Error::BadStoreFormat(_) => "the store has an unexpected format".to_owned(),
        Error::TooLong(attribute, limit) => format!("`{attribute}` is longer than {limit}"),
        Error::Invalid(parameter, _) => format!("invalid parameter `{parameter}`"),
        Error::Ambiguous(entries) => format!("{} entries match", entries.len()),
        Error::NoDefaultStore => "no default store".to_owned(),
        Error::NotSupportedByStore(_) => "not supported by the store".to_owned(),
        _ => "other credential store error".to_owned(),
    }
}

/// How a [`MemoryStore`] answers. Only tests switch it away from `Available`.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum MemoryMode {
    /// Like a working store.
    #[default]
    Available,
    /// Like a system without a credential store.
    Unavailable,
    /// Like a locked store: every call fails.
    Failing,
}

/// A credential store in memory.
#[derive(Default)]
pub(crate) struct MemoryStore {
    entries: Mutex<HashMap<SecretName, Zeroizing<String>>>,
    mode: Mutex<MemoryMode>,
}

impl fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryStore")
            .field("mode", &self.mode())
            .finish_non_exhaustive()
    }
}

impl MemoryStore {
    #[cfg(test)]
    pub(crate) fn with_mode(mode: MemoryMode) -> Self {
        let store = Self::default();
        store.set_mode(mode);
        store
    }

    #[cfg(test)]
    pub(crate) fn set_mode(&self, mode: MemoryMode) {
        *self.mode.lock().unwrap_or_else(PoisonError::into_inner) = mode;
    }

    fn mode(&self) -> MemoryMode {
        *self.mode.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn check(&self) -> Result<(), StoreError> {
        match self.mode() {
            MemoryMode::Available => Ok(()),
            MemoryMode::Unavailable => Err(StoreError::Unavailable("no store (test)".to_owned())),
            MemoryMode::Failing => Err(StoreError::Failed("locked (test)".to_owned())),
        }
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, HashMap<SecretName, Zeroizing<String>>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl CredentialStore for MemoryStore {
    fn get(&self, name: SecretName) -> Result<Option<Zeroizing<Vec<u8>>>, StoreError> {
        self.check()?;
        Ok(self
            .entries()
            .get(&name)
            .map(|value| Zeroizing::new(value.as_bytes().to_vec())))
    }

    fn set(&self, name: SecretName, value: &str) -> Result<(), StoreError> {
        self.check()?;
        self.entries()
            .insert(name, Zeroizing::new(value.to_owned()));
        Ok(())
    }

    fn delete(&self, name: SecretName) -> Result<(), StoreError> {
        self.check()?;
        self.entries().remove(&name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_that_carry_the_stored_bytes_are_described_without_them() {
        let secret = b"0123456789abcdef0123456789abcdef".to_vec();
        let text = describe(&keyring::Error::BadEncoding(secret.clone()));
        assert!(!text.contains("0123456789"), "{text}");
        let text = describe(&keyring::Error::BadDataFormat(
            secret,
            Box::new(std::io::Error::other("bad")),
        ));
        assert!(!text.contains("0123456789"), "{text}");
    }

    #[test]
    fn the_memory_store_keeps_deletes_and_fails_on_request() {
        let store = MemoryStore::default();
        let name = SecretName::SgdbApiKey;
        assert_eq!(store.get(name), Ok(None));
        store.set(name, "abc").expect("set");
        assert_eq!(
            store.get(name).expect("get").as_deref().map(Vec::as_slice),
            Some(&b"abc"[..])
        );
        store.delete(name).expect("delete");
        store.delete(name).expect("delete twice");
        assert_eq!(store.get(name), Ok(None));
        store.set_mode(MemoryMode::Unavailable);
        assert!(matches!(store.get(name), Err(StoreError::Unavailable(_))));
        store.set_mode(MemoryMode::Failing);
        assert!(matches!(store.set(name, "x"), Err(StoreError::Failed(_))));
    }
}
