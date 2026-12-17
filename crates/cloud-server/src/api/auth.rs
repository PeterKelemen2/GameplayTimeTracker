//! `POST /api/v1/auth/login` and `POST /api/v1/auth/logout`.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use uuid::Uuid;

use crate::{
    AppState,
    api::{ApiJson, types::LoginRequest},
    auth::{
        AuthUserAllowingPasswordChange,
        limits::{self, LoginOutcome},
        password::{HashError, PASSWORD_MAX_BYTES},
        session, validate,
    },
    error::ApiError,
    request_context::RequestContext,
    users,
};

/// `POST /api/v1/auth/login {email, password}` → `200` with the user object and the session cookie.
///
/// Every failure is `401 auth.invalid_credentials` with the same body ([ADR 0037]):
/// - an unknown email is verified against the dummy hash, so it costs the same time;
/// - a disabled user's real hash is verified, then the same failure is returned.
///
/// [ADR 0037]: ../../../../docs/decisions/0037-accounts-passwords-bootstrap-registration-invites.md
pub async fn login(
    State(state): State<AppState>,
    context: RequestContext,
    headers: HeaderMap,
    ApiJson(body): ApiJson<LoginRequest>,
) -> Result<Response, ApiError> {
    let email = validate::normalize_email(&body.email);

    // The rate limits (ADR 0039), before any hashing.
    limits::before_login(&state, &context, &email).await?;

    let result = check_credentials(&state, &email, &body.password).await;
    let outcome = match &result {
        Ok(_) => LoginOutcome::Succeeded,
        Err(ApiError::InvalidCredentials) => LoginOutcome::Failed,
        Err(_) => LoginOutcome::NotChecked,
    };
    limits::after_login(&state, &context, &email, outcome);
    let user_id = result?;

    let mut conn = state.db().acquire().await?;
    let user_agent = session::user_agent(&headers);
    let (token, expires_at) =
        session::create(&mut conn, user_id, context.client_ip, user_agent.as_deref()).await?;
    let user = users::load(&mut conn, user_id)
        .await?
        .ok_or_else(|| ApiError::internal(anyhow::anyhow!("the user vanished during login")))?;

    let cookie = session::cookie_until(context.tls, &token, expires_at);
    Ok(([(header::SET_COOKIE, cookie)], Json(user)).into_response())
}

/// The ID of the active user with this email and password, or `auth.invalid_credentials`.
async fn check_credentials(
    state: &AppState,
    email: &str,
    password: &str,
) -> Result<Uuid, ApiError> {
    // Never hash more than the policy allows. The length says nothing about the account.
    if password.len() > PASSWORD_MAX_BYTES {
        return Err(ApiError::InvalidCredentials);
    }
    let hasher = state.hasher();
    let Some(candidate) = users::find_for_login(state.db(), email).await? else {
        hasher.verify_dummy(password).await?;
        return Err(ApiError::InvalidCredentials);
    };

    let verified = hasher.verify(password, &candidate.password_hash).await?;
    if !verified.matches || !candidate.is_active {
        return Err(ApiError::InvalidCredentials);
    }

    if verified.needs_rehash {
        // An optimization: a busy server skips it, and the next login tries again.
        match hasher.hash(password).await {
            Ok(new_hash) => {
                users::upgrade_password_hash(
                    state.db(),
                    candidate.id,
                    &candidate.password_hash,
                    &new_hash,
                )
                .await?;
            }
            Err(HashError::Busy) => {}
            Err(HashError::Internal(error)) => {
                tracing::warn!(
                    error = format!("{error:#}"),
                    "cannot upgrade a password hash"
                );
            }
        }
    }
    Ok(candidate.id)
}

/// `POST /api/v1/auth/logout` → `204`. Revokes the current session and clears the cookie.
pub async fn logout(
    State(state): State<AppState>,
    AuthUserAllowingPasswordChange(user): AuthUserAllowingPasswordChange,
) -> Result<Response, ApiError> {
    let mut conn = state.db().acquire().await?;
    session::revoke_own(&mut conn, user.user.id, user.session_id).await?;
    Ok((
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, session::clear_cookie(user.tls))],
    )
        .into_response())
}
