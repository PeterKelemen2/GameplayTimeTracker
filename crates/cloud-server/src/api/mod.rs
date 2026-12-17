//! The JSON API under `/api/v1`.
//!
//! | Route                                | Auth                                 | Handler            |
//! |--------------------------------------|--------------------------------------|--------------------|
//! | `POST /api/v1/setup`                 | setup token                          | [`setup::setup`]   |
//! | `POST /api/v1/auth/login`            | email and password                   | [`auth::login`]    |
//! | `POST /api/v1/auth/logout`           | session, password change allowed     | [`auth::logout`]   |
//! | `GET /api/v1/me`                     | session, password change allowed     | [`me::get`]        |
//! | `PATCH /api/v1/me`                   | session                              | [`me::update`]     |
//! | `POST /api/v1/me/password`           | session, password change allowed     | [`me::change_password`] |
//! | `GET /api/v1/me/sessions`            | session                              | [`me::sessions`]   |
//! | `DELETE /api/v1/me/sessions/{id}`    | session                              | [`me::revoke_session`] |
//!
//! Every route here passes the CSRF check ([`crate::auth::csrf`]). An unknown `/api/...` path falls through to the
//! router's fallback, which answers `404 not_found`.

pub mod auth;
pub mod me;
pub mod setup;
pub mod types;

use axum::{
    Router,
    extract::{FromRequest, Request, rejection::JsonRejection},
    middleware,
    routing::{get, post},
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
        .route("/api/v1/setup", post(setup::setup))
        .route("/api/v1/auth/login", post(auth::login))
        .route("/api/v1/auth/logout", post(auth::logout))
        .route("/api/v1/me", get(me::get).patch(me::update))
        .route("/api/v1/me/password", post(me::change_password))
        .route("/api/v1/me/sessions", get(me::sessions))
        .route(
            "/api/v1/me/sessions/{id}",
            axum::routing::delete(me::revoke_session),
        )
        // `route_layer`: only matched routes. An unknown path stays a 404, and a wrong method a 405.
        .route_layer(middleware::from_fn_with_state(state, csrf::require))
}

/// `Json<T>`, with a body that does not parse answered in the API's error shape: `422 validation.failed` with
/// `{ "body": "validation.invalid_body" }`.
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
            Err(_) => Err(ApiError::field("body", FieldError::InvalidBody)),
        }
    }
}

#[cfg(test)]
mod tests;
