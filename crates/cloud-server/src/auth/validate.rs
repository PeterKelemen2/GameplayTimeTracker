//! The input rules for emails, usernames and display names ([ADR 0037], tightened by [ADR 0042]).
//!
//! [ADR 0037]: ../../../../docs/decisions/0037-accounts-passwords-bootstrap-registration-invites.md
//! [ADR 0042]: ../../../../docs/decisions/0042-m5-security-review-decisions.md

use unicode_normalization::UnicodeNormalization;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

use crate::error::FieldError;

pub const EMAIL_MAX_BYTES: usize = 254;
pub const USERNAME_MIN_CHARS: usize = 3;
pub const USERNAME_MAX_CHARS: usize = 32;
pub const DISPLAY_NAME_MAX_CHARS: usize = 64;

/// Trims an email, normalizes it to NFC, and lower-cases it. NFC first, so a composed `é` and an `e` with a combining
/// accent are one email. No shape check: login uses this form for the lookup and for the rate-limit keys, and an
/// email that could never be valid simply finds no user.
pub fn normalize_email(email: &str) -> String {
    email.trim().nfc().collect::<String>().to_lowercase()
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

/// NFKC-normalizes a username and checks it: 3 to 32 characters; ASCII letters and digits, `_`, `-` and `.`; no
/// punctuation at the start or the end. Returns the form to store (NFKC, the case the user typed). The database's
/// unique index on `lower(normalize(username, NFKC))` decides whether it is taken.
///
/// ASCII only ([ADR 0042]): a name in another script can look exactly like an ASCII one (Cyrillic `а` and Latin `a`)
/// and be another account. NFKC still runs first, so a full-width `ａｄｍｉｎ` becomes `admin`.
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
    let allowed = username
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || is_punct(c));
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

/// Trims a display name. Empty means none. At most 64 characters, no control characters (Cc), and no format
/// characters (Cf: bidi controls such as U+202E, zero-width spaces) except U+200D, the zero-width joiner that emoji
/// sequences need ([ADR 0042]).
pub fn display_name(display_name: Option<&str>) -> Result<Option<String>, FieldError> {
    let Some(name) = display_name.map(str::trim).filter(|name| !name.is_empty()) else {
        return Ok(None);
    };
    if name.chars().count() > DISPLAY_NAME_MAX_CHARS {
        return Err(FieldError::DisplayNameTooLong);
    }
    if name.chars().any(is_forbidden_in_name) {
        return Err(FieldError::DisplayNameInvalid);
    }
    Ok(Some(name.to_owned()))
}

/// Checks a device name ([ADR 0043]): trimmed, NFC, 1 to 64 characters, with the character rules of
/// [`display_name`]. Returns the form to store. Unlike a display name, it cannot be empty: `validation.required`.
///
/// [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
pub fn device_name(name: &str) -> Result<String, FieldError> {
    let name: String = name.trim().nfc().collect();
    if name.is_empty() {
        return Err(FieldError::Required);
    }
    if name.chars().count() > protocol::DEVICE_NAME_MAX_CHARS {
        return Err(FieldError::DisplayNameTooLong);
    }
    if name.chars().any(is_forbidden_in_name) {
        return Err(FieldError::DisplayNameInvalid);
    }
    Ok(name)
}

/// Checks a game name ([ADR 0045]): trimmed, 1 to 200 characters, with the character rules of [`display_name`].
/// Returns the trimmed name. The codes are those of a device name.
///
/// [ADR 0045]: ../../../../docs/decisions/0045-game-identity-and-mapping.md
pub fn game_name(name: &str) -> Result<String, FieldError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(FieldError::Required);
    }
    if name.chars().count() > protocol::GAME_NAME_MAX_CHARS {
        return Err(FieldError::DisplayNameTooLong);
    }
    if name.chars().any(is_forbidden_in_name) {
        return Err(FieldError::DisplayNameInvalid);
    }
    Ok(name.to_owned())
}

/// Control characters (Cc) and format characters (Cf) but the zero-width joiner ([ADR 0042]).
///
/// [ADR 0042]: ../../../../docs/decisions/0042-m5-security-review-decisions.md
fn is_forbidden_in_name(c: char) -> bool {
    c.is_control() || (c != '\u{200d}' && c.general_category() == GeneralCategory::Format)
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
    fn emails_are_nfc_normalized_before_lower_casing() {
        // `é` composed (U+00E9) and decomposed (`e` + U+0301) are one email.
        let composed = email("Jos\u{e9}@example.com").unwrap();
        let decomposed = email("Jos\u{65}\u{301}@example.com").unwrap();
        assert_eq!(composed, "jos\u{e9}@example.com");
        assert_eq!(decomposed, composed);
        assert_eq!(
            normalize_email("JOSE\u{301}@example.com"),
            "jos\u{e9}@example.com"
        );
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
        assert_eq!(username("Zoe.B-2_x").unwrap(), "Zoe.B-2_x");
    }

    #[test]
    fn usernames_are_ascii_only() {
        for bad in [
            // Cyrillic а (U+0430), which looks like the Latin a.
            "\u{430}dmin",
            "Zoë",
            "名前です",
            "ad\u{301}min",
            "admin\u{200d}",
            "\u{660}\u{661}\u{662}",
        ] {
            assert_eq!(username(bad), Err(FieldError::UsernameInvalid), "{bad:?}");
        }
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
        assert_eq!(
            display_name(Some("Zoë 名前 Ünal")),
            Ok(Some("Zoë 名前 Ünal".to_owned()))
        );
    }

    #[test]
    fn display_names_refuse_format_characters_except_the_zero_width_joiner() {
        for bad in [
            "evil\u{202e}gnp.exe",
            "a\u{200b}b",
            "a\u{200e}b",
            "a\u{2066}b\u{2069}",
            "\u{feff}Alice",
            "a\u{ad}b",
        ] {
            assert_eq!(
                display_name(Some(bad)),
                Err(FieldError::DisplayNameInvalid),
                "{bad:?}"
            );
        }
        // A family emoji is joined with U+200D.
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        assert_eq!(display_name(Some(family)), Ok(Some(family.to_owned())));
    }

    #[test]
    fn game_names_are_trimmed_and_checked() {
        assert_eq!(game_name("  Hades II ").unwrap(), "Hades II");
        assert_eq!(game_name(&"é".repeat(200)).unwrap(), "é".repeat(200));
        assert_eq!(game_name(" "), Err(FieldError::Required));
        assert_eq!(
            game_name(&"a".repeat(201)),
            Err(FieldError::DisplayNameTooLong)
        );
        assert_eq!(game_name("a\u{202e}b"), Err(FieldError::DisplayNameInvalid));
    }

    #[test]
    fn device_names_are_trimmed_nfc_and_checked() {
        assert_eq!(device_name("  Gaming PC \n").unwrap(), "Gaming PC");
        // Decomposed é becomes the composed form.
        assert_eq!(device_name("Caf\u{65}\u{301}").unwrap(), "Caf\u{e9}");
        assert_eq!(device_name(&"é".repeat(64)).unwrap(), "é".repeat(64));
        assert_eq!(device_name("   "), Err(FieldError::Required));
        assert_eq!(device_name(""), Err(FieldError::Required));
        assert_eq!(
            device_name(&"a".repeat(65)),
            Err(FieldError::DisplayNameTooLong)
        );
        for bad in ["PC\u{202e}", "PC\u{200b}x", "a\u{7}b", "a\tb"] {
            assert_eq!(
                device_name(bad),
                Err(FieldError::DisplayNameInvalid),
                "{bad:?}"
            );
        }
        assert!(device_name("👩\u{200d}💻 laptop").is_ok());
    }
}
