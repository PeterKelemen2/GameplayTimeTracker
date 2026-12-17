//! The HTTP hardening of [ADR 0039] through the router, without a database: the security headers on every kind of
//! response, no CORS, the body limit, the general rate limiter and the query strings that the log never shows. The
//! parts that need the database are in `crate::api::tests::hardening`.
//!
//! [ADR 0039]: ../../../../docs/decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md

use std::{net::SocketAddr, time::Duration};

use axum::{extract::connect_info::MockConnectInfo, http::request::Builder};
use serde_json::Value;

use super::*;
use crate::{
    AppState,
    auth::limits::{Clock, Limits},
    hardening::{BODY_LIMIT, CONTENT_SECURITY_POLICY},
    testing::LogCapture,
};

const HOST: &str = "127.0.0.1:8080";
const ORIGIN: &str = "http://127.0.0.1:8080";

fn router_from(state: &AppState, ip: [u8; 4]) -> Router {
    app(state.clone()).layer(MockConnectInfo(SocketAddr::from((ip, 40000))))
}

fn built_state() -> AppState {
    state_without_db(MemoryAssets::built())
}

/// A state whose general limits allow `per_ip` requests per IP and `per_cookie` per cookie, then one an hour.
fn state_with_general_quotas(per_ip: u32, per_cookie: u32) -> AppState {
    let hour = Duration::from_secs(3600);
    built_state().with_limits(
        Limits::new(Clock::manual()).with_general_quotas((per_ip, hour), (per_cookie, hour)),
    )
}

fn request(method: Method, uri: &str) -> Builder {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, HOST)
}

/// A mutating API request that passes the CSRF check.
fn api_post(uri: &str) -> Builder {
    request(Method::POST, uri)
        .header(header::ORIGIN, ORIGIN)
        .header("x-gtt-csrf", "1")
        .header(header::CONTENT_TYPE, "application/json")
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    json: Value,
}

impl Answer {
    fn header(&self, name: header::HeaderName) -> Option<&str> {
        self.headers.get(name).map(|value| value.to_str().unwrap())
    }

    fn code(&self) -> &str {
        self.json["code"].as_str().unwrap_or("")
    }
}

async fn send_request(router: &Router, request: Request<Body>) -> Answer {
    let response = router.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, usize::MAX).await.unwrap();
    Answer {
        status: parts.status,
        headers: parts.headers,
        json: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

/// The headers every response carries over plain HTTP, and no CORS header.
fn assert_security_headers(answer: &Answer, what: &str) {
    assert_eq!(
        answer.header(header::CONTENT_SECURITY_POLICY),
        Some(CONTENT_SECURITY_POLICY),
        "{what}"
    );
    assert_eq!(
        answer.header(header::X_CONTENT_TYPE_OPTIONS),
        Some("nosniff"),
        "{what}"
    );
    assert_eq!(
        answer.header(header::REFERRER_POLICY),
        Some("no-referrer"),
        "{what}"
    );
    assert_eq!(
        answer.header(header::STRICT_TRANSPORT_SECURITY),
        None,
        "{what}: no HSTS without TLS"
    );
    assert!(
        !answer
            .headers
            .keys()
            .any(|name| name.as_str().starts_with("access-control-")),
        "{what}: {:?}",
        answer.headers
    );
}

#[test]
fn the_csp_is_the_one_of_the_docs() {
    assert_eq!(
        CONTENT_SECURITY_POLICY,
        "default-src 'self'; img-src 'self' data:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; \
         form-action 'self'"
    );
}

#[tokio::test]
async fn every_kind_of_response_carries_the_security_headers() {
    let router = router_from(&built_state(), [203, 0, 113, 7]);
    let oversized = "x".repeat(BODY_LIMIT + 1);
    // (what, request, status, Cache-Control)
    let cases = [
        (
            "SPA index",
            request(Method::GET, "/").body(Body::empty()),
            StatusCode::OK,
            Some("no-cache"),
        ),
        (
            "client-side route",
            request(Method::GET, "/games/1").body(Body::empty()),
            StatusCode::OK,
            Some("no-cache"),
        ),
        (
            "asset",
            request(Method::GET, "/assets/app.js").body(Body::empty()),
            StatusCode::OK,
            Some("public, max-age=31536000, immutable"),
        ),
        (
            "missing asset",
            request(Method::GET, "/assets/nope.js").body(Body::empty()),
            StatusCode::NOT_FOUND,
            None,
        ),
        (
            "404 under /api",
            request(Method::GET, "/api/v1/nope").body(Body::empty()),
            StatusCode::NOT_FOUND,
            Some("no-store"),
        ),
        (
            "404 under an encoded /api",
            request(Method::GET, "//%61pi/v1/nope").body(Body::empty()),
            StatusCode::NOT_FOUND,
            Some("no-store"),
        ),
        (
            "405 of the web UI",
            request(Method::POST, "/games").body(Body::empty()),
            StatusCode::METHOD_NOT_ALLOWED,
            None,
        ),
        (
            "405 of an API route",
            request(Method::GET, "/api/v1/auth/login").body(Body::empty()),
            StatusCode::METHOD_NOT_ALLOWED,
            Some("no-store"),
        ),
        (
            "API error",
            request(Method::POST, "/api/v1/auth/login").body(Body::from("{}")),
            StatusCode::FORBIDDEN,
            Some("no-store"),
        ),
        (
            "413",
            api_post("/api/v1/auth/login")
                .header(header::CONTENT_LENGTH, oversized.len())
                .body(Body::from(oversized.clone())),
            StatusCode::PAYLOAD_TOO_LARGE,
            Some("no-store"),
        ),
    ];
    for (what, request, status, cache) in cases {
        let answer = send_request(&router, request.unwrap()).await;
        assert_eq!(answer.status, status, "{what}");
        assert_security_headers(&answer, what);
        assert_eq!(answer.header(header::CACHE_CONTROL), cache, "{what}");
    }

    // 429, from the general limiter, under /api and outside it.
    let state = state_with_general_quotas(1, 100);
    let router = router_from(&state, [203, 0, 113, 7]);
    send_request(
        &router,
        request(Method::GET, "/").body(Body::empty()).unwrap(),
    )
    .await;
    for (uri, cache) in [("/", None), ("/api/v1/server-info", Some("no-store"))] {
        let answer = send_request(
            &router,
            request(Method::GET, uri).body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS, "{uri}");
        assert_eq!(answer.code(), "rate_limited");
        assert_security_headers(&answer, uri);
        assert_eq!(answer.header(header::CACHE_CONTROL), cache, "{uri}");
    }
}

#[tokio::test]
async fn a_cors_preflight_gets_no_cors_headers() {
    let router = router_from(&built_state(), [203, 0, 113, 7]);
    for uri in ["/api/v1/auth/login", "/api/v1/me", "/"] {
        let preflight = request(Method::OPTIONS, uri)
            .header(header::ORIGIN, "https://evil.example")
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
            .header(
                header::ACCESS_CONTROL_REQUEST_HEADERS,
                "x-gtt-csrf, content-type",
            )
            .body(Body::empty())
            .unwrap();
        let answer = send_request(&router, preflight).await;
        assert!(!answer.status.is_success(), "{uri}: {}", answer.status);
        assert_security_headers(&answer, uri);
    }
}

#[tokio::test]
async fn a_body_over_the_limit_gets_413_in_the_error_shape() {
    let router = router_from(&built_state(), [203, 0, 113, 7]);
    let oversized = "x".repeat(BODY_LIMIT + 1);
    for uri in [
        "/api/v1/auth/login",
        "/api/v1/setup",
        "/api/v1/auth/register",
        "/api/v1/nope",
    ] {
        // Declared: refused before any handler runs.
        let declared = api_post(uri)
            .header(header::CONTENT_LENGTH, oversized.len())
            .body(Body::from(oversized.clone()))
            .unwrap();
        // Streamed, with no Content-Length: refused when the body is read.
        let streamed = api_post(uri)
            .body(Body::from_stream(
                Body::from(oversized.clone()).into_data_stream(),
            ))
            .unwrap();
        for (how, request) in [("declared", declared), ("streamed", streamed)] {
            if how == "streamed" && uri == "/api/v1/nope" {
                // No handler reads the body of an unknown route.
                continue;
            }
            let answer = send_request(&router, request).await;
            assert_eq!(answer.status, StatusCode::PAYLOAD_TOO_LARGE, "{uri} {how}");
            assert_eq!(answer.code(), "request.too_large", "{uri} {how}");
            assert_eq!(
                answer.header(header::CONTENT_TYPE),
                Some("application/json"),
                "{uri} {how}"
            );
            assert_security_headers(&answer, uri);
        }
    }

    // A declared length over the limit is refused even when no body follows, and on the web UI too.
    let answer = send_request(
        &router,
        request(Method::POST, "/games")
            .header(header::CONTENT_LENGTH, BODY_LIMIT + 1)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(answer.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(answer.code(), "request.too_large");
}

#[tokio::test]
async fn the_general_limiter_keys_the_client_ip_and_the_session_cookie() {
    let state = state_with_general_quotas(4, 2);
    let a = router_from(&state, [203, 0, 113, 7]);
    let b = router_from(&state, [198, 51, 100, 1]);
    let get = |cookie: Option<&str>, forged: Option<&str>| {
        let mut builder = request(Method::GET, "/");
        if let Some(cookie) = cookie {
            builder = builder.header(header::COOKIE, cookie);
        }
        if let Some(forged) = forged {
            builder = builder.header("x-forwarded-for", forged);
        }
        builder.body(Body::empty()).unwrap()
    };

    // Per cookie: two requests with the same cookie value, from any IP.
    assert_eq!(
        send_request(&a, get(Some("gtt_session=one"), None))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        send_request(&b, get(Some("gtt_session=one"), None))
            .await
            .status,
        StatusCode::OK
    );
    let answer = send_request(&b, get(Some("a=1; gtt_session=one"), None)).await;
    assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(answer.code(), "rate_limited");
    assert_eq!(answer.header(header::RETRY_AFTER), Some("3600"));
    // Another cookie value is another key. The TLS cookie name is not read over plain HTTP.
    assert_eq!(
        send_request(&b, get(Some("gtt_session=two"), None))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        send_request(&b, get(Some("__Host-gtt_session=one"), None))
            .await
            .status,
        StatusCode::OK
    );

    // Per IP: `a` has made one request. A forged X-Forwarded-For from an untrusted peer changes nothing.
    for forged in ["192.0.2.1", "192.0.2.2", "192.0.2.3"] {
        assert_eq!(
            send_request(&a, get(None, Some(forged))).await.status,
            StatusCode::OK
        );
    }
    let answer = send_request(&a, get(None, Some("192.0.2.4"))).await;
    assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(answer.code(), "rate_limited");
    assert_eq!(answer.header(header::RETRY_AFTER), Some("3600"));
    // The API too, and after the wait it lets one through.
    let answer = send_request(
        &a,
        request(Method::GET, "/api/v1/nope")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS);
    state.limits().clock().advance(Duration::from_secs(3600));
    assert_eq!(
        send_request(&a, get(None, None)).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn query_strings_never_reach_the_log() {
    let router = router_from(&built_state(), [203, 0, 113, 7]);
    let log = LogCapture::start();
    for uri in [
        "/setup?token=SECRET-SETUP-TOKEN",
        "/invite?token=SECRET-INVITE-TOKEN",
        "/api/v1/nope?token=SECRET-API-TOKEN",
    ] {
        send_request(
            &router,
            request(Method::GET, uri).body(Body::empty()).unwrap(),
        )
        .await;
    }
    let text = log.text();
    for path in ["/setup", "/invite", "/api/v1/nope"] {
        assert!(text.contains(path), "{path} was logged: {text}");
    }
    assert!(!text.contains("SECRET"), "{text}");
    assert!(!text.contains("token="), "{text}");
}

/// A request body that sends one byte, then waits `pause`, `bytes` times; on tokio's clock, so a test with paused time
/// runs at once.
struct Trickle {
    pause: Duration,
    bytes: usize,
    sleep: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
}

impl Trickle {
    fn new(pause: Duration, bytes: usize) -> Self {
        Self {
            pause,
            bytes,
            sleep: None,
        }
    }
}

impl http_body::Body for Trickle {
    type Data = axum::body::Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        if self.bytes == 0 {
            return std::task::Poll::Ready(None);
        }
        let pause = self.pause;
        let sleep = self
            .sleep
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(pause)));
        std::task::ready!(sleep.as_mut().poll(cx));
        self.sleep = None;
        self.bytes -= 1;
        std::task::Poll::Ready(Some(Ok(http_body::Frame::data(
            axum::body::Bytes::from_static(b" "),
        ))))
    }
}

#[tokio::test(start_paused = true)]
async fn a_stalled_request_body_gets_408_after_the_body_timeout() {
    let router = router_from(&built_state(), [203, 0, 113, 7]);
    let start = tokio::time::Instant::now();
    // The first byte would come after 11 s: the body timeout is 10 s.
    let request = api_post("/api/v1/auth/login")
        .body(Body::new(Trickle::new(Duration::from_secs(11), 3)))
        .unwrap();
    let answer = send_request(&router, request).await;
    assert_eq!(
        answer.status,
        StatusCode::REQUEST_TIMEOUT,
        "{}",
        answer.json
    );
    assert_eq!(answer.code(), "request.timeout");
    assert_eq!(start.elapsed(), crate::hardening::REQUEST_BODY_TIMEOUT);
    assert_security_headers(&answer, "body timeout");
}

#[tokio::test(start_paused = true)]
async fn a_request_that_takes_too_long_gets_408_after_the_request_timeout() {
    let router = router_from(&built_state(), [203, 0, 113, 7]);
    let start = tokio::time::Instant::now();
    // A byte every 9 s never trips the body timeout, but the whole request ends at 30 s.
    let request = api_post("/api/v1/auth/login")
        .body(Body::new(Trickle::new(Duration::from_secs(9), 100)))
        .unwrap();
    let answer = send_request(&router, request).await;
    assert_eq!(
        answer.status,
        StatusCode::REQUEST_TIMEOUT,
        "{}",
        answer.json
    );
    assert_eq!(answer.code(), "request.timeout");
    assert_eq!(
        answer.header(header::CONTENT_TYPE),
        Some("application/json")
    );
    assert_eq!(start.elapsed(), crate::hardening::REQUEST_TIMEOUT);
    assert_security_headers(&answer, "request timeout");
    assert_eq!(answer.header(header::CACHE_CONTROL), Some("no-store"));
}
