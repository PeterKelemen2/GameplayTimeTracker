//! `POST /api/v1/setup`: the first admin, with a setup token from the server log ([ADR 0037]).
//!
//! [ADR 0037]: ../../../../docs/decisions/0037-accounts-passwords-bootstrap-registration-invites.md

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};

use crate::{
    AppState,
    api::{ApiJson, types::SetupRequest},
    auth::{limits, password::check_policy, session, validate},
    bootstrap::{self, Setup},
    error::{ApiError, FieldError, FieldErrors},
    request_context::RequestContext,
    users,
};

/// `POST /api/v1/setup {token, email, username, password}` → `201` with the user object and the session cookie.
///
/// 1. The input is validated (`422 validation.failed`).
/// 2. If a user exists: `409 setup.already_done`, before any hashing.
/// 3. The password is hashed (`429 auth.busy` when no slot is free).
/// 4. The setup transaction ([`bootstrap::complete_setup`]): `409 setup.already_done` or `403 setup.invalid_token`.
pub async fn setup(
    State(state): State<AppState>,
    context: RequestContext,
    headers: HeaderMap,
    ApiJson(body): ApiJson<SetupRequest>,
) -> Result<Response, ApiError> {
    // The rate limit (ADR 0039), before anything else.
    limits::before_account_creation(&state, &context).await?;

    let mut errors = FieldErrors::new();
    if body.token.is_empty() {
        errors.insert("token", FieldError::Required);
    }
    let email = validate::email(&body.email)
        .map_err(|e| errors.insert("email", e))
        .ok();
    let username = validate::username(&body.username)
        .map_err(|e| errors.insert("username", e))
        .ok();
    if let Err(error) = check_policy(&body.password) {
        errors.insert("password", error);
    }
    let (Some(email), Some(username), true) = (email, username, errors.is_empty()) else {
        return Err(ApiError::Validation(errors));
    };

    // A cheap check first, so a late request costs no hash. The transaction checks again.
    if !users::none_exist(&mut *state.db().acquire().await?).await? {
        return Err(ApiError::SetupAlreadyDone);
    }
    // No pooled connection is held while the password is hashed.
    let password_hash = state.hasher().hash(&body.password).await?;

    let mut conn = state.db().acquire().await?;

    let user_agent = session::user_agent(&headers);
    let (user_id, token, expires_at) = bootstrap::complete_setup(
        &mut conn,
        &Setup {
            token: &body.token,
            email: &email,
            username: &username,
            password_hash: &password_hash,
            ip: context.client_ip,
            user_agent: user_agent.as_deref(),
        },
    )
    .await?;
    tracing::info!(%user_id, "created the first admin with a setup token");

    let user = users::load(&mut conn, user_id)
        .await?
        .ok_or_else(|| ApiError::internal(anyhow::anyhow!("the new admin vanished")))?;
    let cookie = session::cookie_until(context.tls, &token, expires_at);
    Ok((
        StatusCode::CREATED,
        [(header::SET_COOKIE, cookie)],
        Json(user),
    )
        .into_response())
}
