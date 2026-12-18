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
    body::Body,
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

use crate::error::ApiError;

/// The body size limit of every route but those of [`LARGE_BODY_PATHS`]: 64 KiB.
///
/// Two layers enforce it ([`crate::app`]): [`limit_body`], router-wide, refuses a larger `Content-Length` before any
/// handler runs and caps a streamed body; axum's `DefaultBodyLimit` is the extractors' limit. A route with a bigger
/// limit is named in [`LARGE_BODY_PATHS`] (or a later list like it) and sets its own `DefaultBodyLimit`; every other
/// route, the fallback included, is safe by default.
pub const BODY_LIMIT: usize = 64 * 1024;

/// The body size limit of the batch routes of [ADR 0047]: 256 KiB. 200 games or 500 sessions do not fit in 64 KiB.
///
/// [ADR 0047]: ../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
pub const LARGE_BODY_LIMIT: usize = 256 * 1024;

/// The exact paths that get [`LARGE_BODY_LIMIT`].
pub const LARGE_BODY_PATHS: &[&str] =
    &["/api/v1/devices/me/games:resolve", "/api/v1/sessions:batch"];

/// The body size limit of a path.
pub fn body_limit_for(path: &str) -> usize {
    if LARGE_BODY_PATHS.contains(&path) {
        LARGE_BODY_LIMIT
    } else {
        BODY_LIMIT
    }
}

/// The router-wide body limit ([`body_limit_for`]): a declared `Content-Length` over it is `413 request.too_large`
/// at once; a streamed body is cut at the limit, and the extractor answers `413` too.
pub async fn limit_body(request: Request, next: Next) -> Response {
    let limit = body_limit_for(request.uri().path());
    let declared = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    if declared.is_some_and(|length| length > limit as u64) {
        return ApiError::TooLarge.into_response();
    }
    let request = request.map(|body| Body::new(http_body_util::Limited::new(body, limit)));
    next.run(request).await
}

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
/// error shape. The plain 413s come from axum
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
