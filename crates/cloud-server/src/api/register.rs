//! `POST /api/v1/auth/register`: self-registration in `invite` and `open` mode ([ADR 0037]).
//!
//! [ADR 0037]: ../../../../docs/decisions/0037-accounts-passwords-bootstrap-registration-invites.md

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use protocol::RegistrationMode;
use serde_json::json;

use crate::{
    AppState,
    api::{ApiJson, types::RegisterRequest},
    audit,
    auth::{limits, password::check_policy, session, validate},
    db::USER_ROLE_ID,
    error::{ApiError, FieldError, FieldErrors},
    invites,
    request_context::RequestContext,
    settings,
    users::{self, NewUser},
};

/// `POST /api/v1/auth/register {email, username, password, invite_token?}` → `201` with the user object and the
/// session cookie.
///
/// 1. The rate limit (`429 rate_limited`).
/// 2. The mode: `closed` → `403 registration.closed`.
/// 3. The input (`422 validation.failed`); in `invite` mode `invite_token` is required.
/// 4. A given token must name a usable invite (`403 invite.invalid`), checked once cheaply before hashing.
/// 5. The password is hashed (`429 auth.busy`).
/// 6. One transaction: the invite is consumed (`403 invite.invalid` when another request was first), the user is
///    inserted with the invite's role or `user` (`409 users.email_taken`, `409 users.username_taken`), the invite
///    records its user, the audit entry `user.register` and a web session are written.
pub async fn register(
    State(state): State<AppState>,
    context: RequestContext,
    headers: HeaderMap,
    ApiJson(body): ApiJson<RegisterRequest>,
) -> Result<Response, ApiError> {
    limits::before_account_creation(&state, &context).await?;

    let mode = settings::registration_mode(&mut *state.db().acquire().await?).await?;
    if mode == RegistrationMode::Closed {
        return Err(ApiError::RegistrationClosed);
    }
    let token = body
        .invite_token
        .as_deref()
        .filter(|token| !token.is_empty());

    let mut errors = FieldErrors::new();
    if mode == RegistrationMode::Invite && token.is_none() {
        errors.insert("invite_token", FieldError::Required);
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

    // A dead token costs no hash. The transaction checks again.
    if let Some(token) = token
        && !invites::is_usable(&mut *state.db().acquire().await?, token).await?
    {
        return Err(ApiError::InviteInvalid);
    }
    // No pooled connection is held while the password is hashed.
    let password_hash = state.hasher().hash(&body.password).await?;

    let mut tx = state.db().begin().await?;
    // The invite first: without a usable one, the answer never says whether the email is taken.
    let invite = match token {
        Some(token) => Some(
            invites::consume(&mut tx, token)
                .await?
                .ok_or(ApiError::InviteInvalid)?,
        ),
        None => None,
    };
    let user_id = users::insert(
        &mut tx,
        &NewUser {
            email: &email,
            username: &username,
            password_hash: &password_hash,
            display_name: None,
            must_change_password: false,
            role_id: invite.map_or(USER_ROLE_ID, |invite| invite.role_id),
        },
    )
    .await?;
    let details = match invite {
        Some(invite) => {
            invites::mark_used_by(&mut tx, invite.id, user_id).await?;
            json!({ "via": "invite", "invite_id": invite.id, "mode": mode.as_str() })
        }
        None => json!({ "via": "open", "mode": mode.as_str() }),
    };
    audit::record(
        &mut tx,
        audit::Entry {
            actor_user_id: Some(user_id),
            action: "user.register",
            target: Some(("user", user_id)),
            details: Some(details),
            ip: context.client_ip,
        },
    )
    .await?;
    let user_agent = session::user_agent(&headers);
    let (token, expires_at) =
        session::create(&mut tx, user_id, context.client_ip, user_agent.as_deref()).await?;
    let user = users::load(&mut tx, user_id)
        .await?
        .ok_or_else(|| ApiError::internal(anyhow::anyhow!("the new user vanished")))?;
    tx.commit().await?;

    let cookie = session::cookie_until(context.tls, &token, expires_at);
    Ok((
        StatusCode::CREATED,
        [(header::SET_COOKIE, cookie)],
        Json(user),
    )
        .into_response())
}
