//! PKCE, `state` and the authorize address ([ADR 0043], [ADR 0044] § PKCE and the loopback
//! listener).
//!
//! The verifier is 32 random bytes in base64url (43 characters), the challenge its S256, and
//! `state` 32 more random bytes in base64url. The authorize address is built here, in Rust, from
//! the normalized server address: the page never sends it and cannot choose its query.
//!
//! [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
//! [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use protocol::SecretToken;
use sha2::{Digest, Sha256};
use url::Url;

use super::url::ServerUrl;

/// 32 random bytes from the OS, base64url without padding: 43 characters.
pub(crate) fn random_token() -> String {
    let mut bytes = zeroize::Zeroizing::new([0_u8; 32]);
    getrandom::fill(bytes.as_mut()).expect("the operating system's random number generator failed");
    URL_SAFE_NO_PAD.encode(bytes.as_ref())
}

/// The S256 challenge of a verifier: `base64url(sha256(verifier))`.
pub(crate) fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// The secrets of one pairing attempt. `Debug` prints neither.
#[derive(Debug)]
pub(crate) struct PairingSecrets {
    pub(crate) verifier: SecretToken,
    pub(crate) state: SecretToken,
}

impl PairingSecrets {
    pub(crate) fn generate() -> Self {
        Self {
            verifier: SecretToken::new(random_token()),
            state: SecretToken::new(random_token()),
        }
    }
}

/// `<server>/oauth/authorize?…` with every parameter of [ADR 0043] § The authorization step,
/// form-encoded.
///
/// [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
pub(crate) fn authorize_url(
    server: &ServerUrl,
    redirect_uri: &str,
    secrets: &PairingSecrets,
    device_name: &str,
) -> Url {
    let mut url = server.endpoint("/oauth/authorize");
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", protocol::CLIENT_ID)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("code_challenge", &challenge(secrets.verifier.expose()))
        .append_pair("code_challenge_method", protocol::CODE_CHALLENGE_METHOD)
        .append_pair("state", secrets.state.expose())
        .append_pair("device_name", device_name);
    url
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn tokens_are_43_base64url_characters_and_differ() {
        let a = random_token();
        let b = random_token();
        assert_eq!(a.len(), 43);
        assert_ne!(a, b);
        assert!(
            a.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        );
    }

    #[test]
    fn the_challenge_is_s256() {
        // base64url(sha256(verifier)), without padding, as computed by another implementation.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r7wW1gFWFOEjXk"),
            "bwWFMyPfdG9qreDhH2lmftFx_dFeLDalzcT1gb_j68g"
        );
    }

    #[test]
    fn the_authorize_address_carries_every_parameter_encoded() {
        let server = super::super::url::normalize("https://GTT.example:8443").expect("url");
        let secrets = PairingSecrets::generate();
        let url = authorize_url(
            &server,
            "http://127.0.0.1:5000/cb",
            &secrets,
            "Ada's PC & co=1?#",
        );
        assert_eq!(url.scheme(), "https");
        assert_eq!(url.host_str(), Some("gtt.example"));
        assert_eq!(url.port(), Some(8443));
        assert_eq!(url.path(), "/oauth/authorize");
        assert_eq!(url.fragment(), None);
        let query: HashMap<String, String> = url.query_pairs().into_owned().collect();
        assert_eq!(query.len(), 7);
        assert_eq!(query["response_type"], "code");
        assert_eq!(query["client_id"], "gtt-desktop");
        assert_eq!(query["redirect_uri"], "http://127.0.0.1:5000/cb");
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(
            query["code_challenge"],
            challenge(secrets.verifier.expose())
        );
        assert_eq!(query["state"], secrets.state.expose());
        assert_eq!(query["device_name"], "Ada's PC & co=1?#");
        // The verifier itself never goes into the address.
        assert!(!url.as_str().contains(secrets.verifier.expose()));
        assert!(!format!("{secrets:?}").contains(secrets.state.expose()));
    }
}
