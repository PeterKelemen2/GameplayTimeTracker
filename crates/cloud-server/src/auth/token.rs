//! Random tokens and their stored hashes ([cloud-schema.md § Token format]).
//!
//! - A secret is 32 random bytes in base64url without padding: 43 characters.
//! - The database stores `sha256` of the secret's text, as lower-case hex. Setup tokens, invite tokens and session
//!   secrets all use [`hash_hex`].
//! - A session token is `<session_id>.<secret>`, the session ID a hyphenated UUID.
//!
//! [cloud-schema.md § Token format]: ../../../../docs/data/cloud-schema.md#token-format

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use uuid::Uuid;

/// Random bytes in a secret.
pub const SECRET_BYTES: usize = 32;
/// Characters of a secret in base64url without padding.
pub const SECRET_CHARS: usize = 43;
const UUID_CHARS: usize = 36;

/// A new 256-bit secret, base64url without padding.
///
/// # Panics
///
/// When the operating system cannot give random bytes. The server cannot work safely without them.
pub fn random_token() -> String {
    let mut bytes = [0u8; SECRET_BYTES];
    getrandom::fill(&mut bytes).expect("the operating system's random number generator failed");
    URL_SAFE_NO_PAD.encode(bytes)
}

/// `sha256(token)` as lower-case hex.
pub fn hash_hex(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// Compares two hashes in constant time.
pub fn hashes_equal(a: &str, b: &str) -> bool {
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

/// `true` when `secret` has the shape of [`random_token`]'s output.
pub fn is_secret_shaped(secret: &str) -> bool {
    secret.len() == SECRET_CHARS
        && secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A session token: the row's ID and the secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionToken {
    pub id: Uuid,
    pub secret: String,
}

impl SessionToken {
    /// A new token for a new session.
    pub fn generate() -> Self {
        Self {
            id: Uuid::now_v7(),
            secret: random_token(),
        }
    }

    /// Parses `<hyphenated uuid>.<43 base64url characters>`. Anything else is `None`.
    pub fn parse(value: &str) -> Option<Self> {
        let (id, secret) = value.split_once('.')?;
        if id.len() != UUID_CHARS || !is_secret_shaped(secret) {
            return None;
        }
        let id = Uuid::try_parse(id).ok()?;
        Some(Self {
            id,
            secret: secret.to_owned(),
        })
    }

    /// The cookie value.
    pub fn encode(&self) -> String {
        format!("{}.{}", self.id.hyphenated(), self.secret)
    }

    /// What `auth_sessions.token_hash` stores.
    pub fn secret_hash(&self) -> String {
        hash_hex(&self.secret)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_43_base64url_characters_and_differ() {
        let a = random_token();
        let b = random_token();
        assert!(is_secret_shaped(&a), "{a}");
        assert_ne!(a, b);
    }

    #[test]
    fn hashes_are_lower_case_sha256_hex() {
        assert_eq!(
            hash_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(hashes_equal(&hash_hex("abc"), &hash_hex("abc")));
        assert!(!hashes_equal(&hash_hex("abc"), &hash_hex("abd")));
        assert!(!hashes_equal("ab", "abc"));
    }

    #[test]
    fn session_tokens_round_trip() {
        let token = SessionToken::generate();
        assert_eq!(SessionToken::parse(&token.encode()), Some(token));
    }

    #[test]
    fn malformed_session_tokens_are_refused() {
        let good = SessionToken::generate().encode();
        let (id, secret) = good.split_once('.').unwrap();
        let simple_id = Uuid::parse_str(id).unwrap().simple().to_string();
        for bad in [
            String::new(),
            ".".to_owned(),
            id.to_owned(),
            format!("{id}."),
            format!("{id}.{secret}x"),
            format!("{id}.{}", &secret[1..]),
            format!("{id}.{}+", &secret[1..]),
            format!("{simple_id}.{secret}"),
            format!("{{{id}}}.{secret}"),
            format!("{id}.{secret}.{secret}"),
            format!("not-a-uuid-but-36-characters-long!!.{secret}"),
        ] {
            assert_eq!(SessionToken::parse(&bad), None, "{bad}");
        }
    }
}
