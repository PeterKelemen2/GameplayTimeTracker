//! Desktop pairing on the server ([ADR 0043]): the field rules of the authorize step, PKCE, the token endpoint
//! ([`token`]), the encrypted refresh retry grace ([`grace`]) and the cleanup task.
//!
//! The consent decision (`POST /api/v1/oauth/authorize`) is in [`crate::api::oauth`], the devices API in
//! [`crate::api::devices`], bearer auth in [`crate::auth::bearer`].
//!
//! [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md

pub mod grace;
pub mod token;

use std::time::Duration;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use subtle::ConstantTimeEq;

/// How long an authorization code lasts.
pub const CODE_LIFETIME: time::Duration = time::Duration::seconds(60);
/// How long a code row stays after it expired, so a reused code still finds its row and revokes its session.
pub const CODE_KEPT_AFTER_EXPIRY: time::Duration = time::Duration::days(1);
/// How often [`spawn_cleanup`] runs.
pub const CLEANUP_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// Characters of a PKCE S256 challenge: base64url of 32 bytes, without padding.
pub const CODE_CHALLENGE_CHARS: usize = 43;
/// The length range of `state`.
pub const STATE_CHARS: std::ops::RangeInclusive<usize> = 16..=128;
/// The length range of a PKCE verifier (RFC 7636 §4.1).
pub const VERIFIER_CHARS: std::ops::RangeInclusive<usize> = 43..=128;

fn is_base64url(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `true` for exactly `http://127.0.0.1:<port>/cb` or `http://[::1]:<port>/cb`, the port 1 to 65535 in decimal
/// without leading zeros. Compared as text, so a query, a fragment, user info, another path, another host spelling
/// (`localhost`, `127.1`, `[0:0::1]`) or a missing port never pass.
pub fn is_valid_redirect_uri(uri: &str) -> bool {
    let Some(rest) = uri
        .strip_prefix("http://127.0.0.1:")
        .or_else(|| uri.strip_prefix("http://[::1]:"))
    else {
        return false;
    };
    let Some(port) = rest.strip_suffix("/cb") else {
        return false;
    };
    let decimal = !port.is_empty()
        && port.len() <= 5
        && port.bytes().all(|b| b.is_ascii_digit())
        && !port.starts_with('0');
    decimal && port.parse::<u32>().is_ok_and(|port| port <= 65_535)
}

/// `true` for exactly 43 base64url characters.
pub fn is_valid_code_challenge(challenge: &str) -> bool {
    challenge.len() == CODE_CHALLENGE_CHARS && is_base64url(challenge)
}

/// `true` for 16 to 128 base64url characters.
pub fn is_valid_state(state: &str) -> bool {
    STATE_CHARS.contains(&state.len()) && is_base64url(state)
}

/// `true` for 43 to 128 characters of `[A-Za-z0-9-._~]` (RFC 7636 §4.1).
pub fn is_valid_verifier(verifier: &str) -> bool {
    VERIFIER_CHARS.contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

/// `true` for 1 to 32 characters of a version: ASCII letters, digits, `.`, `-` and `+` (`3.1.0`, `3.1.0-beta.2+abc`).
pub fn is_valid_client_version(version: &str) -> bool {
    (1..=protocol::CLIENT_VERSION_MAX_CHARS).contains(&version.len())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
}

/// `base64url(sha256(verifier)) == challenge`, compared in constant time.
pub fn pkce_matches(verifier: &str, challenge: &str) -> bool {
    let computed = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    computed.as_bytes().ct_eq(challenge.as_bytes()).into()
}

/// Deletes the grace rows that expired, and the codes that expired more than [`CODE_KEPT_AFTER_EXPIRY`] ago. Returns
/// the numbers of deleted rows.
pub async fn cleanup(pool: &PgPool) -> Result<(u64, u64), sqlx::Error> {
    let grace = sqlx::query("DELETE FROM oauth_refresh_grace WHERE expires_at <= now()")
        .execute(pool)
        .await?
        .rows_affected();
    let codes = sqlx::query(
        "DELETE FROM oauth_authorization_codes WHERE expires_at < now() - make_interval(secs => $1)",
    )
    .bind(CODE_KEPT_AFTER_EXPIRY.as_seconds_f64())
    .execute(pool)
    .await?
    .rows_affected();
    Ok((grace, codes))
}

/// Runs [`cleanup`] every [`CLEANUP_INTERVAL`], the first time at once. A failure is logged and tried again at the
/// next tick. `main` aborts the task at shutdown.
pub fn spawn_cleanup(pool: PgPool) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(CLEANUP_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            match cleanup(&pool).await {
                Ok((grace, codes)) => {
                    tracing::debug!(grace, codes, "deleted expired grace rows and codes");
                }
                Err(error) => {
                    tracing::warn!(
                        error = format!("{error:#}"),
                        "cannot delete expired grace rows and codes"
                    );
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_uris_must_be_the_exact_loopback_form() {
        for good in [
            "http://127.0.0.1:1/cb",
            "http://127.0.0.1:8080/cb",
            "http://127.0.0.1:65535/cb",
            "http://[::1]:1/cb",
            "http://[::1]:49152/cb",
        ] {
            assert!(is_valid_redirect_uri(good), "{good}");
        }
        for bad in [
            "",
            "http://localhost:8080/cb",
            "http://127.0.0.1/cb",
            "http://127.0.0.1:/cb",
            "http://127.0.0.1:0/cb",
            "http://127.0.0.1:65536/cb",
            "http://127.0.0.1:99999/cb",
            "http://127.0.0.1:080/cb",
            "http://127.0.0.1:00001/cb",
            "http://127.0.0.1:+80/cb",
            "http://127.0.0.1:8080/cb?x=1",
            "http://127.0.0.1:8080/cb#frag",
            "http://127.0.0.1:8080/cb/",
            "http://127.0.0.1:8080/callback",
            "http://127.0.0.1:8080",
            "http://user@127.0.0.1:8080/cb",
            "http://user:pw@127.0.0.1:8080/cb",
            "http://127.0.0.1:8080@evil.example/cb",
            "https://127.0.0.1:8080/cb",
            "HTTP://127.0.0.1:8080/cb",
            "http://127.1:8080/cb",
            "http://[0:0:0:0:0:0:0:1]:8080/cb",
            "http://[::1]/cb",
            "http://[::1]:0/cb",
            "http://[::1]:65536/cb",
            "http://[::1]:8080/cb?code=x",
            "http://10.0.0.1:8080/cb",
            " http://127.0.0.1:8080/cb",
        ] {
            assert!(!is_valid_redirect_uri(bad), "{bad}");
        }
    }

    #[test]
    fn challenge_state_verifier_and_version_shapes() {
        let challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert!(is_valid_code_challenge(challenge));
        assert!(!is_valid_code_challenge(&challenge[1..]));
        assert!(!is_valid_code_challenge(&format!("{challenge}A")));
        assert!(!is_valid_code_challenge(&challenge.replace('-', "+")));
        assert!(!is_valid_code_challenge(&format!("{}=", &challenge[1..])));

        assert!(is_valid_state(&"a".repeat(16)));
        assert!(is_valid_state(&"a_-".repeat(42)));
        assert!(!is_valid_state(&"a".repeat(15)));
        assert!(!is_valid_state(&"a".repeat(129)));
        assert!(!is_valid_state(&format!("{}&x", "a".repeat(16))));

        assert!(is_valid_verifier(&"a.~_-".repeat(9)));
        assert!(!is_valid_verifier(&"a".repeat(42)));
        assert!(!is_valid_verifier(&"a".repeat(129)));
        assert!(!is_valid_verifier(&format!("{}+", "a".repeat(43))));

        assert!(is_valid_client_version("3.0.0"));
        assert!(is_valid_client_version("3.1.0-beta.2+abc"));
        assert!(!is_valid_client_version(""));
        assert!(!is_valid_client_version(&"1".repeat(33)));
        assert!(!is_valid_client_version("3.0 beta"));
    }

    #[test]
    fn pkce_uses_s256_of_the_verifier_text() {
        // RFC 7636 appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert!(pkce_matches(verifier, challenge));
        assert!(!pkce_matches(&verifier.replace('d', "e"), challenge));
        assert!(!pkce_matches(verifier, &challenge[1..]));
    }
}
