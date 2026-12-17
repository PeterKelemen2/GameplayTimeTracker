//! The input rules for emails, usernames and display names ([ADR 0037]).
//!
//! [ADR 0037]: ../../../../docs/decisions/0037-accounts-passwords-bootstrap-registration-invites.md

use unicode_normalization::UnicodeNormalization;

use crate::error::FieldError;

pub const EMAIL_MAX_BYTES: usize = 254;
pub const USERNAME_MIN_CHARS: usize = 3;
pub const USERNAME_MAX_CHARS: usize = 32;
pub const DISPLAY_NAME_MAX_CHARS: usize = 64;

/// Trims and lower-cases an email. No shape check: login uses this form for the lookup and for the rate-limit keys,
/// and an email that could never be valid simply finds no user.
pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

/// [`normalize_email`], then the shape check: exactly one `@`, non-empty parts, at most 254 bytes, no whitespace and
/// no control characters.
pub fn email(email: &str) -> Result<String, FieldError> {
    let email = normalize_email(email);
    let well_formed = email.len() <= EMAIL_MAX_BYTES
        && !email.chars().any(|c| c.is_whitespace() || c.is_control())
        && matches!(email.split_once('@'), Some((local, domain))
            if !local.is_empty() && !domain.is_empty() && !domain.contains('@'));
    if well_formed {
        Ok(email)
    } else {
        Err(FieldError::EmailInvalid)
    }
}

/// NFKC-normalizes a username and checks it: 3 to 32 characters; letters, digits, `_`, `-` and `.`; no punctuation at
/// the start or the end. Returns the form to store (NFKC, the case the user typed). The database's unique index on
/// `lower(normalize(username, NFKC))` decides whether it is taken.
pub fn username(username: &str) -> Result<String, FieldError> {
    let username: String = username.nfkc().collect();
    let count = username.chars().count();
    if count < USERNAME_MIN_CHARS {
        return Err(FieldError::UsernameTooShort);
    }
    if count > USERNAME_MAX_CHARS {
        return Err(FieldError::UsernameTooLong);
    }
    let is_punct = |c: char| matches!(c, '_' | '-' | '.');
    let allowed = username.chars().all(|c| c.is_alphanumeric() || is_punct(c));
    let starts_or_ends_with_punct = username.starts_with(is_punct) || username.ends_with(is_punct);
    if !allowed || starts_or_ends_with_punct {
        return Err(FieldError::UsernameInvalid);
    }
    Ok(username)
}

/// The form two usernames are compared in: NFKC, then lower case. The same as the database index.
pub fn username_key(username: &str) -> String {
    username.nfkc().collect::<String>().to_lowercase()
}

/// Trims a display name. Empty means none. At most 64 characters, no control characters.
pub fn display_name(display_name: Option<&str>) -> Result<Option<String>, FieldError> {
    let Some(name) = display_name.map(str::trim).filter(|name| !name.is_empty()) else {
        return Ok(None);
    };
    if name.chars().count() > DISPLAY_NAME_MAX_CHARS {
        return Err(FieldError::DisplayNameTooLong);
    }
    if name.chars().any(char::is_control) {
        return Err(FieldError::DisplayNameInvalid);
    }
    Ok(Some(name.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails_are_trimmed_and_lower_cased() {
        assert_eq!(
            email("  Alice@Example.COM \n").unwrap(),
            "alice@example.com"
        );
        assert_eq!(email("ÁLVARO@example.com").unwrap(), "álvaro@example.com");
        assert_eq!(normalize_email(" X@Y "), "x@y");
    }

    #[test]
    fn email_shape_check() {
        for bad in [
            "",
            "alice",
            "@example.com",
            "alice@",
            "a@b@c",
            "al ice@example.com",
            "alice@exa\tmple.com",
            "alice\u{0}@example.com",
            "alice\u{7f}@example.com",
        ] {
            assert_eq!(email(bad), Err(FieldError::EmailInvalid), "{bad:?}");
        }
        let long_local = "a".repeat(250);
        assert!(email(&format!("{long_local}@b.c")).is_ok()); // 254 bytes
        assert_eq!(
            email(&format!("{long_local}a@b.c")),
            Err(FieldError::EmailInvalid)
        );
    }

    #[test]
    fn usernames_are_nfkc_normalized_and_keep_their_case() {
        // Full-width letters become ASCII; the case stays.
        assert_eq!(username("ＡｄＭｉｎ").unwrap(), "AdMin");
        assert_eq!(username_key("ＡｄＭｉｎ"), "admin");
        assert_eq!(username_key("Admin"), username_key("ａｄｍｉｎ"));
        // The ligature ﬁ is two letters after NFKC.
        assert_eq!(username("ﬁle").unwrap(), "file");
        assert_eq!(username("Zoë.B-2_x").unwrap(), "Zoë.B-2_x");
        assert_eq!(username("名前です").unwrap(), "名前です");
    }

    #[test]
    fn username_rules() {
        assert_eq!(username("ab"), Err(FieldError::UsernameTooShort));
        assert_eq!(username(""), Err(FieldError::UsernameTooShort));
        assert!(username("abc").is_ok());
        assert!(username(&"a".repeat(32)).is_ok());
        assert_eq!(username(&"a".repeat(33)), Err(FieldError::UsernameTooLong));
        for bad in [
            "_abc",
            "abc_",
            ".abc",
            "abc.",
            "-abc",
            "abc-",
            "a b",
            "a@b",
            "a\u{200b}bc",
            "ab\tc",
            "a/bc",
        ] {
            assert_eq!(username(bad), Err(FieldError::UsernameInvalid), "{bad:?}");
        }
        // Counted after NFKC: three full-width letters are three characters.
        assert!(username("ａｂｃ").is_ok());
    }

    #[test]
    fn display_name_rules() {
        assert_eq!(display_name(None), Ok(None));
        assert_eq!(display_name(Some("   ")), Ok(None));
        assert_eq!(
            display_name(Some(" Alice B. ")),
            Ok(Some("Alice B.".to_owned()))
        );
        assert!(display_name(Some(&"é".repeat(64))).is_ok());
        assert_eq!(
            display_name(Some(&"é".repeat(65))),
            Err(FieldError::DisplayNameTooLong)
        );
        assert_eq!(
            display_name(Some("Ali\u{1b}[31mce")),
            Err(FieldError::DisplayNameInvalid)
        );
    }
}
