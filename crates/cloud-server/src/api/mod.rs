//! The JSON API under `/api/v1`.
//!
//! | Route                                          | Auth                             | Handler                     |
//! |------------------------------------------------|----------------------------------|-----------------------------|
//! | `GET /api/v1/server-info`                      | none                             | [`server_info::get`]        |
//! | `POST /api/v1/setup`                           | setup token                      | [`setup::setup`]            |
//! | `POST /api/v1/auth/login`                      | email and password               | [`auth::login`]             |
//! | `POST /api/v1/auth/register`                   | none, or an invite token         | [`register::register`]      |
//! | `POST /api/v1/auth/logout`                     | session, password change allowed | [`auth::logout`]            |
//! | `GET /api/v1/me`                               | session, password change allowed | [`me::get`]                 |
//! | `PATCH /api/v1/me`                             | session                          | [`me::update`]              |
//! | `POST /api/v1/me/password`                     | session, password change allowed | [`me::change_password`]     |
//! | `GET /api/v1/me/sessions`                      | session                          | [`me::sessions`]            |
//! | `DELETE /api/v1/me/sessions/{id}`              | session                          | [`me::revoke_session`]      |
//! | `GET /api/v1/admin/users`                      | `users.manage`                   | [`admin::list_users`]       |
//! | `POST /api/v1/admin/users`                     | `users.manage`                   | [`admin::create_user`]      |
//! | `PATCH /api/v1/admin/users/{id}`               | `users.manage`                   | [`admin::update_user`]      |
//! | `PUT /api/v1/admin/users/{id}/roles`           | `users.manage`                   | [`admin::set_roles`]        |
//! | `POST /api/v1/admin/users/{id}/password-reset` | `users.manage`                   | [`admin::reset_password`]   |
//! | `GET /api/v1/admin/roles`                      | `users.manage`                   | [`admin::list_roles`]       |
//! | `GET /api/v1/admin/invites`                    | `users.manage`                   | [`admin::list_invites`]     |
//! | `POST /api/v1/admin/invites`                   | `users.manage`                   | [`admin::create_invite`]    |
//! | `DELETE /api/v1/admin/invites/{id}`            | `users.manage`                   | [`admin::revoke_invite`]    |
//! | `GET /api/v1/admin/settings/registration`      | `server.settings`                | [`admin::get_registration`] |
//! | `PUT /api/v1/admin/settings/registration`      | `server.settings`                | [`admin::set_registration`] |
//!
//! Every route here passes the CSRF check ([`crate::auth::csrf`]). An unknown `/api/...` path falls through to the
//! router's fallback, which answers `404 not_found`.

pub mod admin;
pub mod auth;
pub mod me;
pub mod register;
pub mod server_info;
pub mod setup;
pub mod types;

use axum::{
    Router,
    extract::{FromRequest, Request, rejection::JsonRejection},
    middleware,
    routing::{delete, get, post, put},
};
use serde::de::DeserializeOwned;

use crate::{
    AppState,
    auth::csrf,
    error::{ApiError, FieldError},
};

/// The `/api/v1` routes, with the CSRF check.
pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/api/v1/server-info", get(server_info::get))
        .route("/api/v1/setup", post(setup::setup))
        .route("/api/v1/auth/login", post(auth::login))
        .route("/api/v1/auth/register", post(register::register))
        .route("/api/v1/auth/logout", post(auth::logout))
        .route("/api/v1/me", get(me::get).patch(me::update))
        .route("/api/v1/me/password", post(me::change_password))
        .route("/api/v1/me/sessions", get(me::sessions))
        .route("/api/v1/me/sessions/{id}", delete(me::revoke_session))
        .route(
            "/api/v1/admin/users",
            get(admin::list_users).post(admin::create_user),
        )
        .route(
            "/api/v1/admin/users/{id}",
            axum::routing::patch(admin::update_user),
        )
        .route("/api/v1/admin/users/{id}/roles", put(admin::set_roles))
        .route(
            "/api/v1/admin/users/{id}/password-reset",
            post(admin::reset_password),
        )
        .route("/api/v1/admin/roles", get(admin::list_roles))
        .route(
            "/api/v1/admin/invites",
            get(admin::list_invites).post(admin::create_invite),
        )
        .route("/api/v1/admin/invites/{id}", delete(admin::revoke_invite))
        .route(
            "/api/v1/admin/settings/registration",
            get(admin::get_registration).put(admin::set_registration),
        )
        // `route_layer`: only matched routes. An unknown path stays a 404. A wrong method on a known path gets the
        // CSRF check too, so a `PUT` there is `403 csrf.rejected`, and only a request that passes it gets the 405
        // (ADR 0042 accepts this).
        .route_layer(middleware::from_fn_with_state(state, csrf::require))
}

/// `Json<T>`, with a body that does not parse answered in the API's error shape: `422 validation.failed` with
/// `{ "body": "validation.invalid_body" }`. A body over the limit is `413 request.too_large`, a body that stalls
/// longer than [`crate::hardening::REQUEST_BODY_TIMEOUT`] is `408 request.timeout`.
#[derive(Debug, Clone)]
pub struct ApiJson<T>(pub T);

impl<T, S> FromRequest<S> for ApiJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        match axum::Json::<T>::from_request(request, state).await {
            Ok(axum::Json(value)) => Ok(Self(value)),
            Err(JsonRejection::BytesRejection(error))
                if error.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE =>
            {
                Err(ApiError::TooLarge)
            }
            Err(JsonRejection::BytesRejection(error)) if is_body_timeout(&error) => {
                Err(ApiError::Timeout)
            }
            Err(_) => Err(ApiError::field("body", FieldError::InvalidBody)),
        }
    }
}

/// `true` when reading the body failed because it stalled ([`tower_http::timeout::RequestBodyTimeoutLayer`]).
fn is_body_timeout(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut current = Some(error);
    while let Some(error) = current {
        if error.is::<tower_http::timeout::TimeoutError>() {
            return true;
        }
        current = error.source();
    }
    false
}

#[cfg(test)]
mod tests;
