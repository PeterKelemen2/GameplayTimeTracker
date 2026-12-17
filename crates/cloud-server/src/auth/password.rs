//! Password hashing and the password policy ([ADR 0037]).
//!
//! - Argon2id, m = 19456 KiB, t = 2, p = 1, as a PHC string.
//! - Every hash and every verification runs on the blocking thread pool and holds one permit of a semaphore with
//!   `GTT_HASH_CONCURRENCY` permits. The permit is taken with `try_acquire`: when none is free the caller gets
//!   [`HashError::Busy`] (`429 auth.busy`) at once, and nothing queues. The permit moves into the blocking task, so a
//!   request that is dropped mid-hash keeps its slot until the hash really ends.
//! - A dummy hash, made when the [`Hasher`] is built, stands in for the hash of an unknown email.
//!
//! [ADR 0037]: ../../../../docs/decisions/0037-accounts-passwords-bootstrap-registration-invites.md

use std::{
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context, anyhow};
use argon2::{
    Algorithm, Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier, Version,
    password_hash,
};
use thiserror::Error;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};

use crate::{
    auth::token,
    error::{ApiError, FieldError},
};

/// At least this many characters (Unicode scalar values).
pub const PASSWORD_MIN_CHARS: usize = 12;
/// At most this many bytes of UTF-8. It bounds the hashing work.
pub const PASSWORD_MAX_BYTES: usize = 1024;

/// The production Argon2id cost (OWASP).
pub const ARGON2_M_COST_KIB: u32 = 19 * 1024;
pub const ARGON2_T_COST: u32 = 2;
pub const ARGON2_P_COST: u32 = 1;

/// The password policy: length only, no composition rules (NIST SP 800-63B).
pub fn check_policy(password: &str) -> Result<(), FieldError> {
    if password.len() > PASSWORD_MAX_BYTES {
        Err(FieldError::PasswordTooLong)
    } else if password.chars().count() < PASSWORD_MIN_CHARS {
        Err(FieldError::PasswordTooShort)
    } else {
        Ok(())
    }
}

#[derive(Debug, Error)]
pub enum HashError {
    /// No hashing permit is free.
    #[error("every password hashing slot is in use")]
    Busy,
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

impl From<HashError> for ApiError {
    fn from(error: HashError) -> Self {
        match error {
            HashError::Busy => ApiError::Busy,
            HashError::Internal(error) => ApiError::Internal(error),
        }
    }
}

/// The result of a verification that ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verified {
    /// The password matches.
    pub matches: bool,
    /// The stored hash uses other parameters than the current ones. Only meaningful when `matches`.
    pub needs_rehash: bool,
}

/// Hashes and verifies passwords. One per process, shared through the app state.
pub struct Hasher {
    params: Params,
    permits: Arc<Semaphore>,
    dummy_hash: String,
    /// How many verifications ran against the dummy hash. The tests read it to see that an unknown email takes the
    /// same path as a known one; it is not exposed elsewhere.
    dummy_verifications: AtomicU64,
    /// How many hashes and verifications started, for the tests that check that a refused request hashed nothing.
    work: AtomicU64,
}

impl std::fmt::Debug for Hasher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hasher")
            .field("params", &self.params)
            .field("available_permits", &self.permits.available_permits())
            .finish_non_exhaustive()
    }
}

impl Hasher {
    /// A hasher with the production parameters and `permits` slots. Makes the dummy hash, which takes one hash's time
    /// on the calling thread.
    pub fn new(permits: NonZeroUsize) -> anyhow::Result<Self> {
        let params = Params::new(ARGON2_M_COST_KIB, ARGON2_T_COST, ARGON2_P_COST, None)
            .map_err(|error| anyhow!("invalid Argon2 parameters: {error}"))?;
        Self::with_params(params, permits)
    }

    /// A hasher with other parameters. The tests use cheap ones, so a debug build stays fast.
    pub(crate) fn with_params(params: Params, permits: NonZeroUsize) -> anyhow::Result<Self> {
        let dummy_password = token::random_token();
        let dummy_hash =
            hash_blocking(&params, &dummy_password).context("cannot make the dummy hash")?;
        Ok(Self {
            params,
            permits: Arc::new(Semaphore::new(permits.get())),
            dummy_hash,
            dummy_verifications: AtomicU64::new(0),
            work: AtomicU64::new(0),
        })
    }

    /// Hashes `password` with the current parameters. [`HashError::Busy`] when no slot is free.
    pub async fn hash(&self, password: &str) -> Result<String, HashError> {
        let permit = self.try_permit()?;
        self.hash_with(permit, password).await
    }

    /// Like [`Hasher::hash`], but waits for a slot. For startup work only, never for a request.
    pub async fn hash_waiting(&self, password: &str) -> Result<String, HashError> {
        let permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .context("the hashing semaphore is closed")?;
        self.hash_with(permit, password).await
    }

    async fn hash_with(
        &self,
        permit: OwnedSemaphorePermit,
        password: &str,
    ) -> Result<String, HashError> {
        self.work.fetch_add(1, Ordering::Relaxed);
        let params = self.params.clone();
        let password = password.to_owned();
        let hash = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            hash_blocking(&params, &password)
        })
        .await
        .context("the hashing task failed")??;
        Ok(hash)
    }

    /// Verifies `password` against the PHC string `hash`. A hash that does not parse is an internal error: the
    /// server wrote it.
    pub async fn verify(&self, password: &str, hash: &str) -> Result<Verified, HashError> {
        let permit = self.try_permit()?;
        self.work.fetch_add(1, Ordering::Relaxed);
        let params = self.params.clone();
        let password = password.to_owned();
        let hash = hash.to_owned();
        let verified = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            verify_blocking(&params, &password, &hash)
        })
        .await
        .context("the hashing task failed")??;
        Ok(verified)
    }

    /// Verifies `password` against the dummy hash, for an email that has no account. The result is always a failure;
    /// the work is what matters.
    pub async fn verify_dummy(&self, password: &str) -> Result<(), HashError> {
        self.verify(password, &self.dummy_hash).await?;
        self.dummy_verifications.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn dummy_verifications(&self) -> u64 {
        self.dummy_verifications.load(Ordering::Relaxed)
    }

    /// How many hashes and verifications started.
    #[cfg(test)]
    pub(crate) fn work_done(&self) -> u64 {
        self.work.load(Ordering::Relaxed)
    }

    /// Takes every free permit and holds them until the returned value is dropped. For the `auth.busy` tests.
    #[cfg(test)]
    pub(crate) fn hold_all_permits(&self) -> OwnedSemaphorePermit {
        let free = u32::try_from(self.permits.available_permits()).unwrap();
        self.permits.clone().try_acquire_many_owned(free).unwrap()
    }

    fn try_permit(&self) -> Result<OwnedSemaphorePermit, HashError> {
        match self.permits.clone().try_acquire_owned() {
            Ok(permit) => Ok(permit),
            Err(TryAcquireError::NoPermits) => Err(HashError::Busy),
            Err(TryAcquireError::Closed) => Err(anyhow!("the hashing semaphore is closed").into()),
        }
    }
}

fn argon2(params: &Params) -> Argon2<'static> {
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params.clone())
}

fn hash_blocking(params: &Params, password: &str) -> anyhow::Result<String> {
    argon2(params)
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|error| anyhow!("cannot hash a password: {error}"))
}

fn verify_blocking(params: &Params, password: &str, hash: &str) -> anyhow::Result<Verified> {
    let parsed = PasswordHash::new(hash)
        .map_err(|error| anyhow!("a stored password hash does not parse: {error}"))?;
    // The parameters come from the PHC string, not from `params`.
    match argon2(params).verify_password(password.as_bytes(), &parsed) {
        Ok(()) => Ok(Verified {
            matches: true,
            needs_rehash: needs_rehash(params, &parsed),
        }),
        Err(password_hash::Error::PasswordInvalid) => Ok(Verified {
            matches: false,
            needs_rehash: false,
        }),
        Err(error) => Err(anyhow!("cannot verify a password: {error}")),
    }
}

/// `true` when `hash` was not made with Argon2id v19 and exactly the current parameters.
fn needs_rehash(params: &Params, hash: &PasswordHash) -> bool {
    if hash.algorithm != argon2::ARGON2ID_IDENT || hash.version != Some(Version::V0x13.into()) {
        return true;
    }
    match Params::try_from(hash) {
        Ok(stored) => {
            stored.m_cost() != params.m_cost()
                || stored.t_cost() != params.t_cost()
                || stored.p_cost() != params.p_cost()
                || stored.output_len().unwrap_or(Params::DEFAULT_OUTPUT_LEN)
                    != params.output_len().unwrap_or(Params::DEFAULT_OUTPUT_LEN)
        }
        Err(_) => true,
    }
}

/// Cheap parameters for tests: 64 KiB, one pass.
#[cfg(test)]
pub(crate) fn test_params() -> Params {
    Params::new(64, 1, 1, None).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hasher(permits: usize) -> Hasher {
        Hasher::with_params(test_params(), NonZeroUsize::new(permits).unwrap()).unwrap()
    }

    #[test]
    fn the_policy_counts_characters_and_bytes() {
        assert_eq!(check_policy(""), Err(FieldError::PasswordTooShort));
        assert_eq!(
            check_policy("elevenchars"),
            Err(FieldError::PasswordTooShort)
        );
        assert_eq!(check_policy("twelve chars"), Ok(()));
        // 11 characters of 4 bytes each: 44 bytes, still too short.
        assert_eq!(
            check_policy(&"🦀".repeat(11)),
            Err(FieldError::PasswordTooShort)
        );
        assert_eq!(check_policy(&"🦀".repeat(12)), Ok(()));
        // No composition rules.
        assert_eq!(check_policy("aaaaaaaaaaaa"), Ok(()));
        assert_eq!(check_policy(&"a".repeat(1024)), Ok(()));
        assert_eq!(
            check_policy(&"a".repeat(1025)),
            Err(FieldError::PasswordTooLong)
        );
        // 257 four-byte characters are 1028 bytes.
        assert_eq!(
            check_policy(&"🦀".repeat(257)),
            Err(FieldError::PasswordTooLong)
        );
    }

    #[test]
    fn production_hashes_are_argon2id_with_the_owasp_parameters() {
        let params = Params::new(ARGON2_M_COST_KIB, ARGON2_T_COST, ARGON2_P_COST, None).unwrap();
        let hash = hash_blocking(&params, "correct horse battery").unwrap();
        assert!(
            hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
            "{hash}"
        );
        let verified = verify_blocking(&params, "correct horse battery", &hash).unwrap();
        assert_eq!(
            verified,
            Verified {
                matches: true,
                needs_rehash: false
            }
        );
    }

    #[tokio::test]
    async fn verify_reports_a_match_and_old_parameters() {
        let hasher = hasher(2);
        let hash = hasher.hash("correct horse battery").await.unwrap();
        let ok = hasher.verify("correct horse battery", &hash).await.unwrap();
        assert!(ok.matches && !ok.needs_rehash);
        let wrong = hasher.verify("wrong horse battery", &hash).await.unwrap();
        assert!(!wrong.matches);

        // A hash made with other parameters still verifies, and asks for a rehash.
        let old = hash_blocking(
            &Params::new(32, 1, 1, None).unwrap(),
            "correct horse battery",
        )
        .unwrap();
        let ok = hasher.verify("correct horse battery", &old).await.unwrap();
        assert!(ok.matches && ok.needs_rehash);

        assert!(hasher.verify("x", "not a phc string").await.is_err());
    }

    #[tokio::test]
    async fn no_free_permit_means_busy_without_waiting() {
        let hasher = hasher(1);
        let held = hasher.hold_all_permits();
        assert!(matches!(
            hasher.hash("correct horse battery").await,
            Err(HashError::Busy)
        ));
        assert!(matches!(
            hasher.verify_dummy("x").await,
            Err(HashError::Busy)
        ));
        drop(held);
        assert!(hasher.hash("correct horse battery").await.is_ok());
    }

    #[tokio::test]
    async fn the_dummy_hash_never_matches_and_is_counted() {
        let hasher = hasher(1);
        assert_eq!(hasher.dummy_verifications(), 0);
        hasher.verify_dummy("correct horse battery").await.unwrap();
        assert_eq!(hasher.dummy_verifications(), 1);
    }
}
