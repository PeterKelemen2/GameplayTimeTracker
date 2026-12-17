//! The HTTP hardening of [ADR 0039] through the router, the parts that need the database: the trusted proxy rules
//! seen by login, sessions, the CSRF check and server-info, the headers of API answers, a body just under the limit,
//! and the log of a setup request. The parts without a database are in `crate::tests::hardening`, the resolver's
//! rules in `crate::request_context`.
//!
//! [ADR 0039]: ../../../../../docs/decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md

use super::*;
use crate::{
    auth::limits::{LOGIN_PER_IP_BURST, LOGIN_PER_IP_PERIOD},
    hardening::{BODY_LIMIT, CONTENT_SECURITY_POLICY},
    testing::LogCapture,
};

const CLIENT: &str = "198.51.100.9";
const TLS_ORIGIN: &str = "https://127.0.0.1:8080";

/// A server behind a proxy: the test peer [`PEER`] and `10.0.0.0/8` are trusted.
fn behind_proxy(pool: PgPool) -> Server {
    let mut config = config();
    config.trusted_proxies = vec![
        "203.0.113.7/32".parse().unwrap(),
        "10.0.0.0/8".parse().unwrap(),
    ];
    Server::with(pool, config, hasher(4))
}

fn assert_security_headers(reply: &Reply, tls: bool) {
    let header = |name: header::HeaderName| reply.headers.get(name).map(|v| v.to_str().unwrap());
    assert_eq!(
        header(header::CONTENT_SECURITY_POLICY),
        Some(CONTENT_SECURITY_POLICY)
    );
    assert_eq!(header(header::X_CONTENT_TYPE_OPTIONS), Some("nosniff"));
    assert_eq!(header(header::REFERRER_POLICY), Some("no-referrer"));
    let hsts = header(header::STRICT_TRANSPORT_SECURITY);
    assert_eq!(hsts, tls.then_some("max-age=31536000"), "HSTS");
}

fn cache_control(reply: &Reply) -> Option<&str> {
    reply
        .headers
        .get(header::CACHE_CONTROL)
        .map(|v| v.to_str().unwrap())
}

/// The `last_ip` of every session, oldest first.
async fn session_ips(server: &Server) -> Vec<String> {
    sqlx::query_scalar("SELECT host(last_ip) FROM auth_sessions ORDER BY created_at")
        .fetch_all(server.pool())
        .await
        .unwrap()
}

fn login_body(email: &str, password: &str) -> Value {
    json!({ "email": email, "password": password })
}

db_test! {
    async fn forged_forwarding_headers_from_an_untrusted_peer_change_nothing(pool: PgPool) {
        let log = LogCapture::start();
        // The default config: no trusted proxies.
        let server = Server::with_manual_clock(pool);
        server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;

        // A new forged client IP on each attempt does not get around the per-IP login limit.
        for n in 0..LOGIN_PER_IP_BURST {
            let reply = server
                .post("/api/v1/auth/login", login_body(&format!("{n}@example.com"), "wrong password!!"))
                .header("x-forwarded-for", &format!("198.51.100.{n}"))
                .send()
                .await;
            reply.assert_error(StatusCode::UNAUTHORIZED, "auth.invalid_credentials");
        }
        let reply = server
            .post("/api/v1/auth/login", login_body("alice@example.com", PASSWORD))
            .header("x-forwarded-for", "192.0.2.200")
            .header("forwarded", "for=192.0.2.201")
            .send()
            .await;
        reply.assert_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");

        // A forged `X-Forwarded-Proto: https` does not make the request TLS: plain cookie, no HSTS, http Origin.
        server.clock().advance(LOGIN_PER_IP_PERIOD);
        let reply = server
            .post("/api/v1/auth/login", login_body("alice@example.com", PASSWORD))
            .header("x-forwarded-for", CLIENT)
            .header("x-forwarded-proto", "https")
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        let cookie = reply.set_cookie().unwrap();
        assert!(cookie.starts_with("gtt_session="), "{cookie}");
        assert!(!cookie.contains("Secure"), "{cookie}");
        assert_security_headers(&reply, false);
        assert_eq!(session_ips(&server).await, ["203.0.113.7"]);

        let reply = server.get("/api/v1/server-info").header("x-forwarded-proto", "https").send().await;
        assert_eq!(reply.json["tls"], false);
        assert_security_headers(&reply, false);

        // Many requests with forwarding headers, one warning.
        let text = log.text();
        assert_eq!(text.matches("logged once").count(), 1, "{text}");
        assert!(text.contains("GTT_TRUSTED_PROXIES"));
    }
}

db_test! {
    async fn a_trusted_proxy_sets_the_client_ip_and_the_tls_status(pool: PgPool) {
        let log = LogCapture::start();
        let server = behind_proxy(pool);
        server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        let over_tls = |call: Call| {
            call.header("x-forwarded-for", &format!("1.1.1.1, {CLIENT}"))
                .header("x-forwarded-for", "10.1.1.1")
                .header("x-forwarded-proto", "http, https")
                .origin(Some(TLS_ORIGIN))
        };

        // Over TLS the Origin must be https: the plain one fails the CSRF check.
        over_tls(server.post("/api/v1/auth/login", login_body("alice@example.com", PASSWORD)))
            .origin(Some(ORIGIN))
            .send()
            .await
            .assert_error(StatusCode::FORBIDDEN, "csrf.rejected");

        let reply = over_tls(server.post("/api/v1/auth/login", login_body("alice@example.com", PASSWORD)))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_security_headers(&reply, true);
        let cookie = reply.set_cookie().unwrap().to_owned();
        assert!(cookie.starts_with("__Host-gtt_session="), "{cookie}");
        assert!(cookie.contains("; Secure"), "{cookie}");
        assert!(cookie.contains("; Path=/"), "{cookie}");
        let value = cookie
            .strip_prefix("__Host-gtt_session=")
            .and_then(|rest| rest.split(';').next())
            .unwrap()
            .to_owned();
        // The client behind the proxies, not the proxy.
        assert_eq!(session_ips(&server).await, [CLIENT]);

        // The `__Host-` cookie is read over TLS only.
        let tls_cookie = format!("__Host-gtt_session={value}");
        let reply = over_tls(server.get("/api/v1/me")).cookie(&tls_cookie).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        server
            .get("/api/v1/me")
            .cookie(&tls_cookie)
            .header("x-forwarded-proto", "http")
            .send()
            .await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");

        let reply = server.get("/api/v1/server-info").header("x-forwarded-proto", "https").send().await;
        assert_eq!(reply.json["tls"], true);
        assert_security_headers(&reply, true);

        // Plain HTTP through the proxy: no TLS, no HSTS.
        let reply = server.get("/api/v1/server-info").header("x-forwarded-proto", "http").send().await;
        assert_eq!(reply.json["tls"], false);
        assert_security_headers(&reply, false);
        let reply = server.get("/api/v1/server-info").send().await;
        assert_eq!(reply.json["tls"], false);

        // A peer outside the list gets nothing from the same headers.
        let reply = server
            .get("/api/v1/server-info")
            .header("x-forwarded-proto", "https")
            .via(server.router_from([198, 51, 100, 50]))
            .send()
            .await;
        assert_eq!(reply.json["tls"], false);
        assert_security_headers(&reply, false);

        // Only the untrusted peer was warned about.
        assert_eq!(log.text().matches("logged once").count(), 1);
    }
}

db_test! {
    async fn api_answers_carry_the_security_headers_and_no_store(pool: PgPool) {
        let server = Server::new(pool);
        let ok = server.get("/api/v1/server-info").send().await;
        assert_eq!(ok.status, StatusCode::OK);
        let error = server.get("/api/v1/me").send().await;
        error.assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        let login = server
            .post("/api/v1/auth/login", login_body("nobody@example.com", PASSWORD))
            .send()
            .await;
        login.assert_error(StatusCode::UNAUTHORIZED, "auth.invalid_credentials");
        for reply in [&ok, &error, &login] {
            assert_security_headers(reply, false);
            assert_eq!(cache_control(reply), Some("no-store"));
            assert!(
                !reply.headers.keys().any(|name| name.as_str().starts_with("access-control-")),
                "{:?}",
                reply.headers
            );
        }

        let healthz = server.get("/healthz").send().await;
        assert_eq!(healthz.status, StatusCode::OK);
        assert_security_headers(&healthz, false);
        assert_eq!(cache_control(&healthz), Some("no-store"));
    }
}

db_test! {
    async fn a_body_just_under_the_limit_is_accepted(pool: PgPool) {
        let server = Server::new(pool);
        let mut body = login_body("nobody@example.com", "wrong password!!").to_string();
        // JSON allows whitespace: pad to the limit exactly.
        body.push_str(&" ".repeat(BODY_LIMIT - body.len()));
        assert_eq!(body.len(), BODY_LIMIT);

        let reply = server
            .call(Method::POST, "/api/v1/auth/login")
            .header("content-length", &BODY_LIMIT.to_string())
            .raw_body(Body::from(body.clone()))
            .send()
            .await;
        reply.assert_error(StatusCode::UNAUTHORIZED, "auth.invalid_credentials");

        // Streamed, without Content-Length.
        let streamed = Body::from_stream(Body::from(body).into_data_stream());
        let reply = server.call(Method::POST, "/api/v1/auth/login").raw_body(streamed).send().await;
        reply.assert_error(StatusCode::UNAUTHORIZED, "auth.invalid_credentials");
    }
}

db_test! {
    async fn a_setup_request_never_logs_its_token(pool: PgPool) {
        let server = Server::new(pool);
        let token = server.issue_setup_token().await;
        let log = LogCapture::start();
        // Once with a wrong token, once with the right one.
        let wrong = format!("{token}x");
        let reply = server
            .post("/api/v1/setup", setup_body(&wrong, "root@example.com", "root"))
            .send()
            .await;
        reply.assert_error(StatusCode::FORBIDDEN, "setup.invalid_token");
        let reply = server
            .post("/api/v1/setup", setup_body(&token, "root@example.com", "root"))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.json);

        let text = log.text();
        assert!(text.contains("/api/v1/setup"), "the request was logged: {text}");
        assert!(!text.contains(&token), "{text}");
        assert!(!text.contains(PASSWORD), "{text}");
    }
}
