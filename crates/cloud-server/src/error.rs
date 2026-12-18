//! The error type for HTTP handlers, and its mapping to a status code and the stable JSON error shape
//! `{ code, message, details? }`.
//!
//! The UI branches on `code` and never parses `message`. The codes are the [`ErrorCode`] enum, which the web UI gets
//! as a string union in its generated bindings. `details` is only set by `validation.failed`: an object that maps a
//! field name to a code such as `validation.password_too_short`.
//!
//! An [`ApiError::Internal`] hides its cause from the client: the response says "internal server error", and the cause
//! goes to the log.

use std::collections::BTreeMap;

use axum::{
    Json,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Serialize;
use specta::Type;
use thiserror::Error;

/// Every error code of the API. Serialized as the dotted string in `#[serde(rename)]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
pub enum ErrorCode {
    #[serde(rename = "not_found")]
    NotFound,
    #[serde(rename = "auth.unauthenticated")]
    Unauthenticated,
    #[serde(rename = "auth.token_expired")]
    TokenExpired,
    #[serde(rename = "auth.invalid_credentials")]
    InvalidCredentials,
    #[serde(rename = "auth.password_change_required")]
    PasswordChangeRequired,
    #[serde(rename = "auth.forbidden")]
    Forbidden,
    #[serde(rename = "auth.busy")]
    Busy,
    #[serde(rename = "rate_limited")]
    RateLimited,
    #[serde(rename = "csrf.rejected")]
    CsrfRejected,
    #[serde(rename = "request.too_large")]
    TooLarge,
    #[serde(rename = "request.timeout")]
    Timeout,
    #[serde(rename = "validation.failed")]
    ValidationFailed,
    #[serde(rename = "setup.invalid_token")]
    SetupInvalidToken,
    #[serde(rename = "setup.already_done")]
    SetupAlreadyDone,
    #[serde(rename = "invite.invalid")]
    InviteInvalid,
    #[serde(rename = "registration.closed")]
    RegistrationClosed,
    #[serde(rename = "users.email_taken")]
    EmailTaken,
    #[serde(rename = "users.username_taken")]
    UsernameTaken,
    #[serde(rename = "users.last_admin")]
    LastAdmin,
    #[serde(rename = "users.cannot_disable_self")]
    CannotDisableSelf,
    #[serde(rename = "oauth.invalid_grant")]
    InvalidGrant,
    #[serde(rename = "oauth.invalid_client")]
    InvalidClient,
    #[serde(rename = "oauth.unsupported_grant_type")]
    UnsupportedGrantType,
    #[serde(rename = "devices.revoked")]
    DeviceRevoked,
    #[serde(rename = "games.sgdb_unknown")]
    GamesSgdbUnknown,
    #[serde(rename = "games.offset_out_of_range")]
    GamesOffsetOutOfRange,
    #[serde(rename = "sgdb.disabled")]
    SgdbDisabled,
    #[serde(rename = "sgdb.busy")]
    SgdbBusy,
    #[serde(rename = "sgdb.upstream_failed")]
    SgdbUpstreamFailed,
    #[serde(rename = "internal")]
    Internal,
}

impl ErrorCode {
    /// The code as the client sees it.
    pub fn as_str(self) -> &'static str {
        use protocol::codes;
        match self {
            Self::NotFound => codes::NOT_FOUND,
            Self::Unauthenticated => codes::AUTH_UNAUTHENTICATED,
            Self::TokenExpired => codes::AUTH_TOKEN_EXPIRED,
            Self::InvalidCredentials => codes::AUTH_INVALID_CREDENTIALS,
            Self::PasswordChangeRequired => codes::AUTH_PASSWORD_CHANGE_REQUIRED,
            Self::Forbidden => codes::AUTH_FORBIDDEN,
            Self::Busy => codes::AUTH_BUSY,
            Self::RateLimited => codes::RATE_LIMITED,
            Self::CsrfRejected => codes::CSRF_REJECTED,
            Self::TooLarge => codes::REQUEST_TOO_LARGE,
            Self::Timeout => codes::REQUEST_TIMEOUT,
            Self::ValidationFailed => codes::VALIDATION_FAILED,
            Self::SetupInvalidToken => codes::SETUP_INVALID_TOKEN,
            Self::SetupAlreadyDone => codes::SETUP_ALREADY_DONE,
            Self::InviteInvalid => codes::INVITE_INVALID,
            Self::RegistrationClosed => codes::REGISTRATION_CLOSED,
            Self::EmailTaken => codes::USERS_EMAIL_TAKEN,
            Self::UsernameTaken => codes::USERS_USERNAME_TAKEN,
            Self::LastAdmin => codes::USERS_LAST_ADMIN,
            Self::CannotDisableSelf => codes::USERS_CANNOT_DISABLE_SELF,
            Self::InvalidGrant => codes::OAUTH_INVALID_GRANT,
            Self::InvalidClient => codes::OAUTH_INVALID_CLIENT,
            Self::UnsupportedGrantType => codes::OAUTH_UNSUPPORTED_GRANT_TYPE,
            Self::DeviceRevoked => codes::DEVICES_REVOKED,
            Self::GamesSgdbUnknown => codes::GAMES_SGDB_UNKNOWN,
            Self::GamesOffsetOutOfRange => codes::GAMES_OFFSET_OUT_OF_RANGE,
            Self::SgdbDisabled => codes::SGDB_DISABLED,
            Self::SgdbBusy => codes::SGDB_BUSY,
            Self::SgdbUpstreamFailed => codes::SGDB_UPSTREAM_FAILED,
            Self::Internal => codes::INTERNAL,
        }
    }
}

/// The code of one invalid field, in the `details` of `validation.failed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Type)]
pub enum FieldError {
    /// The field is missing or empty.
    #[serde(rename = "validation.required")]
    Required,
    #[serde(rename = "validation.email_invalid")]
    EmailInvalid,
    #[serde(rename = "validation.username_too_short")]
    UsernameTooShort,
    #[serde(rename = "validation.username_too_long")]
    UsernameTooLong,
    /// A character that is not a letter, a digit, `_`, `-` or `.`, or punctuation at the start or the end.
    #[serde(rename = "validation.username_invalid")]
    UsernameInvalid,
    #[serde(rename = "validation.display_name_too_long")]
    DisplayNameTooLong,
    #[serde(rename = "validation.display_name_invalid")]
    DisplayNameInvalid,
    #[serde(rename = "validation.password_too_short")]
    PasswordTooShort,
    #[serde(rename = "validation.password_too_long")]
    PasswordTooLong,
    /// `current_password` of a password change does not match.
    #[serde(rename = "validation.current_password_wrong")]
    CurrentPasswordWrong,
    /// `new_password` of a password change is the current password.
    #[serde(rename = "validation.password_unchanged")]
    PasswordUnchanged,
    /// The request body is not JSON of the expected shape.
    #[serde(rename = "validation.invalid_body")]
    InvalidBody,
    /// A role name that does not exist.
    #[serde(rename = "validation.role_unknown")]
    RoleUnknown,
    /// A number outside its allowed range, for example an invite lifetime.
    #[serde(rename = "validation.out_of_range")]
    OutOfRange,
    /// A `tz` that is not an IANA zone of the bundled database ([ADR 0048]).
    ///
    /// [ADR 0048]: ../../../docs/decisions/0048-the-m6-web-ui-games-sessions-stats-devices-consent.md
    #[serde(rename = "validation.time_zone_unknown")]
    TimeZoneUnknown,
}

/// `{ field: code }` of a `validation.failed` error. Ordered, so the JSON is stable.
pub type FieldErrors = BTreeMap<&'static str, FieldError>;

#[derive(Debug, Error)]
pub enum ApiError {
    /// No API route or resource matches the request.
    #[error("not found")]
    NotFound,
    /// No valid session or bearer token.
    #[error("not logged in")]
    Unauthenticated,
    /// The bearer access token has expired: the desktop refreshes and retries ([ADR 0043]).
    ///
    /// [ADR 0043]: ../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
    #[error("the access token has expired")]
    TokenExpired,
    /// Wrong email or password, an unknown email or a disabled account. One error for all of them.
    #[error("wrong email or password")]
    InvalidCredentials,
    #[error("the password must be changed first")]
    PasswordChangeRequired,
    #[error("not allowed")]
    Forbidden,
    /// Every password hashing slot is in use ([ADR 0037]). `Retry-After: 1`.
    ///
    /// [ADR 0037]: ../../../docs/decisions/0037-accounts-passwords-bootstrap-registration-invites.md
    #[error("the server is busy, try again in a second")]
    Busy,
    /// A rate limit ([ADR 0039]). `Retry-After` in seconds.
    ///
    /// [ADR 0039]: ../../../docs/decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md
    #[error("too many requests")]
    RateLimited { retry_after_secs: u64 },
    #[error("the request failed the CSRF check")]
    CsrfRejected,
    #[error("the request body is too large")]
    TooLarge,
    /// The request body stalled for 10 s, or the request took over 30 s ([ADR 0042]).
    ///
    /// [ADR 0042]: ../../../docs/decisions/0042-m5-security-review-decisions.md
    #[error("the request took too long")]
    Timeout,
    #[error("some fields are not valid")]
    Validation(FieldErrors),
    #[error("the setup token is not valid")]
    SetupInvalidToken,
    #[error("the server is already set up")]
    SetupAlreadyDone,
    #[error("the invite is not valid")]
    InviteInvalid,
    #[error("registration is closed")]
    RegistrationClosed,
    #[error("the email is already in use")]
    EmailTaken,
    #[error("the username is already in use")]
    UsernameTaken,
    #[error("the last active admin must stay an active admin")]
    LastAdmin,
    #[error("you cannot disable your own account")]
    CannotDisableSelf,
    /// `/oauth/token`: a code that is unknown, used, expired or fails PKCE. `400 oauth.invalid_grant`.
    #[error("the authorization code is not valid")]
    InvalidCode,
    /// `/oauth/token`: a refresh token that does not work. `401 oauth.invalid_grant`.
    #[error("the refresh token is not valid")]
    InvalidRefreshToken,
    /// `/oauth/token`: a `client_id` other than `gtt-desktop`.
    #[error("unknown client")]
    InvalidClient,
    /// `/oauth/token`: a `grant_type` other than `authorization_code` or `refresh_token`.
    #[error("unsupported grant type")]
    UnsupportedGrantType,
    /// A change to a revoked device.
    #[error("the device is revoked")]
    DeviceRevoked,
    /// `:map` to an SGDB ID that SGDB does not know, or one out of range ([ADR 0045]). `422`.
    ///
    /// [ADR 0045]: ../../../docs/decisions/0045-game-identity-and-mapping.md
    #[error("SteamGridDB does not know this game")]
    GamesSgdbUnknown,
    /// `:map` with an imported offset outside 0 to 360 000 000 s. `422`.
    #[error("the imported playtime is out of range")]
    GamesOffsetOutOfRange,
    /// The SGDB proxy is off: the server has no `GTT_SGDB_API_KEY` ([ADR 0046]).
    ///
    /// [ADR 0046]: ../../../docs/decisions/0046-sgdb-proxy-search-and-game-lookup-in-m6.md
    #[error("the SteamGridDB proxy is off")]
    SgdbDisabled,
    /// The global upstream limit would make the request wait over 5 s. `Retry-After` in seconds.
    #[error("SteamGridDB is busy, try again later")]
    SgdbBusy { retry_after_secs: u64 },
    /// SGDB did not answer, or answered with an error.
    #[error("SteamGridDB did not answer")]
    SgdbUpstreamFailed,
    /// A bug or an infrastructure failure. The cause is logged, never sent.
    #[error("internal server error")]
    Internal(#[source] anyhow::Error),
}

impl ApiError {
    /// A `validation.failed` error for one field.
    pub fn field(name: &'static str, error: FieldError) -> Self {
        Self::Validation(FieldErrors::from([(name, error)]))
    }

    pub fn internal(error: impl Into<anyhow::Error>) -> Self {
        Self::Internal(error.into())
    }

    pub fn status(&self) -> StatusCode {
        match self {
            Self::NotFound | Self::SgdbDisabled => StatusCode::NOT_FOUND,
            Self::SgdbBusy { .. } => StatusCode::SERVICE_UNAVAILABLE,
            Self::SgdbUpstreamFailed => StatusCode::BAD_GATEWAY,
            Self::Unauthenticated
            | Self::TokenExpired
            | Self::InvalidCredentials
            | Self::InvalidRefreshToken
            | Self::InvalidClient => StatusCode::UNAUTHORIZED,
            Self::InvalidCode | Self::UnsupportedGrantType => StatusCode::BAD_REQUEST,
            Self::PasswordChangeRequired
            | Self::Forbidden
            | Self::CsrfRejected
            | Self::SetupInvalidToken
            | Self::InviteInvalid
            | Self::RegistrationClosed => StatusCode::FORBIDDEN,
            Self::Busy | Self::RateLimited { .. } => StatusCode::TOO_MANY_REQUESTS,
            Self::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Timeout => StatusCode::REQUEST_TIMEOUT,
            Self::Validation(_) | Self::GamesSgdbUnknown | Self::GamesOffsetOutOfRange => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            Self::SetupAlreadyDone
            | Self::EmailTaken
            | Self::UsernameTaken
            | Self::LastAdmin
            | Self::CannotDisableSelf
            | Self::DeviceRevoked => StatusCode::CONFLICT,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// The stable, machine-readable code. Clients branch on this value.
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotFound => ErrorCode::NotFound,
            Self::Unauthenticated => ErrorCode::Unauthenticated,
            Self::TokenExpired => ErrorCode::TokenExpired,
            Self::InvalidCredentials => ErrorCode::InvalidCredentials,
            Self::PasswordChangeRequired => ErrorCode::PasswordChangeRequired,
            Self::Forbidden => ErrorCode::Forbidden,
            Self::Busy => ErrorCode::Busy,
            Self::RateLimited { .. } => ErrorCode::RateLimited,
            Self::CsrfRejected => ErrorCode::CsrfRejected,
            Self::TooLarge => ErrorCode::TooLarge,
            Self::Timeout => ErrorCode::Timeout,
            Self::Validation(_) => ErrorCode::ValidationFailed,
            Self::SetupInvalidToken => ErrorCode::SetupInvalidToken,
            Self::SetupAlreadyDone => ErrorCode::SetupAlreadyDone,
            Self::InviteInvalid => ErrorCode::InviteInvalid,
            Self::RegistrationClosed => ErrorCode::RegistrationClosed,
            Self::EmailTaken => ErrorCode::EmailTaken,
            Self::UsernameTaken => ErrorCode::UsernameTaken,
            Self::LastAdmin => ErrorCode::LastAdmin,
            Self::CannotDisableSelf => ErrorCode::CannotDisableSelf,
            Self::InvalidCode | Self::InvalidRefreshToken => ErrorCode::InvalidGrant,
            Self::InvalidClient => ErrorCode::InvalidClient,
            Self::UnsupportedGrantType => ErrorCode::UnsupportedGrantType,
            Self::DeviceRevoked => ErrorCode::DeviceRevoked,
            Self::GamesSgdbUnknown => ErrorCode::GamesSgdbUnknown,
            Self::GamesOffsetOutOfRange => ErrorCode::GamesOffsetOutOfRange,
            Self::SgdbDisabled => ErrorCode::SgdbDisabled,
            Self::SgdbBusy { .. } => ErrorCode::SgdbBusy,
            Self::SgdbUpstreamFailed => ErrorCode::SgdbUpstreamFailed,
            Self::Internal(_) => ErrorCode::Internal,
        }
    }

    fn retry_after_secs(&self) -> Option<u64> {
        match self {
            Self::Busy => Some(1),
            Self::RateLimited { retry_after_secs } | Self::SgdbBusy { retry_after_secs } => {
                Some((*retry_after_secs).max(1))
            }
            _ => None,
        }
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(error.into())
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        Self::Internal(error)
    }
}

/// The JSON body of every API error: `{ code, message, details? }`.
#[derive(Debug, Serialize, Type)]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
    /// Only for `validation.failed`: `{ field: code }`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub details: Option<BTreeMap<String, FieldError>>,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if let Self::Internal(error) = &self {
            tracing::error!(error = format!("{error:#}"), "internal error");
        }
        let details = match &self {
            Self::Validation(fields) => Some(
                fields
                    .iter()
                    .map(|(&name, &error)| (name.to_owned(), error))
                    .collect(),
            ),
            _ => None,
        };
        let body = ErrorBody {
            code: self.code(),
            message: self.to_string(),
            details,
        };
        let mut response = (self.status(), Json(body)).into_response();
        if let Some(secs) = self.retry_after_secs() {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(secs));
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;

    use super::*;

    async fn body_of(error: ApiError) -> (StatusCode, Option<String>, serde_json::Value) {
        let response = error.into_response();
        let status = response.status();
        let retry = response
            .headers()
            .get(header::RETRY_AFTER)
            .map(|v| v.to_str().unwrap().to_owned());
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, retry, serde_json::from_slice(&bytes).unwrap())
    }

    #[test]
    fn not_found_maps_to_404_and_a_stable_code() {
        assert_eq!(ApiError::NotFound.status(), StatusCode::NOT_FOUND);
        assert_eq!(ApiError::NotFound.code().as_str(), "not_found");
    }

    #[test]
    fn serde_names_match_as_str() {
        for code in [
            ErrorCode::NotFound,
            ErrorCode::Unauthenticated,
            ErrorCode::TokenExpired,
            ErrorCode::InvalidCredentials,
            ErrorCode::PasswordChangeRequired,
            ErrorCode::Forbidden,
            ErrorCode::Busy,
            ErrorCode::RateLimited,
            ErrorCode::CsrfRejected,
            ErrorCode::TooLarge,
            ErrorCode::Timeout,
            ErrorCode::ValidationFailed,
            ErrorCode::SetupInvalidToken,
            ErrorCode::SetupAlreadyDone,
            ErrorCode::InviteInvalid,
            ErrorCode::RegistrationClosed,
            ErrorCode::EmailTaken,
            ErrorCode::UsernameTaken,
            ErrorCode::LastAdmin,
            ErrorCode::CannotDisableSelf,
            ErrorCode::InvalidGrant,
            ErrorCode::InvalidClient,
            ErrorCode::UnsupportedGrantType,
            ErrorCode::DeviceRevoked,
            ErrorCode::GamesSgdbUnknown,
            ErrorCode::GamesOffsetOutOfRange,
            ErrorCode::SgdbDisabled,
            ErrorCode::SgdbBusy,
            ErrorCode::SgdbUpstreamFailed,
            ErrorCode::Internal,
        ] {
            assert_eq!(
                serde_json::to_value(code).unwrap(),
                serde_json::Value::from(code.as_str())
            );
        }
    }

    #[test]
    fn the_m6_errors_have_their_documented_status_and_code() {
        for (error, status, code) in [
            (
                ApiError::TokenExpired,
                StatusCode::UNAUTHORIZED,
                "auth.token_expired",
            ),
            (
                ApiError::InvalidCode,
                StatusCode::BAD_REQUEST,
                "oauth.invalid_grant",
            ),
            (
                ApiError::InvalidRefreshToken,
                StatusCode::UNAUTHORIZED,
                "oauth.invalid_grant",
            ),
            (
                ApiError::InvalidClient,
                StatusCode::UNAUTHORIZED,
                "oauth.invalid_client",
            ),
            (
                ApiError::UnsupportedGrantType,
                StatusCode::BAD_REQUEST,
                "oauth.unsupported_grant_type",
            ),
            (
                ApiError::DeviceRevoked,
                StatusCode::CONFLICT,
                "devices.revoked",
            ),
            (
                ApiError::SgdbDisabled,
                StatusCode::NOT_FOUND,
                "sgdb.disabled",
            ),
            (
                ApiError::SgdbBusy {
                    retry_after_secs: 3,
                },
                StatusCode::SERVICE_UNAVAILABLE,
                "sgdb.busy",
            ),
            (
                ApiError::SgdbUpstreamFailed,
                StatusCode::BAD_GATEWAY,
                "sgdb.upstream_failed",
            ),
        ] {
            assert_eq!(
                (error.status(), error.code().as_str()),
                (status, code),
                "{error}"
            );
        }
    }

    #[tokio::test]
    async fn validation_errors_carry_field_codes() {
        let mut fields = FieldErrors::new();
        fields.insert("password", FieldError::PasswordTooShort);
        fields.insert("email", FieldError::EmailInvalid);
        let (status, retry, json) = body_of(ApiError::Validation(fields)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(retry, None);
        assert_eq!(json["code"], "validation.failed");
        assert_eq!(
            json["details"],
            serde_json::json!({
                "email": "validation.email_invalid",
                "password": "validation.password_too_short",
            })
        );
    }

    #[tokio::test]
    async fn internal_errors_hide_their_cause() {
        let (status, _, json) = body_of(ApiError::internal(anyhow::anyhow!(
            "db password is hunter2"
        )))
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(json["code"], "internal");
        assert_eq!(json["message"], "internal server error");
        assert!(!json.to_string().contains("hunter2"));
        assert!(json.get("details").is_none());
    }

    #[tokio::test]
    async fn busy_and_rate_limited_send_retry_after() {
        let (status, retry, json) = body_of(ApiError::Busy).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(retry.as_deref(), Some("1"));
        assert_eq!(json["code"], "auth.busy");

        let (_, retry, json) = body_of(ApiError::RateLimited {
            retry_after_secs: 30,
        })
        .await;
        assert_eq!(retry.as_deref(), Some("30"));
        assert_eq!(json["code"], "rate_limited");
    }
}
