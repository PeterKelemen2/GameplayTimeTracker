//! The admin API under `/api/v1/admin` ([ADR 0037]): users, roles, invites and the registration mode.
//!
//! Every route needs `users.manage` (the registration setting: `server.settings`); without it `403 auth.forbidden`,
//! without a session `401 auth.unauthenticated`. Each change writes exactly one `audit_log` row in the transaction that
//! makes it: the actor, the action, the target, details without secrets, and the client IP. A request that changes
//! nothing (the same value again) writes no row.
//!
//! The last-admin guard: every change that can take the `admin` role or the active flag from a user first takes the
//! advisory lock [`users::ADMIN_GUARD_LOCK_KEY`], then counts the other active admins. Two admins who demote or disable
//! each other at once are serialized, and the second gets `409 users.last_admin`.
//!
//! [ADR 0037]: ../../../../docs/decisions/0037-accounts-passwords-bootstrap-registration-invites.md

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde_json::{Map, Value, json};
use time::Duration;
use uuid::Uuid;

use crate::{
    AppState,
    api::{
        ApiJson,
        types::{
            AdminUser, CreateInviteRequest, CreateUserRequest, CreatedInvite, InviteInfo,
            PasswordResetRequest, RegistrationSettings, RoleInfo, SetRolesRequest,
            UpdateUserRequest,
        },
    },
    audit,
    auth::{
        RequirePermission, ServerSettings, UsersManage, password::check_policy, session, validate,
    },
    devices,
    error::{ApiError, FieldError, FieldErrors},
    invites,
    request_context::RequestContext,
    settings,
    users::{self, NewUser},
};

/// The role that the last-admin guard protects.
const ADMIN_ROLE: &str = "admin";

type Admin = RequirePermission<UsersManage>;

/// A user or invite ID from the path. One that does not parse names nothing: `404`.
fn parse_id(id: &str) -> Result<Uuid, ApiError> {
    Uuid::try_parse(id).map_err(|_| ApiError::NotFound)
}

/// Writes the audit entry of an admin action.
async fn record(
    conn: &mut sqlx::PgConnection,
    admin: &Admin,
    context: RequestContext,
    action: &str,
    target: Option<(&str, Uuid)>,
    details: Value,
) -> Result<(), sqlx::Error> {
    audit::record(
        conn,
        audit::Entry {
            actor_user_id: Some(admin.user.id),
            action,
            target,
            details: Some(details),
            ip: context.client_ip,
        },
    )
    .await
}

/// `GET /api/v1/admin/users`: every user, oldest first.
pub async fn list_users(
    State(state): State<AppState>,
    _admin: Admin,
) -> Result<Json<Vec<AdminUser>>, ApiError> {
    let mut conn = state.db().acquire().await?;
    Ok(Json(users::list_for_admin(&mut conn).await?))
}

/// `POST /api/v1/admin/users {email, username, password, role}` → `201` with the user. The user must change the
/// password at the first login. Audit `user.create`.
pub async fn create_user(
    State(state): State<AppState>,
    context: RequestContext,
    admin: Admin,
    ApiJson(body): ApiJson<CreateUserRequest>,
) -> Result<(StatusCode, Json<AdminUser>), ApiError> {
    let mut errors = FieldErrors::new();
    let email = validate::email(&body.email)
        .map_err(|e| errors.insert("email", e))
        .ok();
    let username = validate::username(&body.username)
        .map_err(|e| errors.insert("username", e))
        .ok();
    if let Err(error) = check_policy(&body.password) {
        errors.insert("password", error);
    }
    let role_id = users::role_ids(
        &mut *state.db().acquire().await?,
        std::slice::from_ref(&body.role),
    )
    .await?
    .pop()
    .flatten();
    if role_id.is_none() {
        errors.insert("role", FieldError::RoleUnknown);
    }
    let (Some(email), Some(username), Some(role_id), true) =
        (email, username, role_id, errors.is_empty())
    else {
        return Err(ApiError::Validation(errors));
    };

    // No pooled connection is held while the password is hashed.
    let password_hash = state.hasher().hash(&body.password).await?;

    let mut tx = state.db().begin().await?;
    let id = users::insert(
        &mut tx,
        &NewUser {
            email: &email,
            username: &username,
            password_hash: &password_hash,
            display_name: None,
            must_change_password: true,
            role_id,
        },
    )
    .await?;
    record(
        &mut tx,
        &admin,
        context,
        "user.create",
        Some(("user", id)),
        json!({ "email": email, "username": username, "role": body.role }),
    )
    .await?;
    let user = users::load_for_admin(&mut tx, id, false)
        .await?
        .ok_or_else(|| ApiError::internal(anyhow::anyhow!("the new user vanished")))?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(user)))
}

/// `PATCH /api/v1/admin/users/{id} {is_active?, display_name?}` → the user.
///
/// Disabling revokes every session of the user in the same transaction; the auth extractor also refuses a disabled
/// user at once. `409 users.cannot_disable_self`, `409 users.last_admin`. Audit `user.disable`, `user.enable`, or
/// `user.update` when only the display name changes; one entry with every changed field.
pub async fn update_user(
    State(state): State<AppState>,
    context: RequestContext,
    admin: Admin,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<UpdateUserRequest>,
) -> Result<Json<AdminUser>, ApiError> {
    let id = parse_id(&id)?;
    let disable = body.is_active == Some(false);
    if disable && id == admin.user.id {
        return Err(ApiError::CannotDisableSelf);
    }
    let display_name = body
        .display_name
        .map(|name| validate::display_name(name.as_deref()))
        .transpose()
        .map_err(|error| ApiError::field("display_name", error))?;

    let mut tx = state.db().begin().await?;
    if disable {
        users::lock_admin_guard(&mut tx).await?;
    }
    let before = users::load_for_admin(&mut tx, id, true)
        .await?
        .ok_or(ApiError::NotFound)?;

    let mut details = Map::new();
    let disabling = disable && before.is_active;
    let enabling = body.is_active == Some(true) && !before.is_active;
    if disabling
        && before.roles.iter().any(|role| role == ADMIN_ROLE)
        && users::other_active_admins(&mut tx, id).await? == 0
    {
        return Err(ApiError::LastAdmin);
    }
    if disabling || enabling {
        users::set_active(&mut tx, id, enabling).await?;
        details.insert(
            "is_active".into(),
            json!({ "before": before.is_active, "after": enabling }),
        );
    }
    if disabling {
        let revoked = session::revoke_all(&mut tx, id).await?;
        details.insert("revoked_sessions".into(), json!(revoked));
        let revoked = devices::revoke_all(&mut tx, id).await?;
        details.insert("revoked_devices".into(), json!(revoked));
    }
    if let Some(display_name) = display_name
        && display_name != before.display_name
    {
        users::set_display_name(&mut tx, id, display_name.as_deref()).await?;
        details.insert(
            "display_name".into(),
            json!({ "before": before.display_name, "after": display_name }),
        );
    }
    if !details.is_empty() {
        let action = if disabling {
            "user.disable"
        } else if enabling {
            "user.enable"
        } else {
            "user.update"
        };
        record(
            &mut tx,
            &admin,
            context,
            action,
            Some(("user", id)),
            Value::Object(details),
        )
        .await?;
    }
    let after = users::load_for_admin(&mut tx, id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    tx.commit().await?;
    Ok(Json(after))
}

/// `PUT /api/v1/admin/users/{id}/roles {roles}` → the user. The list replaces the user's roles. An unknown name:
/// `422` (`roles: validation.role_unknown`). Taking `admin` from the last active admin: `409 users.last_admin`.
/// Audit `role.set` with the roles before and after.
pub async fn set_roles(
    State(state): State<AppState>,
    context: RequestContext,
    admin: Admin,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<SetRolesRequest>,
) -> Result<Json<AdminUser>, ApiError> {
    let id = parse_id(&id)?;
    let mut names = body.roles;
    names.sort();
    names.dedup();

    let mut tx = state.db().begin().await?;
    let Some(role_ids) = users::role_ids(&mut tx, &names)
        .await?
        .into_iter()
        .collect::<Option<Vec<Uuid>>>()
    else {
        return Err(ApiError::field("roles", FieldError::RoleUnknown));
    };
    users::lock_admin_guard(&mut tx).await?;
    let before = users::load_for_admin(&mut tx, id, true)
        .await?
        .ok_or(ApiError::NotFound)?;
    if before.roles == names {
        tx.commit().await?;
        return Ok(Json(before));
    }
    let is_admin = |roles: &[String]| roles.iter().any(|role| role == ADMIN_ROLE);
    if before.is_active
        && is_admin(&before.roles)
        && !is_admin(&names)
        && users::other_active_admins(&mut tx, id).await? == 0
    {
        return Err(ApiError::LastAdmin);
    }
    users::set_roles(&mut tx, id, &role_ids).await?;
    record(
        &mut tx,
        &admin,
        context,
        "role.set",
        Some(("user", id)),
        json!({ "before": before.roles, "after": names }),
    )
    .await?;
    let after = users::load_for_admin(&mut tx, id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    tx.commit().await?;
    Ok(Json(after))
}

/// `POST /api/v1/admin/users/{id}/password-reset {temporary_password}` → `204`. Sets the password and
/// `must_change_password`, and revokes every session of the user. Audit `user.password_reset` (never the password).
pub async fn reset_password(
    State(state): State<AppState>,
    context: RequestContext,
    admin: Admin,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<PasswordResetRequest>,
) -> Result<StatusCode, ApiError> {
    let id = parse_id(&id)?;
    check_policy(&body.temporary_password)
        .map_err(|error| ApiError::field("temporary_password", error))?;
    // An unknown user costs no hash.
    if users::load_for_admin(&mut *state.db().acquire().await?, id, false)
        .await?
        .is_none()
    {
        return Err(ApiError::NotFound);
    }
    let password_hash = state.hasher().hash(&body.temporary_password).await?;

    let mut tx = state.db().begin().await?;
    if users::load_for_admin(&mut tx, id, true).await?.is_none() {
        return Err(ApiError::NotFound);
    }
    users::set_password(&mut tx, id, &password_hash, true).await?;
    let revoked = session::revoke_all(&mut tx, id).await?;
    let revoked_devices = devices::revoke_all(&mut tx, id).await?;
    record(
        &mut tx,
        &admin,
        context,
        "user.password_reset",
        Some(("user", id)),
        json!({ "revoked_sessions": revoked, "revoked_devices": revoked_devices }),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/v1/admin/roles`: every role with its permissions.
pub async fn list_roles(
    State(state): State<AppState>,
    _admin: Admin,
) -> Result<Json<Vec<RoleInfo>>, ApiError> {
    let mut conn = state.db().acquire().await?;
    Ok(Json(users::roles(&mut conn).await?))
}

/// `GET /api/v1/admin/invites`: every invite, newest first, without tokens.
pub async fn list_invites(
    State(state): State<AppState>,
    _admin: Admin,
) -> Result<Json<Vec<InviteInfo>>, ApiError> {
    let mut conn = state.db().acquire().await?;
    Ok(Json(invites::list(&mut conn).await?))
}

/// `POST /api/v1/admin/invites {role, expires_in_hours?}` → `201 {id, token, path, expires_at}`. The only answer with
/// the token. `expires_in_hours` outside 1 to 720: `422` (`validation.out_of_range`). Audit `invite.create` (never
/// the token).
pub async fn create_invite(
    State(state): State<AppState>,
    context: RequestContext,
    admin: Admin,
    ApiJson(body): ApiJson<CreateInviteRequest>,
) -> Result<(StatusCode, Json<CreatedInvite>), ApiError> {
    let mut errors = FieldErrors::new();
    let hours = body
        .expires_in_hours
        .unwrap_or(invites::DEFAULT_LIFETIME_HOURS);
    if !(invites::MIN_LIFETIME_HOURS..=invites::MAX_LIFETIME_HOURS).contains(&hours) {
        errors.insert("expires_in_hours", FieldError::OutOfRange);
    }
    let mut tx = state.db().begin().await?;
    let role_id = users::role_ids(&mut tx, std::slice::from_ref(&body.role))
        .await?
        .pop()
        .flatten();
    if role_id.is_none() {
        errors.insert("role", FieldError::RoleUnknown);
    }
    let (Some(role_id), true) = (role_id, errors.is_empty()) else {
        return Err(ApiError::Validation(errors));
    };

    let created = invites::create(
        &mut tx,
        admin.user.id,
        role_id,
        Duration::hours(i64::from(hours)),
    )
    .await?;
    record(
        &mut tx,
        &admin,
        context,
        "invite.create",
        Some(("invite", created.id)),
        json!({
            "role": body.role,
            "expires_in_hours": hours,
        }),
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(CreatedInvite {
            id: created.id,
            path: format!("/invite?token={}", created.token),
            token: created.token,
            expires_at: created.expires_at,
        }),
    ))
}

/// `DELETE /api/v1/admin/invites/{id}` → `204`. Only an unused invite; a used or unknown one is `404`. Audit
/// `invite.revoke`.
pub async fn revoke_invite(
    State(state): State<AppState>,
    context: RequestContext,
    admin: Admin,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = parse_id(&id)?;
    let mut tx = state.db().begin().await?;
    let role = invites::revoke(&mut tx, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    record(
        &mut tx,
        &admin,
        context,
        "invite.revoke",
        Some(("invite", id)),
        json!({ "role": role }),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/v1/admin/settings/registration` → `{mode}`. Needs `server.settings`.
pub async fn get_registration(
    State(state): State<AppState>,
    _admin: RequirePermission<ServerSettings>,
) -> Result<Json<RegistrationSettings>, ApiError> {
    let mut conn = state.db().acquire().await?;
    Ok(Json(RegistrationSettings {
        mode: settings::registration_mode(&mut conn).await?,
    }))
}

/// `PUT /api/v1/admin/settings/registration {mode}` → `{mode}`. Needs `server.settings`. Audit
/// `settings.registration_mode` with the mode before and after.
pub async fn set_registration(
    State(state): State<AppState>,
    context: RequestContext,
    admin: RequirePermission<ServerSettings>,
    ApiJson(body): ApiJson<RegistrationSettings>,
) -> Result<Json<RegistrationSettings>, ApiError> {
    let mut tx = state.db().begin().await?;
    let before = settings::set_registration_mode(&mut tx, body.mode).await?;
    if before != body.mode {
        audit::record(
            &mut tx,
            audit::Entry {
                actor_user_id: Some(admin.user.id),
                action: "settings.registration_mode",
                target: None,
                details: Some(json!({ "before": before.as_str(), "after": body.mode.as_str() })),
                ip: context.client_ip,
            },
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Json(body))
}
