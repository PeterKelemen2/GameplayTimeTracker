//! The JSON request and response bodies of the API. Field names are snake_case. Timestamps are RFC 3339 strings.
//!
//! Every type here derives `specta::Type`; `crate::bindings` exports them to `apps/cloud-web/src/api/bindings.ts`.

use serde::{Deserialize, Serialize};
use specta::Type;
use time::OffsetDateTime;
use uuid::Uuid;

/// The caller's own account: the login response and `GET /api/v1/me` ([ADR 0038]).
///
/// [ADR 0038]: ../../../../docs/decisions/0038-web-sessions-csrf-and-permission-checks.md
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub username: String,
    pub display_name: Option<String>,
    /// Role names, sorted.
    pub roles: Vec<String>,
    /// Permission names from every role, sorted, without duplicates.
    pub permissions: Vec<String>,
    pub must_change_password: bool,
    #[serde(with = "time::serde::rfc3339")]
    #[specta(type = String)]
    pub created_at: OffsetDateTime,
}

/// One web session of the caller: `GET /api/v1/me/sessions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct SessionInfo {
    pub id: Uuid,
    /// The session of this request.
    pub current: bool,
    #[serde(with = "time::serde::rfc3339")]
    #[specta(type = String)]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[specta(type = Option<String>)]
    pub last_used_at: Option<OffsetDateTime>,
    pub last_ip: Option<String>,
    pub user_agent: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    #[specta(type = String)]
    pub expires_at: OffsetDateTime,
}

/// `POST /api/v1/setup`: the first admin, with the token from the server log.
#[derive(Debug, Clone, Deserialize, Type)]
pub struct SetupRequest {
    pub token: String,
    pub email: String,
    pub username: String,
    pub password: String,
}

/// `POST /api/v1/auth/login`.
#[derive(Debug, Clone, Deserialize, Type)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

/// `PATCH /api/v1/me`. `null`, a missing field or a blank string clears the display name.
#[derive(Debug, Clone, Deserialize, Type)]
pub struct UpdateMeRequest {
    #[serde(default)]
    pub display_name: Option<String>,
}

/// `POST /api/v1/me/password`.
#[derive(Debug, Clone, Deserialize, Type)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}
