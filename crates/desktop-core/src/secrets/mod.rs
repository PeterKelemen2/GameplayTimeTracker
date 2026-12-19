//! Secrets: the SteamGridDB API key and the cloud refresh token of each account
//! (docs/architecture/desktop.md § Settings, [ADR 0044]).
//!
//! Secrets never go into the settings tables, the log, an export or an error message, and they
//! never cross IPC towards the webview. The UI can store a key ([`Secrets::set_sgdb_api_key`]),
//! delete it, and ask whether one is stored and where ([`SecretStatus`]); it never reads one back.
//! The asset pipeline reads the key with [`Secrets::sgdb_api_key`].
//!
//! # Where a secret goes
//!
//! - **The OS credential store** ([`credential::OsKeyring`]): the Windows Credential Manager, or
//!   the Secret Service on Linux. Each [`SecretName`] is one entry, service `GameplayTimeTracker`.
//! - **The fallback file** (Linux only, [`file`]): used for a save only when no credential store
//!   answers at all, that is when the store cannot be opened (no session bus, or no Secret Service
//!   provider on it). A store that answers with an error (locked, a dismissed unlock prompt) is an
//!   error for the user to see, never a reason to write the file. Windows never uses a file: a
//!   Credential Manager that cannot be opened is the error `secrets.unavailable`.
//!
//! The file is where the choice is recorded. While it holds an entry, reads of that entry come
//! from the file and never from the store, so the key in use does not depend on whether a Secret
//! Service happens to answer at that moment. Saving the key again puts it into the store when one
//! answers, and then removes it from the file. Removing a key deletes it from both.
//!
//! The service serialises its calls: they run one at a time on the blocking thread pool.
//!
//! [ADR 0044]: ../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md

mod credential;
#[cfg(unix)]
pub(crate) mod file;

use std::borrow::Cow;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

#[cfg(all(test, unix))]
pub(crate) use self::credential::MemoryMode;
use self::credential::{CredentialStore, MemoryStore, OsKeyring, StoreError};
use crate::error::{CoreError, CoreResult};
use crate::ids::CloudAccountId;

#[cfg(not(unix))]
use self::no_file as file;

/// The longest SGDB API key that is accepted. SGDB keys have 32 characters.
pub const SGDB_KEY_MAX_LEN: usize = 128;

/// The longest cloud refresh token that is stored: `<session_id>.<secret>` is far shorter.
pub const CLOUD_TOKEN_MAX_LEN: usize = 512;

/// The name of a secret: one entry in the credential store or the fallback file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SecretName {
    /// The user's own SteamGridDB API key.
    SgdbApiKey,
    /// The refresh token of a cloud account ([ADR 0044]): `cloud_refresh.<cloud_account_id>`.
    ///
    /// [ADR 0044]: ../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
    CloudRefresh(CloudAccountId),
}

impl SecretName {
    /// The entry name in the stores.
    #[must_use]
    pub fn as_str(self) -> Cow<'static, str> {
        match self {
            Self::SgdbApiKey => Cow::Borrowed("sgdb_api_key"),
            Self::CloudRefresh(account) => Cow::Owned(format!("cloud_refresh.{account}")),
        }
    }

    /// Checks a value of this secret. The error is a fixed text that never quotes the value.
    fn check(self, value: &str) -> Result<(), &'static str> {
        match self {
            Self::SgdbApiKey => check_sgdb_key(value),
            Self::CloudRefresh(_) => check_cloud_token(value),
        }
    }
}

impl fmt::Display for SecretName {
    /// The entry name: a name, never a value.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_str())
    }
}

/// The rule for a stored cloud token: 1 to [`CLOUD_TOKEN_MAX_LEN`] characters of the base64url
/// alphabet and `.` (`<session_id>.<secret>`, ADR 0038), plus `~` for tokens of a later format.
fn check_cloud_token(token: &str) -> Result<(), &'static str> {
    if token.is_empty() || token.len() > CLOUD_TOKEN_MAX_LEN {
        return Err("The token has a wrong length");
    }
    if !token
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
    {
        return Err("The token has a character that a token never has");
    }
    Ok(())
}

/// The rule for an SGDB API key, after trimming: 1 to [`SGDB_KEY_MAX_LEN`] ASCII letters and
/// digits.
fn check_sgdb_key(key: &str) -> Result<(), &'static str> {
    if key.is_empty() {
        return Err("Enter an API key");
    }
    if key.len() > SGDB_KEY_MAX_LEN {
        return Err("The API key is too long. A SteamGridDB API key has 32 characters");
    }
    if !key.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err("The API key can contain only the letters A to Z and digits");
    }
    Ok(())
}

/// A secret value, such as an API key. It never prints: `Debug` shows `<redacted>`, and it has no
/// `Display` and no `Serialize`. The memory is zeroed when it is dropped.
pub struct SecretKey(Zeroizing<String>);

impl SecretKey {
    /// Validates an SGDB API key that the user entered: trimmed, then 1 to [`SGDB_KEY_MAX_LEN`]
    /// ASCII letters and digits.
    ///
    /// # Errors
    ///
    /// `validation.invalid` with the field `key`. The message never contains the input.
    pub fn sgdb(input: &str) -> CoreResult<Self> {
        let key = input.trim();
        check_sgdb_key(key).map_err(|message| CoreError::invalid_field("key", message))?;
        Ok(Self(Zeroizing::new(key.to_owned())))
    }

    /// A cloud token from the server, to be stored as [`SecretName::CloudRefresh`].
    ///
    /// # Errors
    ///
    /// `cloud.bad_response` if it breaks the rule of a stored token. The error never holds it.
    pub(crate) fn cloud_token(token: &str) -> CoreResult<Self> {
        check_cloud_token(token)
            .map_err(|_| CoreError::from(crate::error::CloudFailure::BadResponse))?;
        Ok(Self(Zeroizing::new(token.to_owned())))
    }

    /// A value read from a store, if it passes the rule of `name`. The value is zeroed either way.
    fn from_stored(name: SecretName, value: Zeroizing<String>) -> Option<Self> {
        name.check(&value).ok().map(|()| Self(value))
    }

    /// The secret itself. Hand it to the code that needs it (an HTTP header) and nowhere else.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKey(<redacted>)")
    }
}

/// A secret as the webview sends it, once, to be stored: a plain string. The core validates it.
// `Debug` shows `<redacted>`, so the IPC layer and the log cannot print it, and the string is
// zeroed when it is dropped.
#[derive(Deserialize, specta::Type)]
#[serde(transparent)]
#[specta(transparent)]
pub struct SecretInput(String);

impl SecretInput {
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(value)
    }
}

impl Drop for SecretInput {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for SecretInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretInput(<redacted>)")
    }
}

/// Where a secret is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum Storage {
    /// The OS credential store (Windows Credential Manager, or the Secret Service).
    Keyring,
    /// The `0600` fallback file, protected only by file permissions.
    File,
}

/// Whether a secret is stored, and where. Never the secret, nor any part of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, specta::Type)]
pub struct SecretStatus {
    pub set: bool,
    /// `None` when nothing is stored.
    pub storage: Option<Storage>,
}

impl SecretStatus {
    const NOT_SET: Self = Self {
        set: false,
        storage: None,
    };

    fn stored(storage: Storage) -> Self {
        Self {
            set: true,
            storage: Some(storage),
        }
    }
}

/// The secrets service. Cheap to clone; clones share the stores.
#[derive(Debug, Clone)]
pub struct Secrets {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    store: Arc<dyn CredentialStore>,
    /// The fallback file. Always `None` on Windows.
    file: Option<file::FileStore>,
    /// One call at a time, so that a save and a delete cannot interleave between the stores.
    lock: Mutex<()>,
}

impl Secrets {
    /// The OS credential store, with the fallback file at `fallback_file` on Linux. The path is
    /// ignored on Windows.
    pub(crate) fn new(fallback_file: Option<PathBuf>) -> Self {
        Self::with_store(Arc::new(OsKeyring), fallback_file)
    }

    /// A credential store in memory and no fallback file, for
    /// [`Core::open_temporary`](crate::Core::open_temporary): tests never touch the real store.
    pub(crate) fn in_memory() -> Self {
        Self::with_store(Arc::new(MemoryStore::default()), None)
    }

    /// A credential store in memory in `mode`, with the fallback file at `fallback_file`, for
    /// tests of where a secret goes. Only the Unix tests use it: Windows has no fallback file.
    #[cfg(all(test, unix))]
    pub(crate) fn in_memory_with(mode: MemoryMode, fallback_file: Option<PathBuf>) -> Self {
        Self::with_store(Arc::new(MemoryStore::with_mode(mode)), fallback_file)
    }

    fn with_store(store: Arc<dyn CredentialStore>, fallback_file: Option<PathBuf>) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                file: fallback_file.and_then(file::FileStore::new),
                lock: Mutex::new(()),
            }),
        }
    }

    /// The SGDB API key, if one is stored. For the asset pipeline; never sent to the UI.
    ///
    /// # Errors
    ///
    /// As [`get`](Self::get).
    pub async fn sgdb_api_key(&self) -> CoreResult<Option<SecretKey>> {
        self.get(SecretName::SgdbApiKey).await
    }

    /// Whether an SGDB API key is stored, and where.
    ///
    /// # Errors
    ///
    /// As [`get`](Self::get).
    pub async fn sgdb_key_status(&self) -> CoreResult<SecretStatus> {
        self.status(SecretName::SgdbApiKey).await
    }

    /// Validates the key the user entered ([`SecretKey::sgdb`]) and stores it.
    ///
    /// # Errors
    ///
    /// `validation.invalid` for a key that breaks the rule, otherwise as [`set`](Self::set).
    pub async fn set_sgdb_api_key(&self, input: SecretInput) -> CoreResult<SecretStatus> {
        let key = SecretKey::sgdb(&input.0)?;
        drop(input);
        self.set(SecretName::SgdbApiKey, key).await
    }

    /// Deletes the SGDB API key from every store.
    ///
    /// # Errors
    ///
    /// As [`clear`](Self::clear).
    pub async fn clear_sgdb_api_key(&self) -> CoreResult<()> {
        self.clear(SecretName::SgdbApiKey).await
    }

    /// The secret `name`, if one is stored: from the fallback file if it holds the entry,
    /// otherwise from the credential store. With no credential store and a fallback file that
    /// lacks the entry, `None`.
    ///
    /// # Errors
    ///
    /// - `secrets.file_rejected` if the fallback file is not safe to read or is damaged
    /// - `secrets.store_failed` if the credential store refuses (locked, for example) or holds a
    ///   value that is not a valid key
    /// - `secrets.unavailable` on Windows when the Credential Manager cannot be opened
    /// - `internal.io` if the file cannot be read
    pub async fn get(&self, name: SecretName) -> CoreResult<Option<SecretKey>> {
        Ok(self
            .run(move |inner| inner.get(name))
            .await?
            .map(|(key, _)| key))
    }

    /// Whether the secret `name` is stored, and where. Reads it, as [`get`](Self::get) does, and
    /// drops it.
    ///
    /// # Errors
    ///
    /// As [`get`](Self::get).
    pub async fn status(&self, name: SecretName) -> CoreResult<SecretStatus> {
        let found = self.run(move |inner| inner.get(name)).await?;
        Ok(found.map_or(SecretStatus::NOT_SET, |(_, storage)| {
            SecretStatus::stored(storage)
        }))
    }

    /// Stores the secret `name`: in the credential store if one answers (and then removes it
    /// from the fallback file), otherwise in the fallback file.
    ///
    /// # Errors
    ///
    /// - `secrets.store_failed` if the credential store refuses
    /// - `secrets.unavailable` if no store answers and there is no fallback file (Windows)
    /// - `internal.io` if the fallback file cannot be written
    pub async fn set(&self, name: SecretName, key: SecretKey) -> CoreResult<SecretStatus> {
        let storage = self.run(move |inner| inner.set(name, &key)).await?;
        tracing::info!(secret = %name, ?storage, "secret saved");
        Ok(SecretStatus::stored(storage))
    }

    /// Deletes the secret `name` from the fallback file and from the credential store. No secret
    /// is not an error, and neither is a credential store that does not answer.
    ///
    /// # Errors
    ///
    /// - `secrets.store_failed` if the credential store refuses
    /// - `internal.io` if the fallback file cannot be deleted or rewritten
    pub async fn clear(&self, name: SecretName) -> CoreResult<()> {
        self.run(move |inner| inner.clear(name)).await?;
        tracing::info!(secret = %name, "secret removed");
        Ok(())
    }

    async fn run<T, F>(&self, call: F) -> CoreResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&Inner) -> CoreResult<T> + Send + 'static,
    {
        let inner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || {
            let _one_at_a_time = inner.lock.lock().unwrap_or_else(PoisonError::into_inner);
            call(&inner)
        })
        .await
        .map_err(|e| CoreError::Internal {
            detail: format!("secrets task failed: {e}"),
        })?
    }
}

impl Inner {
    fn get(&self, name: SecretName) -> CoreResult<Option<(SecretKey, Storage)>> {
        if let Some(file) = &self.file
            && let Some(key) = file.get(name)?
        {
            return Ok(Some((key, Storage::File)));
        }
        match self.store.get(name) {
            Ok(Some(bytes)) => decode(name, bytes).map(|key| Some((key, Storage::Keyring))),
            Ok(None) => Ok(None),
            Err(StoreError::Unavailable(detail)) => {
                if self.file.is_none() {
                    tracing::warn!(%detail, "no credential store is available");
                    return Err(CoreError::SecretsUnavailable);
                }
                // A key saved while a Secret Service answered cannot be read now.
                tracing::debug!(%detail, "no credential store answers; no secret in the file");
                Ok(None)
            }
            Err(StoreError::Failed(detail)) => Err(CoreError::SecretStore { detail }),
        }
    }

    fn set(&self, name: SecretName, key: &SecretKey) -> CoreResult<Storage> {
        match self.store.set(name, key.expose()) {
            Ok(()) => {
                if let Some(file) = &self.file {
                    file.remove(name)?;
                }
                Ok(Storage::Keyring)
            }
            Err(StoreError::Unavailable(detail)) => {
                let Some(file) = &self.file else {
                    tracing::warn!(%detail, "no credential store is available");
                    return Err(CoreError::SecretsUnavailable);
                };
                tracing::warn!(
                    %detail,
                    "no Secret Service answers; the secret goes to the 0600 fallback file"
                );
                file.set(name, key)?;
                Ok(Storage::File)
            }
            Err(StoreError::Failed(detail)) => Err(CoreError::SecretStore { detail }),
        }
    }

    fn clear(&self, name: SecretName) -> CoreResult<()> {
        if let Some(file) = &self.file {
            file.remove(name)?;
        }
        match self.store.delete(name) {
            Ok(()) => Ok(()),
            Err(StoreError::Unavailable(detail)) => {
                tracing::debug!(%detail, "no credential store answers; nothing to delete there");
                Ok(())
            }
            Err(StoreError::Failed(detail)) => Err(CoreError::SecretStore { detail }),
        }
    }
}

/// Bytes from the credential store as a key of `name`. They are zeroed either way.
fn decode(name: SecretName, bytes: Zeroizing<Vec<u8>>) -> CoreResult<SecretKey> {
    let invalid = || CoreError::SecretStore {
        detail: format!("the stored `{name}` is not a valid key"),
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
    SecretKey::from_stored(name, Zeroizing::new(text.to_owned())).ok_or_else(invalid)
}

/// The fallback file on systems that have none: Windows always uses the credential store.
#[cfg(not(unix))]
mod no_file {
    use std::path::PathBuf;

    use super::{SecretKey, SecretName};
    use crate::error::CoreResult;

    #[derive(Debug)]
    pub(crate) enum FileStore {}

    impl FileStore {
        pub(crate) fn new(_path: PathBuf) -> Option<Self> {
            None
        }

        pub(crate) fn get(&self, _name: SecretName) -> CoreResult<Option<SecretKey>> {
            match *self {}
        }

        pub(crate) fn set(&self, _name: SecretName, _key: &SecretKey) -> CoreResult<()> {
            match *self {}
        }

        pub(crate) fn remove(&self, _name: SecretName) -> CoreResult<()> {
            match *self {}
        }
    }
}

#[cfg(test)]
mod tests;
