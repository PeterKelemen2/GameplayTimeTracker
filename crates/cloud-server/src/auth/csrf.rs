//! The CSRF check on the API ([ADR 0038]).
//!
//! Every request with a method other than `GET`, `HEAD` and `OPTIONS` must carry `X-GTT-CSRF: 1` and an `Origin`
//! equal to the server's origin, else `403 csrf.rejected`. That covers login and setup too. A missing `Origin` is
//! rejected, cookie or not.
//!
//! The server's origin is the origin of `GTT_PUBLIC_URL` when it is set. Otherwise it is `<scheme>://<Host>`, the
//! scheme from the request's TLS status ([`RequestContext`]), but only when the host is an IP address or
//! `localhost` ([ADR 0042]). A host name could be one that an attacker controls and points at the server (DNS
//! rebinding), so a server reached by a host name needs `GTT_PUBLIC_URL`; without it, every write is refused.
//! `X-Forwarded-Host` is never read.
//!
//! **Bearer requests** ([ADR 0043]): on a route that takes a bearer token ([`require_allowing_bearer`]), a request with
//! an `Authorization: Bearer` header and no `Cookie` header skips the check. A browser cannot send such a request
//! across sites with the user's credentials: it attaches cookies on its own, never an `Authorization` header. With
//! both headers the check applies, so a page cannot slip a cookie request past it by adding a made-up bearer header.
//! On every other route ([`require`]) the header changes nothing: a page reached through DNS rebinding ([ADR 0042]
//! L3) can send a made-up bearer header without a cookie, and must not skip the `Origin` check on login, register or
//! setup that way. The API router puts each route in one of two groups, each with its own middleware
//! ([`crate::api::router`]).
//!
//! [ADR 0038]: ../../../../docs/decisions/0038-web-sessions-csrf-and-permission-checks.md
//! [ADR 0042]: ../../../../docs/decisions/0042-m5-security-review-decisions.md
//! [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md

use axum::{
    extract::{Request, State},
    http::{HeaderMap, Method, Uri, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use url::{Host, Url};

use crate::{
    AppState, auth::bearer, config::PublicOrigin, error::ApiError, request_context::RequestContext,
};

pub const CSRF_HEADER: &str = "x-gtt-csrf";

/// The middleware for the routes that take no bearer token: every mutating request is checked.
pub async fn require(State(state): State<AppState>, request: Request, next: Next) -> Response {
    check(&state, request, next, false).await
}

/// The middleware for the routes whose every method takes a bearer token: a bearer request without a cookie is
/// exempt.
pub async fn require_allowing_bearer(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    check(&state, request, next, true).await
}

async fn check(state: &AppState, request: Request, next: Next, allow_bearer: bool) -> Response {
    if is_safe(request.method()) || (allow_bearer && is_bearer_only(request.headers())) {
        return next.run(request).await;
    }
    let tls = request
        .extensions()
        .get::<RequestContext>()
        .is_some_and(|context| context.tls);
    if passes(
        state.config().public_url.as_ref(),
        tls,
        request.headers(),
        request.uri(),
    ) {
        next.run(request).await
    } else {
        ApiError::CsrfRejected.into_response()
    }
}

fn is_safe(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

/// `true` for a request with an `Authorization: Bearer` header and no `Cookie` header: exempt from the check on the
/// bearer routes.
pub fn is_bearer_only(headers: &HeaderMap) -> bool {
    bearer::has_bearer(headers) && !headers.contains_key(header::COOKIE)
}

/// `true` when a mutating request carries the header and the right `Origin`.
pub fn passes(
    public_url: Option<&PublicOrigin>,
    tls: bool,
    headers: &HeaderMap,
    uri: &Uri,
) -> bool {
    let has_header = headers
        .get(CSRF_HEADER)
        .is_some_and(|value| value.as_bytes() == b"1");
    if !has_header {
        return false;
    }
    let Some(origin) = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    server_origin(public_url, tls, headers, uri).is_some_and(|expected| origin == expected)
}

/// The origin the browser sends for a page of this server, in the browser's form: lower-case host, no default port.
/// `None` when there is none to trust: without `GTT_PUBLIC_URL`, a `Host` that is not an IP address or `localhost`.
pub fn server_origin(
    public_url: Option<&PublicOrigin>,
    tls: bool,
    headers: &HeaderMap,
    uri: &Uri,
) -> Option<String> {
    if let Some(public_url) = public_url {
        return Some(public_url.as_str().to_owned());
    }
    // HTTP/1.1 sends `Host`; HTTP/2 sends the `:authority`, which ends up in the URI.
    let host = match headers.get(header::HOST) {
        Some(value) => value.to_str().ok()?.to_owned(),
        None => uri.authority()?.as_str().to_owned(),
    };
    if host.is_empty() || host.contains(['/', '\\', '?', '#', '@']) {
        return None;
    }
    let scheme = if tls { "https" } else { "http" };
    let url = Url::parse(&format!("{scheme}://{host}")).ok()?;
    match url.host()? {
        Host::Ipv4(_) | Host::Ipv6(_) => {}
        Host::Domain("localhost") => {}
        Host::Domain(_) => return None,
    }
    Some(url.origin().ascii_serialization())
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for &(name, value) in pairs {
            map.append(name, HeaderValue::from_static(value));
        }
        map
    }

    fn public(url: &str) -> PublicOrigin {
        PublicOrigin::parse(url).unwrap()
    }

    #[test]
    fn the_origin_comes_from_the_host_header_and_the_tls_status() {
        let uri = Uri::from_static("/api/v1/auth/login");
        let h = headers(&[("host", "192.168.1.20:8080")]);
        assert_eq!(
            server_origin(None, false, &h, &uri).as_deref(),
            Some("http://192.168.1.20:8080")
        );
        assert_eq!(
            server_origin(None, true, &h, &uri).as_deref(),
            Some("https://192.168.1.20:8080")
        );
        // A default port is dropped, as the browser does.
        let h = headers(&[("host", "192.168.1.20:80")]);
        assert_eq!(
            server_origin(None, false, &h, &uri).as_deref(),
            Some("http://192.168.1.20")
        );
        // X-Forwarded-Host is never read.
        let h = headers(&[("host", "127.0.0.1"), ("x-forwarded-host", "evil.example")]);
        assert_eq!(
            server_origin(None, false, &h, &uri).as_deref(),
            Some("http://127.0.0.1")
        );
        // Junk in Host gives no origin, so the check fails.
        for bad in ["", "127.0.0.1/x", "user@127.0.0.1", "127.0.0.1?x"] {
            let mut h = HeaderMap::new();
            h.insert(header::HOST, HeaderValue::from_str(bad).unwrap());
            assert_eq!(server_origin(None, false, &h, &uri), None, "{bad:?}");
        }
        // Without Host: the URI authority (HTTP/2).
        let uri2 = Uri::from_static("http://10.0.0.5:8080/api/v1/auth/login");
        assert_eq!(
            server_origin(None, false, &HeaderMap::new(), &uri2).as_deref(),
            Some("http://10.0.0.5:8080")
        );
        assert_eq!(server_origin(None, false, &HeaderMap::new(), &uri), None);
    }

    #[test]
    fn without_gtt_public_url_only_an_ip_or_localhost_host_gives_an_origin() {
        let uri = Uri::from_static("/api/v1/auth/login");
        for (host, origin) in [
            ("127.0.0.1:8080", "http://127.0.0.1:8080"),
            ("[::1]:8080", "http://[::1]:8080"),
            ("[2001:DB8::1]", "http://[2001:db8::1]"),
            ("localhost:8080", "http://localhost:8080"),
            ("LOCALHOST", "http://localhost"),
        ] {
            let mut h = HeaderMap::new();
            h.insert(header::HOST, HeaderValue::from_str(host).unwrap());
            assert_eq!(
                server_origin(None, false, &h, &uri).as_deref(),
                Some(origin),
                "{host}"
            );
        }
        // A host name could be an attacker's name that resolves to this server (DNS rebinding).
        for host in [
            "gtt.lan:8080",
            "evil.example",
            "localhost.evil.example",
            "sub.localhost",
            "gtt",
        ] {
            let mut h = HeaderMap::new();
            h.insert(header::HOST, HeaderValue::from_str(host).unwrap());
            assert_eq!(server_origin(None, false, &h, &uri), None, "{host}");
            h.insert(
                header::ORIGIN,
                HeaderValue::from_static("http://evil.example"),
            );
            h.insert(CSRF_HEADER, HeaderValue::from_static("1"));
            assert!(!passes(None, false, &h, &uri), "{host}");
        }
        // The same names work with GTT_PUBLIC_URL.
        let url = public("http://gtt.lan:8080");
        let h = headers(&[
            ("host", "gtt.lan:8080"),
            ("origin", "http://gtt.lan:8080"),
            (CSRF_HEADER, "1"),
        ]);
        assert!(passes(Some(&url), false, &h, &uri));
        assert!(!passes(None, false, &h, &uri));
    }

    #[test]
    fn only_a_bearer_request_without_a_cookie_is_exempt() {
        assert!(is_bearer_only(&headers(&[("authorization", "Bearer a.b")])));
        assert!(is_bearer_only(&headers(&[("authorization", "bearer x")])));
        assert!(!is_bearer_only(&headers(&[
            ("authorization", "Bearer a.b"),
            ("cookie", "gtt_session=x")
        ])));
        assert!(!is_bearer_only(&headers(&[("authorization", "Basic a")])));
        assert!(!is_bearer_only(&headers(&[("cookie", "gtt_session=x")])));
        assert!(!is_bearer_only(&HeaderMap::new()));
    }

    #[test]
    fn gtt_public_url_wins_over_host() {
        let uri = Uri::from_static("/api/v1/auth/login");
        let h = headers(&[("host", "internal:8080")]);
        let url = public("https://gtt.example.com");
        assert_eq!(
            server_origin(Some(&url), false, &h, &uri).as_deref(),
            Some("https://gtt.example.com")
        );
    }

    #[test]
    fn the_check_needs_the_header_and_the_exact_origin() {
        let uri = Uri::from_static("/api/v1/auth/login");
        let ok = headers(&[
            ("host", "10.1.2.3"),
            ("origin", "http://10.1.2.3"),
            (CSRF_HEADER, "1"),
        ]);
        assert!(passes(None, false, &ok, &uri));
        // Over TLS the scheme differs.
        assert!(!passes(None, true, &ok, &uri));

        for bad in [
            headers(&[("host", "10.1.2.3"), ("origin", "http://10.1.2.3")]),
            headers(&[
                ("host", "10.1.2.3"),
                ("origin", "http://10.1.2.3"),
                (CSRF_HEADER, "0"),
            ]),
            headers(&[
                ("host", "10.1.2.3"),
                ("origin", "http://10.1.2.3"),
                (CSRF_HEADER, "true"),
            ]),
            headers(&[("host", "10.1.2.3"), (CSRF_HEADER, "1")]),
            headers(&[("host", "10.1.2.3"), ("origin", "null"), (CSRF_HEADER, "1")]),
            headers(&[
                ("host", "10.1.2.3"),
                ("origin", "http://evil.example"),
                (CSRF_HEADER, "1"),
            ]),
            headers(&[
                ("host", "10.1.2.3"),
                ("origin", "http://10.1.2.3:8080"),
                (CSRF_HEADER, "1"),
            ]),
            headers(&[
                ("host", "10.1.2.3"),
                ("origin", "https://10.1.2.3"),
                (CSRF_HEADER, "1"),
            ]),
            headers(&[
                ("host", "10.1.2.3"),
                ("origin", "http://10.1.2.3/"),
                (CSRF_HEADER, "1"),
            ]),
        ] {
            assert!(!passes(None, false, &bad, &uri), "{bad:?}");
        }

        let url = public("https://gtt.example.com");
        let behind_proxy = headers(&[
            ("host", "gtt:8080"),
            ("origin", "https://gtt.example.com"),
            (CSRF_HEADER, "1"),
        ]);
        assert!(passes(Some(&url), false, &behind_proxy, &uri));
        let host_origin = headers(&[
            ("host", "gtt:8080"),
            ("origin", "http://gtt:8080"),
            (CSRF_HEADER, "1"),
        ]);
        assert!(!passes(Some(&url), false, &host_origin, &uri));
    }
}
