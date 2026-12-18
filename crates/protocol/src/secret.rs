//! [`SecretToken`]: a string that `Debug` never prints.

use std::fmt;

use serde::{Deserialize, Serialize};
use specta::{Type, Types, datatype::DataType};

/// A secret on the wire: an access or refresh token, an authorization code or a PKCE verifier.
///
/// Serde reads and writes it as a plain string, and TypeScript sees `string`. `Debug` prints `<redacted>`, so a
/// request or response type that holds one can be logged with `{:?}` without leaking it. There is no `Display`:
/// reading the value takes [`SecretToken::expose`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretToken(String);

impl SecretToken {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The secret itself.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// The secret itself, by value.
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl From<String> for SecretToken {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Debug for SecretToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl Type for SecretToken {
    fn definition(types: &mut Types) -> DataType {
        String::definition(types)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_the_value_and_serde_keeps_it() {
        let token = SecretToken::new("s3cr3t");
        assert_eq!(format!("{token:?}"), "<redacted>");
        assert_eq!(serde_json::to_string(&token).unwrap(), "\"s3cr3t\"");
        let back: SecretToken = serde_json::from_str("\"s3cr3t\"").unwrap();
        assert_eq!(back.expose(), "s3cr3t");
    }
}
