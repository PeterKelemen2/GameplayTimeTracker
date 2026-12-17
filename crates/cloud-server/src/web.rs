//! The web UI routes: `/healthz` and the single-page app.

use std::{borrow::Cow, sync::Arc};

use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};

use sqlx::PgPool;

use crate::{
    assets::{Asset, AssetSource},
    db,
    error::ApiError,
};

const INDEX: &str = "index.html";
/// Vite writes hashed file names under `assets/`, so a file there never changes.
const ASSETS_DIR: &str = "assets";
const API_DIR: &str = "api";
const CACHE_IMMUTABLE: &str = "public, max-age=31536000, immutable";
const CACHE_REVALIDATE: &str = "no-cache";

pub type SharedAssets = Arc<dyn AssetSource>;

/// `GET /healthz`: liveness and readiness. `200 ok` when the database answers `SELECT 1` within 2 s, otherwise
/// `503` ([ADR 0040]): a server that cannot reach its database cannot answer any API call.
///
/// [ADR 0040]: ../../../docs/decisions/0040-docker-image-and-example-compose.md
pub async fn healthz(State(db): State<PgPool>) -> Response {
    if db::is_healthy(&db).await {
        (StatusCode::OK, [(header::CACHE_CONTROL, "no-store")], "ok").into_response()
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CACHE_CONTROL, "no-store")],
            "database unavailable",
        )
            .into_response()
    }
}

/// The handler for every request that no route matched. It decides between the API and the web UI, so a later route
/// table (nested routers, for instance) cannot make an unknown `/api/...` path fall through to the web UI.
///
/// - Under `/api`: a 404 in the stable error shape, for every method.
/// - Any method but GET and HEAD: 405.
/// - Otherwise a file of the web UI. A path with no file gets `index.html`, so client-side routes work on a reload. A
///   path under `/assets/` with no file gets a 404 instead, so a missing script is never answered with HTML.
pub async fn fallback(State(assets): State<SharedAssets>, method: Method, uri: Uri) -> Response {
    if is_api_path(uri.path()) {
        return ApiError::NotFound.into_response();
    }
    let segments = decode_segments(uri.path());
    if method != Method::GET && method != Method::HEAD {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, "GET, HEAD")],
        )
            .into_response();
    }

    let under_assets = segments.first().is_some_and(|first| first == ASSETS_DIR)
        && (segments.len() > 1 || uri.path().ends_with('/'));
    // For HEAD, axum sets Content-Length from the body and then drops the body.
    serve(assets.as_ref(), &segments, under_assets)
}

/// `true` when the first decoded path segment is `api`: the fallback answers such a path in the API's error shape,
/// and every response to it gets `Cache-Control: no-store` ([`crate::hardening`]).
pub(crate) fn is_api_path(path: &str) -> bool {
    path.split('/')
        .find(|segment| !segment.is_empty())
        .is_some_and(|first| percent_decode(first) == API_DIR)
}

fn serve(assets: &dyn AssetSource, segments: &[String], under_assets: bool) -> Response {
    let asset = safe_key(segments)
        .filter(|key| !key.is_empty())
        .and_then(|key| assets.get(&key));
    if let Some(asset) = asset {
        let cache = if under_assets {
            CACHE_IMMUTABLE
        } else {
            CACHE_REVALIDATE
        };
        return file_response(asset, cache);
    }

    if under_assets {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    match assets.get(INDEX) {
        Some(index) => file_response(index, CACHE_REVALIDATE),
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CACHE_CONTROL, "no-store")],
            "web UI not built",
        )
            .into_response(),
    }
}

fn file_response(asset: Asset, cache_control: &'static str) -> Response {
    let body = match asset.data {
        Cow::Borrowed(bytes) => Body::from(Bytes::from_static(bytes)),
        Cow::Owned(bytes) => Body::from(bytes),
    };
    let content_type = HeaderValue::from_str(&asset.mime)
        .unwrap_or(HeaderValue::from_static("application/octet-stream"));

    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, content_type);
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    response
}

/// Splits a request path into percent-decoded segments and drops the empty ones, so `//a/` and `/a` are the same.
///
/// The path is decoded once. `%252e` becomes the literal text `%2e`, which is only a file name.
fn decode_segments(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|segment| !segment.is_empty())
        .map(percent_decode)
        .collect()
}

/// Joins decoded segments into a lookup key, or returns `None` if any segment could point outside the web root.
///
/// A decoded segment must not be `.` or `..`, and must not contain `/`, `\`, `:` or NUL. A `%2f` in a request path
/// decodes to a `/`, and rust-embed turns `\` into `/`. `:` stops a Windows drive prefix such as `C:`.
fn safe_key(segments: &[String]) -> Option<String> {
    let safe = segments.iter().all(|segment| {
        segment != "." && segment != ".." && !segment.contains(['/', '\\', ':', '\0'])
    });
    safe.then(|| segments.join("/"))
}

/// Decodes `%XX` escapes. An escape that is not valid, or a result that is not UTF-8, stays as it is (lossy).
fn percent_decode(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let decoded = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|hex| Some(hex_value(hex[0])? << 4 | hex_value(hex[1])?));
        match decoded {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(digit: u8) -> Option<u8> {
    char::from(digit).to_digit(16).map(|value| value as u8)
}
