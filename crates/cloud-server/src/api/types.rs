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

/// `POST /api/v1/auth/register` ([ADR 0037]). `invite_token` is required in `invite` mode; in `open` mode a given
/// token is still used, and its role applies. An empty string counts as no token.
///
/// [ADR 0037]: ../../../../docs/decisions/0037-accounts-passwords-bootstrap-registration-invites.md
#[derive(Debug, Clone, Deserialize, Type)]
pub struct RegisterRequest {
    pub email: String,
    pub username: String,
    pub password: String,
    #[serde(default)]
    #[specta(optional)]
    pub invite_token: Option<String>,
}

/// A user as the admin pages show it: `GET /api/v1/admin/users` and the answers of the user changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct AdminUser {
    pub id: Uuid,
    pub email: String,
    pub username: String,
    pub display_name: Option<String>,
    /// Role names, sorted.
    pub roles: Vec<String>,
    pub is_active: bool,
    pub must_change_password: bool,
    #[serde(with = "time::serde::rfc3339")]
    #[specta(type = String)]
    pub created_at: OffsetDateTime,
}

/// `POST /api/v1/admin/users`. The user must change the password at the first login.
#[derive(Debug, Clone, Deserialize, Type)]
pub struct CreateUserRequest {
    pub email: String,
    pub username: String,
    pub password: String,
    /// A role name: `user` or `admin`.
    pub role: String,
}

/// `PATCH /api/v1/admin/users/{id}`. A missing field stays as it is. `display_name`: `null` or a blank string clears
/// it.
#[derive(Debug, Clone, Default, Deserialize, Type)]
pub struct UpdateUserRequest {
    #[serde(default)]
    #[specta(optional)]
    pub is_active: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    #[specta(optional, type = Option<String>)]
    pub display_name: Option<Option<String>>,
}

/// Tells a missing field (`None`, through `#[serde(default)]`) from a `null` one (`Some(None)`).
fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// `PUT /api/v1/admin/users/{id}/roles`: the user's whole set of roles, by name.
#[derive(Debug, Clone, Deserialize, Type)]
pub struct SetRolesRequest {
    pub roles: Vec<String>,
}

/// `POST /api/v1/admin/users/{id}/password-reset`. The user must change it at the next login.
#[derive(Debug, Clone, Deserialize, Type)]
pub struct PasswordResetRequest {
    pub temporary_password: String,
}

/// A role and its permissions: `GET /api/v1/admin/roles`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct RoleInfo {
    pub name: String,
    pub description: Option<String>,
    /// Permission names, sorted.
    pub permissions: Vec<String>,
}

/// Where an invite stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum InviteStatus {
    /// Unused and not expired: it still works.
    Active,
    Used,
    /// Unused, and past `expires_at`.
    Expired,
}

/// A user named in an invite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct UserRef {
    pub id: Uuid,
    pub username: String,
}

/// An invite, never with its token: `GET /api/v1/admin/invites`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct InviteInfo {
    pub id: Uuid,
    /// The role the new user gets.
    pub role: String,
    pub status: InviteStatus,
    pub created_by: UserRef,
    #[serde(with = "time::serde::rfc3339")]
    #[specta(type = String)]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    #[specta(type = String)]
    pub expires_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[specta(type = Option<String>)]
    pub used_at: Option<OffsetDateTime>,
    /// `null` while unused, or when the user who used it was deleted.
    pub used_by: Option<UserRef>,
}

/// `POST /api/v1/admin/invites`. `expires_in_hours`: 1 to 720, default 168 (7 days).
#[derive(Debug, Clone, Deserialize, Type)]
pub struct CreateInviteRequest {
    /// A role name: `user` or `admin`.
    pub role: String,
    #[serde(default)]
    #[specta(optional)]
    pub expires_in_hours: Option<u32>,
}

/// The answer to `POST /api/v1/admin/invites`. The only time the token is shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct CreatedInvite {
    pub id: Uuid,
    pub token: String,
    /// `/invite?token=<token>`: the web UI's invite page. Put the server's address in front.
    pub path: String,
    #[serde(with = "time::serde::rfc3339")]
    #[specta(type = String)]
    pub expires_at: OffsetDateTime,
}

/// `GET|PUT /api/v1/admin/settings/registration`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct RegistrationSettings {
    pub mode: protocol::RegistrationMode,
}
