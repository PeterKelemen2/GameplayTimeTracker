//! Desktop pairing: the consent decision and the token endpoint ([ADR 0043]).
//!
//! [ADR 0043]: ../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use crate::SecretToken;

/// The only OAuth client: the desktop app.
pub const CLIENT_ID: &str = "gtt-desktop";

/// The only PKCE method.
pub const CODE_CHALLENGE_METHOD: &str = "S256";

/// The `token_type` of every [`TokenResponse`].
pub const TOKEN_TYPE: &str = "Bearer";

/// How long an access token lasts: 15 minutes.
pub const ACCESS_TOKEN_LIFETIME_SECS: u32 = 900;

/// How long the previous refresh token still returns the same new pair after a rotation: 2 minutes.
pub const REFRESH_GRACE_SECS: u32 = 120;

/// How long a device session lasts without a refresh. Each refresh starts the period again.
pub const DEVICE_SESSION_DAYS: u32 = 90;

/// The most characters of a device name, after trim and NFC.
pub const DEVICE_NAME_MAX_CHARS: usize = 64;

/// The most characters of `client_version`.
pub const CLIENT_VERSION_MAX_CHARS: usize = 32;

/// The consent page's choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum AuthorizeDecision {
    Approve,
    Deny,
}

/// `POST /api/v1/oauth/authorize` (cookie session and CSRF header): the consent page's decision, with the fields of
/// the `GET /oauth/authorize` query. The page checks `response_type` itself; the server never receives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(deny_unknown_fields)]
pub struct AuthorizeRequest {
    /// [`CLIENT_ID`].
    pub client_id: String,
    /// `http://127.0.0.1:<port>/cb` or `http://[::1]:<port>/cb`.
    pub redirect_uri: String,
    /// 43 base64url characters.
    pub code_challenge: String,
    /// [`CODE_CHALLENGE_METHOD`].
    pub code_challenge_method: String,
    /// 16 to 128 base64url characters.
    pub state: String,
    /// 1 to [`DEVICE_NAME_MAX_CHARS`] characters; the user can edit it on the page.
    pub device_name: String,
    pub decision: AuthorizeDecision,
}

/// The answer to [`AuthorizeRequest`]. The page only calls `location.assign(redirect_to)`; it never builds the
/// address itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AuthorizeResponse {
    /// The loopback address with `code` and `state`, or with `error=access_denied` and `state`.
    pub redirect_to: String,
}

/// The desktop's operating system, as stored on its device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Windows,
    Linux,
}

impl Platform {
    /// The value as stored and sent: `windows` or `linux`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
        }
    }

    /// Parses [`Platform::as_str`]'s output.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "windows" => Some(Self::Windows),
            "linux" => Some(Self::Linux),
            _ => None,
        }
    }

    /// The platform this code runs on, if it is one of the two.
    pub fn current() -> Option<Self> {
        if cfg!(windows) {
            Some(Self::Windows)
        } else if cfg!(target_os = "linux") {
            Some(Self::Linux)
        } else {
            None
        }
    }
}

/// `POST /oauth/token`: a JSON body, tagged by `grant_type`. `Debug` never prints a secret.
///
/// A `grant_type` other than the two fails to deserialize; the server answers that with
/// `400 oauth.unsupported_grant_type` (it reads `grant_type` first).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "grant_type", rename_all = "snake_case", deny_unknown_fields)]
pub enum TokenRequest {
    /// The pairing: the code from the loopback redirect.
    AuthorizationCode {
        /// [`CLIENT_ID`].
        client_id: String,
        code: SecretToken,
        /// 43 to 128 characters of `[A-Za-z0-9-._~]`.
        code_verifier: SecretToken,
        /// The same address as in the authorize step.
        redirect_uri: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[specta(optional)]
        platform: Option<Platform>,
        /// At most [`CLIENT_VERSION_MAX_CHARS`] characters.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[specta(optional)]
        client_version: Option<String>,
        /// The device of an earlier pairing of this desktop. When it belongs to the same user, the server revokes it
        /// and moves its mappings, sessions and offsets to the new device (device succession).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[specta(optional)]
        previous_device_id: Option<Uuid>,
    },
    /// A refresh: rotates both tokens.
    RefreshToken {
        /// [`CLIENT_ID`].
        client_id: String,
        /// `<session_id>.<secret>`.
        refresh_token: SecretToken,
    },
}

/// The paired user, in [`TokenResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TokenUser {
    pub id: Uuid,
    pub username: String,
    pub display_name: Option<String>,
}

/// The answer of `POST /oauth/token`, for both grants. `Debug` never prints a token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TokenResponse {
    /// `<session_id>.<secret>`, sent as `Authorization: Bearer …`.
    pub access_token: SecretToken,
    /// [`TOKEN_TYPE`].
    pub token_type: String,
    /// Seconds until the access token expires: [`ACCESS_TOKEN_LIFETIME_SECS`].
    pub expires_in: u32,
    /// `<session_id>.<secret>`. Each refresh replaces it.
    pub refresh_token: SecretToken,
    pub device_id: Uuid,
    pub user: TokenUser,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn uuid(n: u8) -> Uuid {
        Uuid::from_bytes([n; 16])
    }

    #[test]
    fn authorization_code_grant_has_the_documented_shape() {
        let request = TokenRequest::AuthorizationCode {
            client_id: CLIENT_ID.to_owned(),
            code: SecretToken::new("the-code"),
            code_verifier: SecretToken::new("the-verifier"),
            redirect_uri: "http://127.0.0.1:5000/cb".to_owned(),
            platform: Some(Platform::Linux),
            client_version: Some("3.0.0".to_owned()),
            previous_device_id: Some(uuid(1)),
        };
        let value = json!({
            "grant_type": "authorization_code",
            "client_id": "gtt-desktop",
            "code": "the-code",
            "code_verifier": "the-verifier",
            "redirect_uri": "http://127.0.0.1:5000/cb",
            "platform": "linux",
            "client_version": "3.0.0",
            "previous_device_id": "01010101-0101-0101-0101-010101010101",
        });
        assert_eq!(serde_json::to_value(&request).unwrap(), value);
        assert_eq!(
            serde_json::from_value::<TokenRequest>(value).unwrap(),
            request
        );

        // The optional fields may be missing.
        let minimal = json!({
            "grant_type": "authorization_code",
            "client_id": "gtt-desktop",
            "code": "c",
            "code_verifier": "v",
            "redirect_uri": "http://[::1]:1/cb",
        });
        let parsed: TokenRequest = serde_json::from_value(minimal.clone()).unwrap();
        assert!(matches!(
            parsed,
            TokenRequest::AuthorizationCode {
                platform: None,
                client_version: None,
                previous_device_id: None,
                ..
            }
        ));
        assert_eq!(serde_json::to_value(&parsed).unwrap(), minimal);
    }

    #[test]
    fn platforms_round_trip_as_lower_case_strings() {
        for platform in [Platform::Windows, Platform::Linux] {
            assert_eq!(
                serde_json::to_value(platform).unwrap(),
                json!(platform.as_str())
            );
            assert_eq!(Platform::parse(platform.as_str()), Some(platform));
        }
        assert_eq!(Platform::parse("Windows"), None);
    }

    #[test]
    fn refresh_grant_has_the_documented_shape() {
        let request = TokenRequest::RefreshToken {
            client_id: CLIENT_ID.to_owned(),
            refresh_token: SecretToken::new("sid.secret"),
        };
        let value = json!({
            "grant_type": "refresh_token",
            "client_id": "gtt-desktop",
            "refresh_token": "sid.secret",
        });
        assert_eq!(serde_json::to_value(&request).unwrap(), value);
        assert_eq!(
            serde_json::from_value::<TokenRequest>(value).unwrap(),
            request
        );
    }

    #[test]
    fn token_requests_refuse_unknown_grants_and_fields() {
        assert!(
            serde_json::from_value::<TokenRequest>(json!({
                "grant_type": "password", "client_id": "gtt-desktop",
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<TokenRequest>(json!({
                "grant_type": "refresh_token", "client_id": "gtt-desktop", "refresh_token": "x", "scope": "all",
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<TokenRequest>(json!({ "client_id": "gtt-desktop" })).is_err()
        );
    }

    #[test]
    fn debug_never_prints_a_token() {
        let request = TokenRequest::AuthorizationCode {
            client_id: CLIENT_ID.to_owned(),
            code: SecretToken::new("CODE-SECRET"),
            code_verifier: SecretToken::new("VERIFIER-SECRET"),
            redirect_uri: "http://127.0.0.1:5000/cb".to_owned(),
            platform: None,
            client_version: None,
            previous_device_id: None,
        };
        let refresh = TokenRequest::RefreshToken {
            client_id: CLIENT_ID.to_owned(),
            refresh_token: SecretToken::new("REFRESH-SECRET"),
        };
        let response = TokenResponse {
            access_token: SecretToken::new("ACCESS-SECRET"),
            token_type: TOKEN_TYPE.to_owned(),
            expires_in: ACCESS_TOKEN_LIFETIME_SECS,
            refresh_token: SecretToken::new("REFRESH-SECRET"),
            device_id: uuid(2),
            user: TokenUser {
                id: uuid(3),
                username: "ada".to_owned(),
                display_name: None,
            },
        };
        let text = format!("{request:?} {refresh:?} {response:?}");
        assert!(!text.contains("SECRET"), "{text}");
        assert!(text.contains("<redacted>"), "{text}");
    }

    #[test]
    fn token_response_has_the_documented_shape() {
        let response = TokenResponse {
            access_token: SecretToken::new("a.b"),
            token_type: TOKEN_TYPE.to_owned(),
            expires_in: 900,
            refresh_token: SecretToken::new("c.d"),
            device_id: uuid(2),
            user: TokenUser {
                id: uuid(3),
                username: "ada".to_owned(),
                display_name: Some("Ada".to_owned()),
            },
        };
        let value = json!({
            "access_token": "a.b",
            "token_type": "Bearer",
            "expires_in": 900,
            "refresh_token": "c.d",
            "device_id": "02020202-0202-0202-0202-020202020202",
            "user": { "id": "03030303-0303-0303-0303-030303030303", "username": "ada", "display_name": "Ada" },
        });
        assert_eq!(serde_json::to_value(&response).unwrap(), value);
        assert_eq!(
            serde_json::from_value::<TokenResponse>(value).unwrap(),
            response
        );
    }

    #[test]
    fn authorize_request_round_trips_and_refuses_unknown_fields() {
        let value = json!({
            "client_id": "gtt-desktop",
            "redirect_uri": "http://127.0.0.1:5000/cb",
            "code_challenge": "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
            "code_challenge_method": "S256",
            "state": "abcdefghijklmnop",
            "device_name": "Gaming PC",
            "decision": "approve",
        });
        let request: AuthorizeRequest = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(request.decision, AuthorizeDecision::Approve);
        assert_eq!(serde_json::to_value(&request).unwrap(), value);
        let mut extra = value;
        extra["response_type"] = json!("code");
        assert!(serde_json::from_value::<AuthorizeRequest>(extra).is_err());
        assert_eq!(
            serde_json::to_value(AuthorizeDecision::Deny).unwrap(),
            json!("deny")
        );
    }
}
