//! The SteamGridDB API key.

use std::fmt;

use reqwest::header::HeaderValue;

use crate::SgdbError;

/// The longest key accepted. SGDB keys are 32 hex characters; the cap only keeps a pasted
/// paragraph out of a header.
const MAX_KEY_LEN: usize = 128;

/// A SteamGridDB API key.
///
/// It has no `Display` and its `Debug` prints `ApiKey(<redacted>)`, so a `{:?}` in a log line or
/// an error cannot leak it. The client sends it only in the `Authorization` header, marked
/// sensitive, and never puts it into a URL.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    /// Checks the format of a key: 1 to 128 visible ASCII characters, after trimming spaces.
    /// Anything else (spaces inside, control characters, non-ASCII) cannot be a key, and a CR or LF
    /// could break the header.
    ///
    /// # Errors
    ///
    /// [`SgdbError::InvalidInput`] if the key has an invalid format. The error never holds the key.
    pub fn new(key: impl Into<String>) -> Result<Self, SgdbError> {
        let key = key.into();
        let trimmed = key.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_KEY_LEN
            || !trimmed.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(SgdbError::invalid(
                "The SteamGridDB API key has an invalid format",
            ));
        }
        Ok(Self(trimmed.to_owned()))
    }

    /// The `Authorization` header value, marked sensitive so that `http`'s `Debug` hides it too.
    pub(crate) fn bearer_header(&self) -> HeaderValue {
        let mut value = HeaderValue::from_str(&format!("Bearer {}", self.0))
            .expect("ApiKey::new allows only visible ASCII");
        value.set_sensitive(true);
        value
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_a_normal_key_and_trims_it() {
        let key = ApiKey::new("  0123456789abcdef0123456789abcdef\n").unwrap();
        assert_eq!(key.0, "0123456789abcdef0123456789abcdef");
    }

    #[test]
    fn rejects_malformed_keys() {
        let too_long = "a".repeat(MAX_KEY_LEN + 1);
        for bad in [
            "",
            "   ",
            "ab cd",
            "abc\r\nX-Evil: 1",
            "ключ",
            "a\0b",
            too_long.as_str(),
        ] {
            let error = ApiKey::new(bad).unwrap_err();
            assert_eq!(error.code(), "sgdb.invalid_input", "{bad:?}");
            assert!(!error.to_string().contains(bad.trim()) || bad.trim().is_empty());
        }
    }

    #[test]
    fn debug_is_redacted() {
        let key = ApiKey::new("supersecretkey").unwrap();
        assert_eq!(format!("{key:?}"), "ApiKey(<redacted>)");
        let header = key.bearer_header();
        assert!(header.is_sensitive());
        assert!(!format!("{header:?}").contains("supersecretkey"));
    }
}
