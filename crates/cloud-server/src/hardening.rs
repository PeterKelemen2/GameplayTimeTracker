//! The security headers and the body size limit of [ADR 0039] ([cloud.md § Security headers and request limits]).
//!
//! - [`finish_response`] runs on every response, from the outermost middleware ([`crate::request_context::layer`]),
//!   so it also covers the 404, 405, 408, 413 and 429 answers that no handler wrote. It adds the CSP, `nosniff`,
//!   `Referrer-Policy`, HSTS over TLS, `Cache-Control: no-store` under `/api/`, and turns a plain-text 413 or 408
//!   into the JSON error shape. No route sends CORS headers, and nothing here adds them.
//! - [`BODY_LIMIT`] is the body size limit of every route, [`REQUEST_BODY_TIMEOUT`] and [`REQUEST_TIMEOUT`] the
//!   request timeouts of [ADR 0042]: see [`crate::app`] for the layers.
//!
//! [ADR 0039]: ../../../docs/decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md
//! [ADR 0042]: ../../../docs/decisions/0042-m5-security-review-decisions.md
//! [cloud.md § Security headers and request limits]: ../../../docs/architecture/cloud.md#security-headers-and-request-limits

use std::time::Duration;

use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};

use crate::error::ApiError;

/// The body size limit of every M5 route: 64 KiB.
///
/// M7 routes with bigger limits (snapshot manifests, upload chunks) must be layered per route: an inner layer can
/// only lower the router-wide limit of [`crate::app`], never raise it, because the outer `RequestBodyLimitLayer`
/// refuses a large `Content-Length` before the route runs. So M7 moves these two layers from the whole router onto
/// the route groups that keep 64 KiB, and gives each big route its own `RequestBodyLimitLayer` and
/// `DefaultBodyLimit`. Until then a new route is safe by default.
pub const BODY_LIMIT: usize = 64 * 1024;

/// The longest pause between two parts of a request body. A body that stalls longer ends the request with
/// `408 request.timeout`.
pub const REQUEST_BODY_TIMEOUT: Duration = Duration::from_secs(10);

/// The longest time a request may take, from its head to its answer: `408 request.timeout` after that. The longest
/// legitimate wait of an M5 request is the per-email login delay (5 s), a pooled connection (5 s) and a hashing slot.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; img-src 'self' data:; object-src 'none'; \
     base-uri 'none'; frame-ancestors 'none'; form-action 'self'";
pub const STRICT_TRANSPORT_SECURITY: &str = "max-age=31536000";

/// Adds the security headers to a response. `tls` is the request's TLS status, `is_api` is true for a path under `/api`
/// ([`crate::web::is_api_path`]).
pub fn finish_response(response: Response, tls: bool, is_api: bool) -> Response {
    let mut response = plain_errors_as_json(response);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if tls {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static(STRICT_TRANSPORT_SECURITY),
        );
    }
    // API answers hold personal data. The web UI's files keep their own cache headers.
    if is_api {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

/// A `413` or `408` that is not already JSON becomes `413 request.too_large` or `408 request.timeout` in the API's
/// error shape. The plain 413s come from `RequestBodyLimitLayer` (a `Content-Length` over the limit) and from axum
/// extractors other than [`crate::api::ApiJson`]; the plain 408 from the `TimeoutLayer` of [`REQUEST_TIMEOUT`].
fn plain_errors_as_json(response: Response) -> Response {
    let error = match response.status() {
        StatusCode::PAYLOAD_TOO_LARGE => ApiError::TooLarge,
        StatusCode::REQUEST_TIMEOUT => ApiError::Timeout,
        _ => return response,
    };
    let is_json = response
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|value| value.as_bytes().starts_with(b"application/json"));
    if is_json {
        response
    } else {
        error.into_response()
    }
}
