//! The caller's own account: `/api/v1/me`, its password and its sessions.

use axum::{
    Json,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use uuid::Uuid;

use crate::{
    AppState,
    api::{
        ApiJson,
        types::{ChangePasswordRequest, SessionInfo, UpdateMeRequest, User},
    },
    auth::{
        AuthAnyAllowingPasswordChange, AuthUser, AuthUserAllowingPasswordChange,
        limits::{self, LoginOutcome},
        password::{PASSWORD_MAX_BYTES, check_policy},
        session, validate,
    },
    devices,
    error::{ApiError, FieldError, FieldErrors},
    request_context::RequestContext,
    users,
};

/// `GET /api/v1/me`, with the cookie or a bearer token ([ADR 0043]). With the cookie it also answers while the password
/// must be changed, so the UI knows to show the change form; a bearer token is refused then.
///
/// [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
pub async fn get(
    AuthAnyAllowingPasswordChange(caller): AuthAnyAllowingPasswordChange,
) -> Json<User> {
    Json(caller.into_user())
}

/// `PATCH /api/v1/me {display_name}` → the updated user object.
pub async fn update(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiJson(body): ApiJson<UpdateMeRequest>,
) -> Result<Json<User>, ApiError> {
    let display_name = validate::display_name(body.display_name.as_deref())
        .map_err(|error| ApiError::field("display_name", error))?;
    let mut conn = state.db().acquire().await?;
    users::set_display_name(&mut conn, user.user.id, display_name.as_deref()).await?;
    let updated = users::load(&mut conn, user.user.id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    Ok(Json(updated))
}

/// `POST /api/v1/me/password {current_password, new_password}` → `204`.
///
/// Needs the current password, also when `must_change_password` is set (then it is the temporary one). The new one
/// must differ from it. Clears the flag, and revokes every other session of the user (the current one stays) and every
/// paired device ([ADR 0043]): a stolen password could have paired one.
///
/// A guess at `current_password` is a login attempt for the rate limits ([ADR 0042]): the login limits of the
/// user's email and the client IP run before the hash is verified, and a wrong password counts as a failed login. So
/// a stolen session cookie cannot guess the password faster than the login form can.
///
/// [ADR 0042]: ../../../../docs/decisions/0042-m5-security-review-decisions.md
/// [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
pub async fn change_password(
    State(state): State<AppState>,
    context: RequestContext,
    AuthUserAllowingPasswordChange(user): AuthUserAllowingPasswordChange,
    ApiJson(body): ApiJson<ChangePasswordRequest>,
) -> Result<StatusCode, ApiError> {
    if let Err(error) = check_policy(&body.new_password) {
        return Err(ApiError::field("new_password", error));
    }
    if body.current_password.is_empty() {
        return Err(ApiError::field("current_password", FieldError::Required));
    }
    if body.new_password == body.current_password {
        return Err(ApiError::field(
            "new_password",
            FieldError::PasswordUnchanged,
        ));
    }
    let wrong_current = || {
        ApiError::Validation(FieldErrors::from([(
            "current_password",
            FieldError::CurrentPasswordWrong,
        )]))
    };

    // The login limits, before any hashing.
    let email = &user.user.email;
    limits::before_login(&state, &context, email).await?;
    let result = verify_current(&state, user.user.id, &body.current_password).await;
    let outcome = match &result {
        Ok(true) => LoginOutcome::Succeeded,
        Ok(false) => LoginOutcome::Failed,
        Err(_) => LoginOutcome::NotChecked,
    };
    limits::after_login(&state, &context, email, outcome);
    if !result? {
        return Err(wrong_current());
    }

    let new_hash = state.hasher().hash(&body.new_password).await?;

    let mut tx = state.db().begin().await?;
    users::set_password(&mut tx, user.user.id, &new_hash, false).await?;
    session::revoke_others(&mut tx, user.user.id, user.session_id).await?;
    devices::revoke_all(&mut tx, user.user.id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `true` when `password` is the user's password. Never hashes more than the policy allows.
async fn verify_current(state: &AppState, user_id: Uuid, password: &str) -> Result<bool, ApiError> {
    if password.len() > PASSWORD_MAX_BYTES {
        return Ok(false);
    }
    // No pooled connection is held while the password is hashed.
    let stored = users::password_hash(&mut *state.db().acquire().await?, user_id)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    // Each hash takes its own slot, so a busy server answers `auth.busy` before anything changes.
    Ok(state.hasher().verify(password, &stored).await?.matches)
}

/// `GET /api/v1/me/sessions`: the caller's web sessions that still work.
pub async fn sessions(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
) -> Result<Json<Vec<SessionInfo>>, ApiError> {
    Ok(Json(
        session::list(state.db(), user.user.id, user.session_id).await?,
    ))
}

/// `DELETE /api/v1/me/sessions/{id}` → `204`. Only the caller's own sessions; any other ID is `404`. Revoking the
/// current session also clears its cookie.
pub async fn revoke_session(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let id = Uuid::try_parse(&id).map_err(|_| ApiError::NotFound)?;
    let mut conn = state.db().acquire().await?;
    if !session::revoke_own(&mut conn, user.user.id, id).await? {
        return Err(ApiError::NotFound);
    }
    if id == user.session_id {
        Ok((
            StatusCode::NO_CONTENT,
            [(header::SET_COOKIE, session::clear_cookie(user.tls))],
        )
            .into_response())
    } else {
        Ok(StatusCode::NO_CONTENT.into_response())
    }
}
