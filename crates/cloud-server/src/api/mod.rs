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
//! | `POST /api/v1/oauth/authorize`                 | session                          | [`oauth::authorize`]        |
//! | `GET /api/v1/devices`                          | session                          | [`devices::list`]           |
//! | `PATCH /api/v1/devices/{id}`                   | session                          | [`devices::update`]         |
//! | `DELETE /api/v1/devices/{id}`                  | session                          | [`devices::revoke`]         |
//! | `GET /api/v1/devices/me`                       | bearer                           | [`devices::me`]             |
//! | `DELETE /api/v1/devices/me`                    | bearer                           | [`devices::revoke_me`]      |
//! | `POST /api/v1/devices/me/games:resolve`        | bearer                           | [`games::resolve`]          |
//! | `POST /api/v1/devices/me/games/{id}:map`       | bearer                           | [`games::map`]              |
//! | `GET /api/v1/user-games`                       | session or bearer                | [`games::list`]             |
//! | `GET /api/v1/user-games/{id}`                  | session                          | [`stats::user_game`]        |
//! | `POST /api/v1/sessions:batch`                  | bearer                           | [`sessions::batch`]         |
//! | `POST /api/v1/sessions:delete`                 | bearer                           | [`sessions::delete`]        |
//! | `GET /api/v1/sessions`                         | session                          | [`sessions::list`]          |
//! | `GET /api/v1/stats/daily`                      | session                          | [`stats::daily`]            |
//! | `GET /api/v1/stats/games`                      | session                          | [`stats::game_totals`]      |
//! | `GET /api/v1/sgdb/search?term=`                | session or bearer                | [`sgdb::search`]            |
//! | `GET /api/v1/sgdb/games/{sgdb_id}`             | session or bearer                | [`sgdb::game`]              |
//!
//! `GET /api/v1/me` also takes a bearer token ([`crate::auth::AuthAnyAllowingPasswordChange`]); every other route
//! above that needs a session takes only the cookie. `POST /oauth/token` is not under `/api/`: [`crate::oauth::token`].
//!
//! Every route here passes the CSRF check ([`crate::auth::csrf`]). A bearer request without a cookie is exempt, but
//! only on the routes whose every method takes a bearer token ([`bearer_routes`]); on all other routes a made-up
//! bearer header changes nothing. An unknown `/api/...` path falls through to the router's fallback, which answers
//! `404 not_found`.

pub mod admin;
pub mod auth;
pub mod devices;
pub mod games;
pub mod me;
pub mod oauth;
pub mod register;
pub mod server_info;
pub mod sessions;
pub mod setup;
pub mod sgdb;
pub mod stats;
pub mod types;

use axum::{
    Router,
    extract::{
        DefaultBodyLimit, FromRequest, Request,
        rejection::{BytesRejection, JsonRejection},
    },
    middleware,
    routing::{delete, get, patch, post, put},
};
use serde::de::DeserializeOwned;

use crate::{
    AppState,
    auth::csrf,
    error::{ApiError, FieldError},
    hardening,
};

/// The `/api/v1` routes, with the CSRF check: [`session_routes`] and [`bearer_routes`].
pub fn router(state: AppState) -> Router<AppState> {
    session_routes(state.clone()).merge(bearer_routes(state))
}

/// The routes where no mutating method takes a bearer token: the full CSRF check ([`csrf::require`]), a bearer
/// header or not. A route that takes only a cookie, or no credential (login, register, setup), goes here.
fn session_routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/api/v1/server-info", get(server_info::get))
        .route("/api/v1/setup", post(setup::setup))
        .route("/api/v1/auth/login", post(auth::login))
        .route("/api/v1/auth/register", post(register::register))
        .route("/api/v1/auth/logout", post(auth::logout))
        // `GET` takes a bearer token too, but `GET` is never checked; `PATCH` takes only the cookie.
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
        .route("/api/v1/oauth/authorize", post(oauth::authorize))
        .route("/api/v1/devices", get(devices::list))
        // `/api/v1/devices/me` (in [`bearer_routes`]) is a static segment, and wins over `{id}`.
        .route(
            "/api/v1/devices/{id}",
            patch(devices::update).delete(devices::revoke),
        )
        .route("/api/v1/user-games/{id}", get(stats::user_game))
        .route("/api/v1/sessions", get(sessions::list))
        .route("/api/v1/stats/daily", get(stats::daily))
        .route("/api/v1/stats/games", get(stats::game_totals))
        // `route_layer`: only matched routes. An unknown path stays a 404. A wrong method on a known path gets the
        // CSRF check too, so a `PUT` there is `403 csrf.rejected`, and only a request that passes it gets the 405
        // (ADR 0042 accepts this).
        .route_layer(middleware::from_fn_with_state(state, csrf::require))
}

/// The routes whose every method takes a bearer token ([`crate::auth::AuthDevice`] or [`crate::auth::AuthAny`]):
/// the CSRF check with the bearer exemption ([`csrf::require_allowing_bearer`], ADR 0043). Only these routes skip
/// the check for `Authorization: Bearer` without a `Cookie`, so a page cannot add a made-up bearer header to skip
/// the `Origin` check on login, register or setup (DNS rebinding, ADR 0042 L3). A route with a cookie-only method
/// never goes here.
fn bearer_routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/devices/me",
            get(devices::me).delete(devices::revoke_me),
        )
        // 256 KiB for the extractor too; `hardening::limit_body` lets the body through (ADR 0047).
        .route(
            "/api/v1/devices/me/games:resolve",
            post(games::resolve).layer(DefaultBodyLimit::max(hardening::LARGE_BODY_LIMIT)),
        )
        // `{target}` is `<local_game_id>:map`; the handler takes the suffix off.
        .route("/api/v1/devices/me/games/{target}", post(games::map))
        .route("/api/v1/user-games", get(games::list))
        .route(
            "/api/v1/sessions:batch",
            post(sessions::batch).layer(DefaultBodyLimit::max(hardening::LARGE_BODY_LIMIT)),
        )
        .route("/api/v1/sessions:delete", post(sessions::delete))
        .route("/api/v1/sgdb/search", get(sgdb::search))
        .route("/api/v1/sgdb/games/{sgdb_id}", get(sgdb::game))
        .route_layer(middleware::from_fn_with_state(
            state,
            csrf::require_allowing_bearer,
        ))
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
            Err(JsonRejection::BytesRejection(error)) => Err(body_rejection(error)),
            Err(_) => Err(ApiError::field("body", FieldError::InvalidBody)),
        }
    }
}

/// A body that could not be read: over the limit `413 request.too_large`, stalled `408 request.timeout`, anything else
/// `422` with `{ "body": "validation.invalid_body" }`.
pub(crate) fn body_rejection(error: BytesRejection) -> ApiError {
    if error.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE {
        ApiError::TooLarge
    } else if is_body_timeout(&error) {
        ApiError::Timeout
    } else {
        ApiError::field("body", FieldError::InvalidBody)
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
