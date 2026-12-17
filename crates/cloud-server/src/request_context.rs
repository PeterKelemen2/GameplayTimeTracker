//! What the server knows about where a request came from: whether it came over TLS, and the client's IP.
//!
//! [`layer`] runs first for every request. It works the values out once, in [`resolve`], and puts a
//! [`RequestContext`] into the request extensions; handlers and other middleware read it from there (it is also an
//! extractor). Nothing else looks at the peer address or at forwarding headers.
//!
//! For now `resolve` says: no TLS (the server itself speaks plain HTTP), and the client is the TCP peer
//! (`ConnectInfo`). The trusted proxy rules of [ADR 0039] (`X-Forwarded-For`, `X-Forwarded-Proto` from a peer in
//! `GTT_TRUSTED_PROXIES`) replace the body of `resolve` and nothing else.
//!
//! The same middleware also sends the session cookie that an extractor refreshed: see [`ResponseCookie`].
//!
//! [ADR 0039]: ../../../docs/decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md

use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
};

use axum::{
    extract::{ConnectInfo, FromRequestParts, Request, State, connect_info::MockConnectInfo},
    http::{HeaderValue, header, request::Parts},
    middleware::Next,
    response::Response,
};

use crate::{AppState, error::ApiError};

/// Where the request came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestContext {
    /// The client reached the server (or the trusted proxy in front of it) over TLS.
    pub tls: bool,
    /// The client's IP. `None` only when the server runs without connect info, which `main` never does.
    pub client_ip: Option<IpAddr>,
}

/// Works out the [`RequestContext`] of a request. The one place to change for the trusted proxy rules.
fn resolve(_state: &AppState, request: &Request) -> RequestContext {
    // `MockConnectInfo` is what tests insert instead; the `ConnectInfo` extractor reads it the same way.
    let extensions = request.extensions();
    let peer = extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip())
        .or_else(|| {
            extensions
                .get::<MockConnectInfo<SocketAddr>>()
                .map(|MockConnectInfo(addr)| addr.ip())
        });
    RequestContext {
        tls: false,
        client_ip: peer,
    }
}

/// A `Set-Cookie` value that an extractor wants on the response, for example a session cookie with a new `Max-Age`
/// after the sliding expiry moved. [`layer`] adds it, unless the handler set a cookie itself (login, logout): the
/// handler knows better.
#[derive(Debug, Clone, Default)]
pub struct ResponseCookie(Arc<Mutex<Option<HeaderValue>>>);

impl ResponseCookie {
    pub fn set(&self, value: HeaderValue) {
        *self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(value);
    }

    fn take(&self) -> Option<HeaderValue> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }
}

/// The middleware: inserts the [`RequestContext`] and a [`ResponseCookie`] slot, then adds the slot's cookie to the
/// response.
pub async fn layer(State(state): State<AppState>, mut request: Request, next: Next) -> Response {
    let context = resolve(&state, &request);
    let cookie = ResponseCookie::default();
    request.extensions_mut().insert(context);
    request.extensions_mut().insert(cookie.clone());

    let mut response = next.run(request).await;
    if let Some(value) = cookie.take()
        && !response.headers().contains_key(header::SET_COOKIE)
    {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

impl<S: Send + Sync> FromRequestParts<S> for RequestContext {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<RequestContext>()
            .copied()
            .ok_or_else(|| {
                ApiError::internal(anyhow::anyhow!("the request context layer is missing"))
            })
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ResponseCookie {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<ResponseCookie>()
            .cloned()
            .ok_or_else(|| {
                ApiError::internal(anyhow::anyhow!("the request context layer is missing"))
            })
    }
}
