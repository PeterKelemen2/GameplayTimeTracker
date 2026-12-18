//! The encryption of the refresh retry grace row ([ADR 0043], [cloud-schema.md § Token format]).
//!
//! - **Key:** HKDF-SHA256. The input key material is the old refresh secret's base64url text as sent, the salt is the
//!   session ID's 16 bytes, the info is `"gtt refresh grace v1"`, and the output is 32 bytes.
//! - **Cipher:** ChaCha20-Poly1305 with a random 96-bit nonce. The associated data is the session ID's bytes followed
//!   by `replaced_hash` (the sha256 hex of the old secret, as stored in the row).
//! - **Plaintext:** the JSON of [`GracePair`]: the new access token, the new refresh token and the access token's
//!   expiry.
//!
//! The server never stores the old secret, so only a client that presents it can make the server decrypt the row; a
//! database dump or an SQL read cannot.
//!
//! [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
//! [cloud-schema.md § Token format]: ../../../../docs/data/cloud-schema.md#token-format

use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use uuid::Uuid;

/// The HKDF info string. A new version of the format gets a new string.
const HKDF_INFO: &[u8] = b"gtt refresh grace v1";
/// Bytes of a ChaCha20-Poly1305 nonce.
pub const NONCE_BYTES: usize = 12;

/// The new token pair of a rotation, as the grace row holds it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GracePair {
    /// `<session_id>.<secret>`
    pub access_token: String,
    /// `<session_id>.<secret>`
    pub refresh_token: String,
    /// When the access token expires, in Unix milliseconds.
    pub access_expires_at_ms: i64,
}

impl std::fmt::Debug for GracePair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GracePair")
            .field("access_expires_at_ms", &self.access_expires_at_ms)
            .finish_non_exhaustive()
    }
}

/// An encrypted [`GracePair`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    pub nonce: [u8; NONCE_BYTES],
    pub ciphertext: Vec<u8>,
}

fn cipher(old_secret: &str, session_id: Uuid) -> ChaCha20Poly1305 {
    let hkdf = Hkdf::<Sha256>::new(Some(session_id.as_bytes()), old_secret.as_bytes());
    let mut key = [0u8; 32];
    hkdf.expand(HKDF_INFO, &mut key)
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    ChaCha20Poly1305::new(&key.into())
}

fn associated_data(session_id: Uuid, replaced_hash: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(16 + replaced_hash.len());
    aad.extend_from_slice(session_id.as_bytes());
    aad.extend_from_slice(replaced_hash.as_bytes());
    aad
}

/// Encrypts `pair` under the key of `old_secret` (the refresh secret that the rotation replaced).
///
/// # Panics
///
/// When the operating system cannot give random bytes for the nonce.
pub fn seal(old_secret: &str, session_id: Uuid, replaced_hash: &str, pair: &GracePair) -> Sealed {
    let mut nonce = [0u8; NONCE_BYTES];
    getrandom::fill(&mut nonce).expect("the operating system's random number generator failed");
    let plaintext = serde_json::to_vec(pair).expect("a grace pair serializes");
    let aad = associated_data(session_id, replaced_hash);
    let ciphertext = cipher(old_secret, session_id)
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: &plaintext,
                aad: &aad,
            },
        )
        .expect("ChaCha20-Poly1305 encrypts a message of this size");
    Sealed { nonce, ciphertext }
}

/// Decrypts a grace row with the key of `presented_secret`. `None` when the secret, the session, the hash or the row
/// do not fit: the tag check fails.
pub fn open(
    presented_secret: &str,
    session_id: Uuid,
    replaced_hash: &str,
    nonce: &[u8],
    ciphertext: &[u8],
) -> Option<GracePair> {
    let nonce: [u8; NONCE_BYTES] = nonce.try_into().ok()?;
    let aad = associated_data(session_id, replaced_hash);
    let plaintext = cipher(presented_secret, session_id)
        .decrypt(
            &Nonce::from(nonce),
            Payload {
                msg: ciphertext,
                aad: &aad,
            },
        )
        .ok()?;
    serde_json::from_slice(&plaintext).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::token::{hash_hex, random_token};

    fn pair() -> GracePair {
        GracePair {
            access_token: format!("{}.{}", Uuid::now_v7(), random_token()),
            refresh_token: format!("{}.{}", Uuid::now_v7(), random_token()),
            access_expires_at_ms: 1_800_000_000_000,
        }
    }

    #[test]
    fn a_sealed_pair_opens_with_the_old_secret_only() {
        let old = random_token();
        let session = Uuid::now_v7();
        let hash = hash_hex(&old);
        let pair = pair();
        let sealed = seal(&old, session, &hash, &pair);

        assert_eq!(
            open(&old, session, &hash, &sealed.nonce, &sealed.ciphertext),
            Some(pair.clone())
        );
        // Another secret, another session, another hash, a changed nonce or ciphertext: no.
        assert_eq!(
            open(
                &random_token(),
                session,
                &hash,
                &sealed.nonce,
                &sealed.ciphertext
            ),
            None
        );
        assert_eq!(
            open(
                &old,
                Uuid::now_v7(),
                &hash,
                &sealed.nonce,
                &sealed.ciphertext
            ),
            None
        );
        assert_eq!(
            open(
                &old,
                session,
                &hash_hex("x"),
                &sealed.nonce,
                &sealed.ciphertext
            ),
            None
        );
        let mut nonce = sealed.nonce;
        nonce[0] ^= 1;
        assert_eq!(open(&old, session, &hash, &nonce, &sealed.ciphertext), None);
        let mut ciphertext = sealed.ciphertext.clone();
        ciphertext[0] ^= 1;
        assert_eq!(open(&old, session, &hash, &sealed.nonce, &ciphertext), None);
        assert_eq!(
            open(
                &old,
                session,
                &hash,
                &sealed.nonce[..11],
                &sealed.ciphertext
            ),
            None
        );
    }

    #[test]
    fn the_ciphertext_holds_no_token_and_nonces_differ() {
        let old = random_token();
        let session = Uuid::now_v7();
        let hash = hash_hex(&old);
        let pair = pair();
        let a = seal(&old, session, &hash, &pair);
        let b = seal(&old, session, &hash, &pair);
        assert_ne!(a.nonce, b.nonce);
        assert_ne!(a.ciphertext, b.ciphertext);
        for token in [&pair.access_token, &pair.refresh_token] {
            let secret = token.split_once('.').unwrap().1.as_bytes();
            assert!(!a.ciphertext.windows(secret.len()).any(|w| w == secret));
        }
        assert!(!format!("{pair:?}").contains(&pair.refresh_token));
    }
}
