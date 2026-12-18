//! `POST /api/v1/oauth/authorize`: the consent page's decision ([ADR 0043]).
//!
//! The cookie session (`AuthUser`, so a pending password change is `403`) and the CSRF check. 10 a minute per user.
//! Every field is checked; an invalid one is `422 validation.failed` and the page never redirects (RFC 6749
//! §4.1.2.1). The server builds `redirect_to` itself, with the query encoded by the `url` crate, and the page only
//! calls `location.assign(redirect_to)`.
//!
//! The field codes: a malformed protocol field (`client_id`, `redirect_uri`, `code_challenge`,
//! `code_challenge_method`, `state`) is `validation.invalid_body`; `device_name` gets the display-name codes
//! (`validation.required`, `validation.display_name_too_long`, `validation.display_name_invalid`), whose rules it
//! follows. `device_name` is checked only for an approval: a denial creates no device.
//!
//! [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md

use axum::{Json, extract::State};
use protocol::{
    AuthorizeDecision, AuthorizeRequest, AuthorizeResponse, CLIENT_ID, CODE_CHALLENGE_METHOD,
};
use url::Url;

use crate::{
    AppState,
    api::ApiJson,
    auth::{
        AuthUser,
        token::{hash_hex, random_token},
        validate,
    },
    error::{ApiError, FieldError, FieldErrors},
    oauth::{self, CODE_LIFETIME},
};

/// The handler. See the module docs.
pub async fn authorize(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiJson(body): ApiJson<AuthorizeRequest>,
) -> Result<Json<AuthorizeResponse>, ApiError> {
    state.limits().check_authorize(user.user.id)?;

    let mut errors = FieldErrors::new();
    if body.client_id != CLIENT_ID {
        errors.insert("client_id", FieldError::InvalidBody);
    }
    if !oauth::is_valid_redirect_uri(&body.redirect_uri) {
        errors.insert("redirect_uri", FieldError::InvalidBody);
    }
    if body.code_challenge_method != CODE_CHALLENGE_METHOD {
        errors.insert("code_challenge_method", FieldError::InvalidBody);
    }
    if !oauth::is_valid_code_challenge(&body.code_challenge) {
        errors.insert("code_challenge", FieldError::InvalidBody);
    }
    if !oauth::is_valid_state(&body.state) {
        errors.insert("state", FieldError::InvalidBody);
    }
    let device_name = match body.decision {
        AuthorizeDecision::Approve => validate::device_name(&body.device_name)
            .map_err(|error| errors.insert("device_name", error))
            .ok(),
        AuthorizeDecision::Deny => None,
    };
    if !errors.is_empty() {
        return Err(ApiError::Validation(errors));
    }

    let mut redirect = Url::parse(&body.redirect_uri).map_err(ApiError::internal)?;
    match (body.decision, device_name) {
        (AuthorizeDecision::Approve, Some(device_name)) => {
            let code = random_token();
            sqlx::query(
                "INSERT INTO oauth_authorization_codes
                    (code_hash, user_id, device_name, redirect_uri, code_challenge, expires_at, created_at)
                 VALUES ($1, $2, $3, $4, $5, now() + make_interval(secs => $6), now())",
            )
            .bind(hash_hex(&code))
            .bind(user.user.id)
            .bind(&device_name)
            .bind(&body.redirect_uri)
            .bind(&body.code_challenge)
            .bind(CODE_LIFETIME.as_seconds_f64())
            .execute(state.db())
            .await?;
            redirect
                .query_pairs_mut()
                .append_pair("code", &code)
                .append_pair("state", &body.state);
        }
        _ => {
            redirect
                .query_pairs_mut()
                .append_pair("error", "access_denied")
                .append_pair("state", &body.state);
        }
    }
    Ok(Json(AuthorizeResponse {
        redirect_to: redirect.into(),
    }))
}
