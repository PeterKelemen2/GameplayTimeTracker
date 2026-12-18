//! The auth extractors ([ADR 0038]).
//!
//! - [`AuthUser`]: a valid web session of an active user who does not have to change their password. The default for
//!   every authenticated handler. A user with `must_change_password` gets `403 auth.password_change_required`.
//! - [`AuthUserAllowingPasswordChange`]: the same without the password check. Only for `GET /api/v1/me`,
//!   `POST /api/v1/me/password` and `POST /api/v1/auth/logout`.
//! - [`RequirePermission<P>`]: an [`AuthUser`] whose roles grant `P::NAME`, else `403 auth.forbidden`.
//!
//! No valid session: `401 auth.unauthenticated`. A cookie that names no valid session is cleared on that response.
//! The session lookup runs once per request; a second extractor reuses it.
//!
//! Paired desktops send a bearer token instead ([ADR 0043], [`crate::auth::bearer`]):
//!
//! - [`AuthDevice`]: a valid bearer token only, for the device routes. The cookie is never read.
//! - [`AuthAny`]: a bearer token or the cookie, for the few read routes that both clients use. With an
//!   `Authorization: Bearer` header the bearer token decides, and the cookie is not read.
//! - [`AuthAnyAllowingPasswordChange`]: only for `GET /api/v1/me`. The cookie path allows a pending password change,
//!   as [`AuthUserAllowingPasswordChange`] does; the bearer path does not.
//! - [`AuthUser`] and the permission checks stay cookie-only, so a stolen desktop token cannot act as the user in the
//!   admin or profile API.
//!
//! A bearer token whose access token has expired gets `401 auth.token_expired`; every other bearer failure gets
//! `401 auth.unauthenticated`. A user with `must_change_password` gets `403 auth.password_change_required` on every
//! bearer route.
//!
//! [ADR 0038]: ../../../../docs/decisions/0038-web-sessions-csrf-and-permission-checks.md
//! [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md

use std::{marker::PhantomData, ops::Deref};

use axum::{extract::FromRequestParts, http::request::Parts};
use uuid::Uuid;

use crate::{
    AppState,
    api::types::User,
    auth::{
        bearer::{self, BearerOutcome, DeviceUser},
        session::{self, Authenticated},
        token::SessionToken,
    },
    error::ApiError,
    request_context::{RequestContext, ResponseCookie},
};

/// The session and user of a request, whatever `must_change_password` says.
#[derive(Debug, Clone)]
pub struct SessionUser {
    pub session_id: Uuid,
    pub user: User,
    /// The request's TLS status, for a handler that sets or clears the cookie.
    pub tls: bool,
}

impl SessionUser {
    pub fn has_permission(&self, name: &str) -> bool {
        self.user.permissions.iter().any(|p| p == name)
    }
}

/// The cached result of [`session_user`] for one request.
#[derive(Clone)]
struct Cached(Result<SessionUser, ()>);

/// Finds the request's session, touches it, and caches the result in the request extensions.
async fn session_user(parts: &mut Parts, state: &AppState) -> Result<SessionUser, ApiError> {
    if let Some(Cached(cached)) = parts.extensions.get::<Cached>() {
        return cached.clone().map_err(|()| ApiError::Unauthenticated);
    }
    let context = RequestContext::from_request_parts(parts, state).await?;
    let cookies = ResponseCookie::from_request_parts(parts, state).await?;

    let result = lookup(parts, state, context, &cookies).await?;
    parts.extensions.insert(Cached(result.clone().ok_or(())));
    result.ok_or(ApiError::Unauthenticated)
}

async fn lookup(
    parts: &Parts,
    state: &AppState,
    context: RequestContext,
    cookies: &ResponseCookie,
) -> Result<Option<SessionUser>, ApiError> {
    let Some(value) = session::read_cookie(&parts.headers, context.tls) else {
        return Ok(None);
    };
    let found = match SessionToken::parse(&value) {
        Some(token) => session::authenticate(state.db(), &token)
            .await?
            .map(|found| (token, found)),
        None => None,
    };
    let Some((token, Authenticated { session_id, user })) = found else {
        // A cookie that no longer works: tell the browser to drop it.
        cookies.set(session::clear_cookie(context.tls));
        return Ok(None);
    };

    if let Some(expires_at) = session::touch(state.db(), session_id, context.client_ip).await? {
        cookies.set(session::cookie_until(context.tls, &token, expires_at));
    }
    Ok(Some(SessionUser {
        session_id,
        user,
        tls: context.tls,
    }))
}

/// A logged-in user who does not have to change their password. See the module docs.
#[derive(Debug, Clone)]
pub struct AuthUser(pub SessionUser);

impl Deref for AuthUser {
    type Target = SessionUser;

    fn deref(&self) -> &SessionUser {
        &self.0
    }
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let user = session_user(parts, state).await?;
        if user.user.must_change_password {
            return Err(ApiError::PasswordChangeRequired);
        }
        Ok(Self(user))
    }
}

/// A logged-in user, even one who must change their password first. Only for the three handlers named in the module
/// docs.
#[derive(Debug, Clone)]
pub struct AuthUserAllowingPasswordChange(pub SessionUser);

impl Deref for AuthUserAllowingPasswordChange {
    type Target = SessionUser;

    fn deref(&self) -> &SessionUser {
        &self.0
    }
}

impl FromRequestParts<AppState> for AuthUserAllowingPasswordChange {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        session_user(parts, state).await.map(Self)
    }
}

/// The cached result of [`device_user`] for one request.
#[derive(Clone)]
struct CachedDevice(Result<DeviceUser, BearerError>);

#[derive(Clone, Copy)]
enum BearerError {
    Unauthenticated,
    Expired,
}

impl From<BearerError> for ApiError {
    fn from(error: BearerError) -> Self {
        match error {
            BearerError::Unauthenticated => ApiError::Unauthenticated,
            BearerError::Expired => ApiError::TokenExpired,
        }
    }
}

/// Checks the request's bearer token, touches its session, and caches the result in the request extensions.
async fn device_user(parts: &mut Parts, state: &AppState) -> Result<DeviceUser, ApiError> {
    if let Some(CachedDevice(cached)) = parts.extensions.get::<CachedDevice>() {
        return cached.clone().map_err(ApiError::from);
    }
    let context = RequestContext::from_request_parts(parts, state).await?;
    let result = match bearer::read_bearer(&parts.headers) {
        None => Err(BearerError::Unauthenticated),
        Some(raw) => match bearer::authenticate(state.db(), raw).await? {
            BearerOutcome::Valid(found) => {
                bearer::touch(state.db(), found.session_id, context.client_ip).await?;
                Ok(found)
            }
            BearerOutcome::Expired => Err(BearerError::Expired),
            BearerOutcome::Invalid => Err(BearerError::Unauthenticated),
        },
    };
    parts.extensions.insert(CachedDevice(result.clone()));
    result.map_err(ApiError::from)
}

/// A paired desktop: a valid bearer token of a user who does not have to change their password. See the module docs.
#[derive(Debug, Clone)]
pub struct AuthDevice(pub DeviceUser);

impl Deref for AuthDevice {
    type Target = DeviceUser;

    fn deref(&self) -> &DeviceUser {
        &self.0
    }
}

impl FromRequestParts<AppState> for AuthDevice {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let device = device_user(parts, state).await?;
        if device.user.must_change_password {
            return Err(ApiError::PasswordChangeRequired);
        }
        Ok(Self(device))
    }
}

/// The caller of a route that both clients use: the web UI's session or a desktop's bearer token.
#[derive(Debug, Clone)]
pub enum AuthAny {
    Session(SessionUser),
    Device(DeviceUser),
}

impl AuthAny {
    pub fn user(&self) -> &User {
        match self {
            Self::Session(session) => &session.user,
            Self::Device(device) => &device.user,
        }
    }

    pub fn into_user(self) -> User {
        match self {
            Self::Session(session) => session.user,
            Self::Device(device) => device.user,
        }
    }

    /// Either kind of caller, before the password check.
    async fn extract(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        if bearer::has_bearer(&parts.headers) {
            device_user(parts, state).await.map(Self::Device)
        } else {
            session_user(parts, state).await.map(Self::Session)
        }
    }
}

impl FromRequestParts<AppState> for AuthAny {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let caller = Self::extract(parts, state).await?;
        if caller.user().must_change_password {
            return Err(ApiError::PasswordChangeRequired);
        }
        Ok(caller)
    }
}

/// [`AuthAny`] that lets a cookie session through while the password must change ([ADR 0038]); a bearer token is still
/// refused then ([ADR 0043]). Only for `GET /api/v1/me`.
///
/// [ADR 0038]: ../../../../docs/decisions/0038-web-sessions-csrf-and-permission-checks.md
/// [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
#[derive(Debug, Clone)]
pub struct AuthAnyAllowingPasswordChange(pub AuthAny);

impl FromRequestParts<AppState> for AuthAnyAllowingPasswordChange {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let caller = AuthAny::extract(parts, state).await?;
        if matches!(&caller, AuthAny::Device(device) if device.user.must_change_password) {
            return Err(ApiError::PasswordChangeRequired);
        }
        Ok(Self(caller))
    }
}

/// A permission, named by a marker type. Const `&str` generics are not stable Rust.
pub trait Permission: Send + Sync + 'static {
    /// The `permissions.name` value.
    const NAME: &'static str;
}

macro_rules! permissions {
    ($($(#[$meta:meta])* $marker:ident = $name:literal;)*) => {
        $(
            $(#[$meta])*
            #[derive(Debug, Clone, Copy)]
            pub struct $marker;

            impl Permission for $marker {
                const NAME: &'static str = $name;
            }
        )*

        /// Every marker's name, for the test that they match the seeded permissions.
        #[cfg(test)]
        pub(crate) const ALL_PERMISSION_NAMES: &[&str] = &[$($name),*];
    };
}

permissions! {
    /// Create, disable and change users, roles and invites.
    UsersManage = "users.manage";
    /// Change the server settings.
    ServerSettings = "server.settings";
    /// Read the audit log.
    AuditRead = "audit.read";
    /// Merge games in the shared catalog.
    CatalogMerge = "catalog.merge";
    /// See the public stats of other users.
    StatsViewPublic = "stats.view_public";
    /// Download any user's save files.
    FilesReadAny = "files.read_any";
    /// See the storage use of every user.
    StorageView = "storage.view";
}

/// An [`AuthUser`] that holds the permission `P`.
#[derive(Debug, Clone)]
pub struct RequirePermission<P: Permission>(pub SessionUser, PhantomData<P>);

impl<P: Permission> Deref for RequirePermission<P> {
    type Target = SessionUser;

    fn deref(&self) -> &SessionUser {
        &self.0
    }
}

impl<P: Permission> FromRequestParts<AppState> for RequirePermission<P> {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let AuthUser(user) = AuthUser::from_request_parts(parts, state).await?;
        if !user.has_permission(P::NAME) {
            return Err(ApiError::Forbidden);
        }
        Ok(Self(user, PhantomData))
    }
}
