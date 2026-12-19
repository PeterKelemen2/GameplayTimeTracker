//! Desktop pairing ([ADR 0043]): the consent decision, the token endpoint, the refresh rotation with its encrypted
//! grace, bearer auth, the CSRF exemption and the limits. The helpers here are used by [`super::devices`] too.
//!
//! [ADR 0043]: ../../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md

use std::time::Duration;

use axum::http::{Method, StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;
use url::Url;
use uuid::Uuid;

use super::{Call, PASSWORD, Reply, Server};
use crate::{
    auth::{
        limits::{AUTHORIZE_PER_USER_BURST, TOKEN_PER_IP_BURST, TOKEN_PER_IP_PERIOD},
        token::{SessionToken, hash_hex, random_token},
    },
    db::USER_ROLE_ID,
    oauth::{self, grace},
    testing::db_test,
};

pub(super) const REDIRECT: &str = "http://127.0.0.1:53682/cb";
/// RFC 7636 appendix B.
pub(super) const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
pub(super) const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
pub(super) const STATE: &str = "state-0123456789_abcdef";

pub(super) fn authorize_body(decision: &str) -> Value {
    json!({
        "client_id": "gtt-desktop",
        "redirect_uri": REDIRECT,
        "code_challenge": CHALLENGE,
        "code_challenge_method": "S256",
        "state": STATE,
        "device_name": "  Gaming PC ",
        "decision": decision,
    })
}

pub(super) fn code_body(code: &str, previous: Option<Uuid>) -> Value {
    let mut body = json!({
        "grant_type": "authorization_code",
        "client_id": "gtt-desktop",
        "code": code,
        "code_verifier": VERIFIER,
        "redirect_uri": REDIRECT,
        "platform": "linux",
        "client_version": "3.0.0",
    });
    if let Some(previous) = previous {
        body["previous_device_id"] = json!(previous);
    }
    body
}

pub(super) fn refresh_body(refresh: &str) -> Value {
    json!({ "grant_type": "refresh_token", "client_id": "gtt-desktop", "refresh_token": refresh })
}

fn query_param(url: &str, name: &str) -> Option<String> {
    Url::parse(url)
        .unwrap()
        .query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// The tokens of a pairing or a refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Tokens {
    pub(super) access: String,
    pub(super) refresh: String,
    pub(super) device: Uuid,
}

impl Tokens {
    pub(super) fn from_reply(reply: &Reply) -> Self {
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        Self {
            access: reply.json["access_token"].as_str().unwrap().to_owned(),
            refresh: reply.json["refresh_token"].as_str().unwrap().to_owned(),
            device: reply.json["device_id"].as_str().unwrap().parse().unwrap(),
        }
    }

    pub(super) fn session(&self) -> Uuid {
        SessionToken::parse(&self.access).unwrap().id
    }

    /// The refresh token with another secret of the right shape.
    fn forged_refresh(&self) -> String {
        format!("{}.{}", self.session(), random_token())
    }
}

impl Call {
    /// Sends `Authorization: Bearer <token>`, without a cookie, an `Origin` or the CSRF header, as the desktop does.
    pub(super) fn bearer(self, token: &str) -> Self {
        self.header("authorization", &format!("Bearer {token}"))
            .origin(None)
            .without_csrf_header()
    }
}

impl Server {
    /// A user with [`PASSWORD`], logged in. Returns the ID and the session cookie value.
    pub(super) async fn logged_in(&self, email: &str, username: &str) -> (Uuid, String) {
        let id = self.user(email, username, USER_ROLE_ID, false).await;
        (id, self.login(email, PASSWORD).await)
    }

    /// Approves a pairing on the consent page. Returns the code.
    pub(super) async fn authorize(&self, cookie: &str) -> String {
        let reply = self
            .post("/api/v1/oauth/authorize", authorize_body("approve"))
            .session(cookie)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        query_param(reply.json["redirect_to"].as_str().unwrap(), "code").unwrap()
    }

    /// A call to `/oauth/token`, as the desktop sends it: no cookie, no `Origin`, no CSRF header.
    pub(super) fn token(&self, body: Value) -> Call {
        self.call(Method::POST, "/oauth/token")
            .json(body)
            .origin(None)
            .without_csrf_header()
    }

    pub(super) async fn exchange(&self, code: &str, previous: Option<Uuid>) -> Reply {
        self.token(code_body(code, previous)).send().await
    }

    /// Authorizes and exchanges: a paired device.
    pub(super) async fn pair(&self, cookie: &str, previous: Option<Uuid>) -> Tokens {
        let code = self.authorize(cookie).await;
        Tokens::from_reply(&self.exchange(&code, previous).await)
    }

    pub(super) async fn refresh(&self, refresh: &str) -> Reply {
        self.token(refresh_body(refresh)).send().await
    }

    async fn session_revoked(&self, session: Uuid) -> bool {
        sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM auth_sessions WHERE id = $1")
            .bind(session)
            .fetch_one(self.pool())
            .await
            .unwrap()
    }

    pub(super) async fn device_revoked(&self, device: Uuid) -> bool {
        sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM devices WHERE id = $1")
            .bind(device)
            .fetch_one(self.pool())
            .await
            .unwrap()
    }

    /// `true` when the access token still works.
    pub(super) async fn bearer_works(&self, access: &str) -> bool {
        let reply = self.get("/api/v1/devices/me").bearer(access).send().await;
        match reply.status {
            StatusCode::OK => true,
            StatusCode::UNAUTHORIZED => false,
            other => panic!("unexpected {other}: {}", reply.json),
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The consent decision

db_test! {
    async fn pairing_creates_a_device_and_a_ninety_day_session(pool: PgPool) {
        let server = Server::new(pool);
        let (alice, cookie) = server.logged_in("alice@example.com", "alice").await;

        let reply = server.post("/api/v1/oauth/authorize", authorize_body("approve")).session(&cookie).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        let redirect_to = reply.json["redirect_to"].as_str().unwrap();
        assert!(redirect_to.starts_with(&format!("{REDIRECT}?code=")), "{redirect_to}");
        assert_eq!(query_param(redirect_to, "state").as_deref(), Some(STATE));
        let code = query_param(redirect_to, "code").unwrap();
        assert_eq!(code.len(), 43);
        // Only the hash is stored.
        let stored: String = sqlx::query_scalar("SELECT code_hash FROM oauth_authorization_codes")
            .fetch_one(server.pool())
            .await
            .unwrap();
        assert_eq!(stored, hash_hex(&code));

        let reply = server.exchange(&code, None).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(reply.headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
        assert_eq!(reply.json["token_type"], "Bearer");
        assert_eq!(reply.json["expires_in"], 900);
        assert_eq!(reply.json["user"], json!({ "id": alice, "username": "alice", "display_name": null }));
        let tokens = Tokens::from_reply(&reply);
        assert_eq!(SessionToken::parse(&tokens.refresh).unwrap().id, tokens.session());
        assert_ne!(tokens.access, tokens.refresh);

        let (kind, device, days, access_minutes): (String, Uuid, f64, f64) = sqlx::query_as(
            "SELECT session_type, device_id,
                    extract(epoch FROM expires_at - now())::float8 / 86400,
                    extract(epoch FROM access_expires_at - now())::float8 / 60
             FROM auth_sessions WHERE id = $1",
        )
        .bind(tokens.session())
        .fetch_one(server.pool())
        .await
        .unwrap();
        assert_eq!((kind.as_str(), device), ("device", tokens.device));
        assert!((89.99..=90.0).contains(&days), "{days}");
        assert!((14.9..=15.0).contains(&access_minutes), "{access_minutes}");

        let me = server.get("/api/v1/devices/me").bearer(&tokens.access).send().await;
        assert_eq!(me.status, StatusCode::OK, "{}", me.json);
        assert_eq!(me.json["id"], json!(tokens.device));
        assert_eq!(me.json["name"], "Gaming PC");
        assert_eq!(me.json["platform"], "linux");
        assert_eq!(me.json["client_version"], "3.0.0");
        assert_eq!(me.json["can_upload"], true);
        assert_eq!(me.json["revoked_at"], Value::Null);
        // GET /api/v1/me takes either.
        let me = server.get("/api/v1/me").bearer(&tokens.access).send().await;
        assert_eq!(me.json["id"], json!(alice));

        let audit = server.audit().await;
        let pair = audit.iter().find(|row| row.action == "device.pair").unwrap();
        assert_eq!(pair.actor_user_id, Some(alice));
        assert_eq!((pair.target_type.as_deref(), pair.target_id), (Some("device"), Some(tokens.device)));
        assert_eq!(pair.details(), json!({ "name": "Gaming PC", "platform": "linux", "client_version": "3.0.0" }));
        assert_eq!(pair.ip.as_deref(), Some("203.0.113.7"));
        assert!(!pair.details.contains(&code));
    }
}

db_test! {
    async fn a_denial_redirects_with_access_denied_and_creates_no_code(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        let mut body = authorize_body("deny");
        // The name is not checked for a denial.
        body["device_name"] = json!("");
        let reply = server.post("/api/v1/oauth/authorize", body).session(&cookie).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(reply.json["redirect_to"], format!("{REDIRECT}?error=access_denied&state={STATE}"));
        assert_eq!(server.count("SELECT count(*) FROM oauth_authorization_codes").await, 0);
    }
}

db_test! {
    async fn the_consent_decision_checks_every_field_and_never_redirects_on_error(pool: PgPool) {
        // Each request moves the clock past the per-user limit.
        let server = Server::with_manual_clock(pool);
        let post = |body: Value, cookie: &str| {
            server.clock().advance(Duration::from_secs(6));
            server.post("/api/v1/oauth/authorize", body).session(cookie)
        };
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        for (field, value, code) in [
            ("client_id", json!("other"), "validation.invalid_body"),
            ("redirect_uri", json!("http://localhost:53682/cb"), "validation.invalid_body"),
            ("redirect_uri", json!("http://127.0.0.1:0/cb"), "validation.invalid_body"),
            ("redirect_uri", json!("http://127.0.0.1:65536/cb"), "validation.invalid_body"),
            ("redirect_uri", json!("http://127.0.0.1:053682/cb"), "validation.invalid_body"),
            ("redirect_uri", json!("http://127.0.0.1:53682/cb?x=1"), "validation.invalid_body"),
            ("redirect_uri", json!("http://127.0.0.1:53682/cb#x"), "validation.invalid_body"),
            ("redirect_uri", json!("http://u@127.0.0.1:53682/cb"), "validation.invalid_body"),
            ("redirect_uri", json!("https://evil.example/cb"), "validation.invalid_body"),
            ("code_challenge_method", json!("plain"), "validation.invalid_body"),
            ("code_challenge", json!("short"), "validation.invalid_body"),
            ("state", json!("too-short"), "validation.invalid_body"),
            ("state", json!("not base64url !!!!!"), "validation.invalid_body"),
            ("device_name", json!(" "), "validation.required"),
            ("device_name", json!("a".repeat(65)), "validation.display_name_too_long"),
            ("device_name", json!("PC\u{202e}"), "validation.display_name_invalid"),
        ] {
            let mut body = authorize_body("approve");
            body[field] = value.clone();
            let reply = post(body, &cookie).send().await;
            reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
            assert_eq!(reply.json["details"], json!({ field: code }), "{field} = {value}");
            assert!(reply.json.get("redirect_to").is_none());
        }
        // [::1] works too.
        let mut body = authorize_body("approve");
        body["redirect_uri"] = json!("http://[::1]:1/cb");
        let reply = post(body, &cookie).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert!(reply.json["redirect_to"].as_str().unwrap().starts_with("http://[::1]:1/cb?code="));
        // Unknown fields (response_type) are a body error.
        let mut body = authorize_body("approve");
        body["response_type"] = json!("code");
        post(body, &cookie).send().await
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        assert_eq!(server.count("SELECT count(*) FROM oauth_authorization_codes").await, 1);
    }
}

db_test! {
    async fn the_consent_decision_needs_a_cookie_the_csrf_check_and_no_pending_password_change(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        server.post("/api/v1/oauth/authorize", authorize_body("approve")).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        server.post("/api/v1/oauth/authorize", authorize_body("approve")).session(&cookie).without_csrf_header().send().await
            .assert_error(StatusCode::FORBIDDEN, "csrf.rejected");
        // A desktop's token cannot approve a pairing: the route takes no bearer token, so the CSRF check applies, and
        // with the check passed the token is still no session.
        let tokens = server.pair(&cookie, None).await;
        server.post("/api/v1/oauth/authorize", authorize_body("approve")).bearer(&tokens.access).send().await
            .assert_error(StatusCode::FORBIDDEN, "csrf.rejected");
        server.post("/api/v1/oauth/authorize", authorize_body("approve")).bearer(&tokens.access)
            .origin(Some(super::ORIGIN)).header("x-gtt-csrf", "1").send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");

        server.user("temp@example.com", "temp", USER_ROLE_ID, true).await;
        let temp = server.login("temp@example.com", PASSWORD).await;
        server.post("/api/v1/oauth/authorize", authorize_body("approve")).session(&temp).send().await
            .assert_error(StatusCode::FORBIDDEN, "auth.password_change_required");
    }
}

db_test! {
    async fn the_consent_decision_is_limited_to_ten_a_minute_per_user(pool: PgPool) {
        let server = Server::with_manual_clock(pool);
        let (_, alice) = server.logged_in("alice@example.com", "alice").await;
        let (_, bob) = server.logged_in("bob@example.com", "bob").await;
        for _ in 0..AUTHORIZE_PER_USER_BURST {
            server.authorize(&alice).await;
        }
        let reply = server.post("/api/v1/oauth/authorize", authorize_body("approve")).session(&alice).send().await;
        reply.assert_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
        assert_eq!(reply.headers.get(header::RETRY_AFTER).unwrap(), "6");
        server.authorize(&bob).await;
        server.clock().advance(Duration::from_secs(6));
        server.authorize(&alice).await;
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The code exchange

db_test! {
    async fn a_reused_code_revokes_the_first_session_and_its_device(pool: PgPool) {
        let server = Server::new(pool);
        let (alice, cookie) = server.logged_in("alice@example.com", "alice").await;
        let code = server.authorize(&cookie).await;
        let tokens = Tokens::from_reply(&server.exchange(&code, None).await);
        assert!(server.bearer_works(&tokens.access).await);

        let again = server.exchange(&code, None).await;
        again.assert_error(StatusCode::BAD_REQUEST, "oauth.invalid_grant");
        assert!(!server.bearer_works(&tokens.access).await);
        assert!(server.session_revoked(tokens.session()).await);
        assert!(server.device_revoked(tokens.device).await);
        server.refresh(&tokens.refresh).await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");
        assert_eq!(server.count("SELECT count(*) FROM devices").await, 1);

        let audit = server.audit().await;
        let reuse = audit.iter().find(|row| row.action == "device.code_reuse").unwrap();
        assert_eq!(reuse.actor_user_id, None);
        assert_eq!(reuse.target_id, Some(tokens.device));
        assert_eq!(reuse.details(), json!({ "user_id": alice, "session_id": tokens.session() }));
        assert!(!reuse.details.contains(&code));
    }
}

db_test! {
    async fn an_expired_or_unknown_code_is_refused_and_revokes_nothing(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        let tokens = server.pair(&cookie, None).await;

        let code = server.authorize(&cookie).await;
        sqlx::query("UPDATE oauth_authorization_codes SET expires_at = now() - interval '1 second' WHERE used_at IS NULL")
            .execute(server.pool())
            .await
            .unwrap();
        server.exchange(&code, None).await.assert_error(StatusCode::BAD_REQUEST, "oauth.invalid_grant");
        server.exchange(&random_token(), None).await.assert_error(StatusCode::BAD_REQUEST, "oauth.invalid_grant");
        server.exchange("x", None).await.assert_error(StatusCode::BAD_REQUEST, "oauth.invalid_grant");

        assert!(server.bearer_works(&tokens.access).await);
        assert_eq!(server.count("SELECT count(*) FROM devices").await, 1);
        assert_eq!(server.count("SELECT count(*) FROM audit_log WHERE action = 'device.code_reuse'").await, 0);
    }
}

db_test! {
    async fn a_wrong_verifier_or_redirect_burns_the_code(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;

        let code = server.authorize(&cookie).await;
        let mut body = code_body(&code, None);
        body["code_verifier"] = json!("A".repeat(43));
        server.token(body).send().await.assert_error(StatusCode::BAD_REQUEST, "oauth.invalid_grant");
        // The right verifier comes too late: the code is used, and it made no session.
        server.exchange(&code, None).await.assert_error(StatusCode::BAD_REQUEST, "oauth.invalid_grant");

        let code = server.authorize(&cookie).await;
        let mut body = code_body(&code, None);
        body["redirect_uri"] = json!("http://127.0.0.1:53683/cb");
        server.token(body).send().await.assert_error(StatusCode::BAD_REQUEST, "oauth.invalid_grant");
        server.exchange(&code, None).await.assert_error(StatusCode::BAD_REQUEST, "oauth.invalid_grant");

        assert_eq!(server.count("SELECT count(*) FROM devices").await, 0);
        assert_eq!(server.count("SELECT count(*) FROM auth_sessions WHERE session_type = 'device'").await, 0);
        assert_eq!(server.count("SELECT count(*) FROM oauth_authorization_codes WHERE used_at IS NULL").await, 0);

        // A malformed verifier is a field error, and does not touch the code.
        let code = server.authorize(&cookie).await;
        let mut body = code_body(&code, None);
        body["code_verifier"] = json!("short");
        let reply = server.token(body).send().await;
        reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        assert_eq!(reply.json["details"], json!({ "code_verifier": "validation.invalid_body" }));
        Tokens::from_reply(&server.exchange(&code, None).await);
    }
}

db_test! {
    async fn the_token_endpoint_reads_the_grant_type_first(pool: PgPool) {
        let server = Server::new(pool);
        for body in [
            json!({ "grant_type": "password", "username": "x" }),
            json!({ "grant_type": "client_credentials" }),
            json!({ "grant_type": 5 }),
        ] {
            let reply = server.token(body).send().await;
            reply.assert_error(StatusCode::BAD_REQUEST, "oauth.unsupported_grant_type");
            assert_eq!(reply.headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
        }
        let reply = server.token(json!({ "client_id": "gtt-desktop" })).send().await;
        reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        assert_eq!(reply.json["details"], json!({ "grant_type": "validation.required" }));
        server.token(json!([1])).send().await.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        server.call(Method::POST, "/oauth/token").origin(None).without_csrf_header()
            .raw_body(axum::body::Body::from("grant_type=refresh_token")).send().await
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        // A known grant with an unknown field or a wrong client.
        let mut body = refresh_body("a.b");
        body["scope"] = json!("all");
        server.token(body).send().await.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        let mut body = refresh_body("a.b");
        body["client_id"] = json!("other");
        server.token(body).send().await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_client");
        let mut body = code_body("c", None);
        body["client_id"] = json!("other");
        server.token(body).send().await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_client");
        let mut body = code_body("c", None);
        body["client_version"] = json!("3.0 beta");
        server.token(body).send().await.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        // Another method is not allowed.
        assert_eq!(server.call(Method::PUT, "/oauth/token").send().await.status, StatusCode::METHOD_NOT_ALLOWED);
    }
}

db_test! {
    async fn the_token_endpoint_ignores_cookies(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        let code = server.authorize(&cookie).await;
        // A cookie and a cross-site Origin change nothing: there is no CSRF check and no cookie auth here.
        let reply = server.token(code_body(&code, None)).session(&cookie).origin(Some("http://evil.example")).send().await;
        Tokens::from_reply(&reply);
        assert!(reply.set_cookie().is_none());
    }
}

db_test! {
    async fn the_token_endpoint_allows_thirty_requests_per_ip_in_five_minutes(pool: PgPool) {
        let server = Server::with_manual_clock(pool);
        for _ in 0..TOKEN_PER_IP_BURST {
            server.refresh("junk").await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");
        }
        let reply = server.refresh("junk").await;
        reply.assert_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
        assert_eq!(reply.headers.get(header::RETRY_AFTER).unwrap(), "10");
        // Another IP has its own budget.
        server.token(refresh_body("junk")).via(server.router_from([198, 51, 100, 1])).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");
        server.clock().advance(TOKEN_PER_IP_PERIOD);
        server.refresh("junk").await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The refresh rotation

db_test! {
    async fn a_refresh_rotates_both_tokens(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        let first = server.pair(&cookie, None).await;
        sqlx::query("UPDATE auth_sessions SET expires_at = now() + interval '1 day' WHERE id = $1")
            .bind(first.session())
            .execute(server.pool())
            .await
            .unwrap();

        let reply = server.refresh(&first.refresh).await;
        assert_eq!(reply.headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
        assert_eq!(reply.json["expires_in"], 900);
        let second = Tokens::from_reply(&reply);
        assert_eq!((second.session(), second.device), (first.session(), first.device));
        assert_ne!(second.access, first.access);
        assert_ne!(second.refresh, first.refresh);
        assert!(server.bearer_works(&second.access).await);
        assert!(!server.bearer_works(&first.access).await);

        // The sliding 90 days start again, and the old secret is the previous hash.
        let (days, current, previous): (f64, String, String) = sqlx::query_as(
            "SELECT extract(epoch FROM expires_at - now())::float8 / 86400, refresh_token_hash, previous_refresh_token_hash
             FROM auth_sessions WHERE id = $1",
        )
        .bind(first.session())
        .fetch_one(server.pool())
        .await
        .unwrap();
        assert!(days > 89.99, "{days}");
        assert_eq!(current, SessionToken::parse(&second.refresh).unwrap().secret_hash());
        assert_eq!(previous, SessionToken::parse(&first.refresh).unwrap().secret_hash());
    }
}

db_test! {
    /// (a) A lost answer retried within the grace gets the same pair, and nothing rotates again.
    async fn a_retry_within_the_grace_returns_the_identical_pair(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        let first = server.pair(&cookie, None).await;
        let second = Tokens::from_reply(&server.refresh(&first.refresh).await);
        let hashes = || async {
            sqlx::query_as::<_, (String, String)>(
                "SELECT refresh_token_hash, token_hash FROM auth_sessions WHERE id = $1",
            )
            .bind(first.session())
            .fetch_one(server.pool())
            .await
            .unwrap()
        };
        let before = hashes().await;

        for _ in 0..2 {
            let retry = server.refresh(&first.refresh).await;
            assert_eq!(Tokens::from_reply(&retry), second);
            let expires_in = retry.json["expires_in"].as_u64().unwrap();
            assert!((890..=900).contains(&expires_in), "{expires_in}");
        }
        assert_eq!(hashes().await, before);
        assert!(server.bearer_works(&second.access).await);
        // The new refresh token still rotates.
        let third = Tokens::from_reply(&server.refresh(&second.refresh).await);
        assert_ne!(third, second);
        assert!(!server.session_revoked(first.session()).await);
    }
}

db_test! {
    /// (b) The old token after the grace was replayed: the session and the device are revoked.
    async fn a_replay_after_the_grace_revokes_the_session_and_the_device(pool: PgPool) {
        let server = Server::new(pool);
        let (alice, cookie) = server.logged_in("alice@example.com", "alice").await;
        let first = server.pair(&cookie, None).await;
        let second = Tokens::from_reply(&server.refresh(&first.refresh).await);
        sqlx::query("UPDATE auth_sessions SET refresh_rotated_at = now() - interval '121 seconds' WHERE id = $1")
            .bind(first.session())
            .execute(server.pool())
            .await
            .unwrap();

        server.refresh(&first.refresh).await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");
        assert!(server.session_revoked(first.session()).await);
        assert!(server.device_revoked(first.device).await);
        assert!(!server.bearer_works(&second.access).await);
        server.refresh(&second.refresh).await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");

        let audit = server.audit().await;
        let replay: Vec<_> = audit.iter().filter(|row| row.action == "device.token_replay").collect();
        assert_eq!(replay.len(), 1);
        assert_eq!(replay[0].actor_user_id, None);
        assert_eq!(replay[0].target_id, Some(first.device));
        assert_eq!(replay[0].details(), json!({ "user_id": alice, "session_id": first.session() }));
        assert!(!replay[0].details.contains(&first.refresh));
    }
}

db_test! {
    /// (c) A made-up secret with a real session ID is refused and revokes nothing.
    async fn a_random_secret_with_a_valid_session_id_revokes_nothing(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        let first = server.pair(&cookie, None).await;

        server.refresh(&first.forged_refresh()).await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");
        assert!(!server.session_revoked(first.session()).await);
        assert!(server.bearer_works(&first.access).await);
        let second = Tokens::from_reply(&server.refresh(&first.refresh).await);

        // After a rotation too, also past the grace: neither hash matches, nothing happens.
        sqlx::query("UPDATE auth_sessions SET refresh_rotated_at = now() - interval '1 hour' WHERE id = $1")
            .bind(first.session())
            .execute(server.pool())
            .await
            .unwrap();
        server.refresh(&first.forged_refresh()).await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");
        // The access token as a refresh token is no refresh token either.
        server.refresh(&second.access).await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");
        assert!(!server.session_revoked(first.session()).await);
        assert!(server.bearer_works(&second.access).await);
        Tokens::from_reply(&server.refresh(&second.refresh).await);
        assert_eq!(server.count("SELECT count(*) FROM audit_log WHERE action = 'device.token_replay'").await, 0);
    }
}

db_test! {
    /// (d) Two refreshes with the same token at once: one rotation, and both callers get the same pair. A third
    /// connection holds the session row, so both requests read the current hash and then race on the swap.
    async fn two_concurrent_refreshes_rotate_once_and_get_the_same_pair(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        let first = server.pair(&cookie, None).await;

        let mut lock = server.pool().begin().await.unwrap();
        sqlx::query("SELECT 1 FROM auth_sessions WHERE id = $1 FOR UPDATE")
            .bind(first.session())
            .execute(&mut *lock)
            .await
            .unwrap();
        let spawn = |refresh: String| {
            let call = server.token(refresh_body(&refresh));
            tokio::spawn(async move { call.send().await })
        };
        let a = spawn(first.refresh.clone());
        let b = spawn(first.refresh.clone());
        // Both requests get to their swap and wait for the row.
        let waiting = || async {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND datname = current_database()",
            )
            .fetch_one(server.pool())
            .await
            .unwrap()
        };
        for _ in 0..200 {
            if waiting().await >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(waiting().await, 2, "both refreshes wait on the swap");
        lock.commit().await.unwrap();

        let (a, b) = (a.await.unwrap(), b.await.unwrap());
        let (a, b) = (Tokens::from_reply(&a), Tokens::from_reply(&b));
        assert_eq!(a, b);
        assert_ne!(a.refresh, first.refresh);
        let (current, previous): (String, String) = sqlx::query_as(
            "SELECT refresh_token_hash, previous_refresh_token_hash FROM auth_sessions WHERE id = $1",
        )
        .bind(first.session())
        .fetch_one(server.pool())
        .await
        .unwrap();
        assert_eq!(current, SessionToken::parse(&a.refresh).unwrap().secret_hash());
        assert_eq!(previous, SessionToken::parse(&first.refresh).unwrap().secret_hash());
        assert_eq!(server.count("SELECT count(*) FROM oauth_refresh_grace").await, 1);
        assert!(server.bearer_works(&a.access).await);
        assert!(!server.session_revoked(first.session()).await);
    }
}

db_test! {
    async fn the_grace_row_holds_no_token_and_opens_only_with_the_old_secret(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        let first = server.pair(&cookie, None).await;
        let second = Tokens::from_reply(&server.refresh(&first.refresh).await);

        let (replaced_hash, nonce, ciphertext, seconds): (String, Vec<u8>, Vec<u8>, f64) = sqlx::query_as(
            "SELECT replaced_hash, nonce, ciphertext, extract(epoch FROM expires_at - created_at)::float8
             FROM oauth_refresh_grace WHERE session_id = $1",
        )
        .bind(first.session())
        .fetch_one(server.pool())
        .await
        .unwrap();
        let old = SessionToken::parse(&first.refresh).unwrap();
        assert_eq!(replaced_hash, old.secret_hash());
        assert_eq!(nonce.len(), grace::NONCE_BYTES);
        assert_eq!(seconds, 120.0);
        // No token, secret or hash of the new pair is in the row's bytes.
        let row_bytes = [replaced_hash.as_bytes(), &nonce, &ciphertext].concat();
        for token in [&second.access, &second.refresh, &first.refresh] {
            let secret = SessionToken::parse(token).unwrap().secret;
            for needle in [secret.as_bytes(), token.as_bytes(), hash_hex(&secret).as_bytes()] {
                if needle == replaced_hash.as_bytes() {
                    continue;
                }
                assert!(!row_bytes.windows(needle.len()).any(|w| w == needle), "the row holds {token}");
            }
        }
        // Only the old secret opens it.
        let pair = grace::open(&old.secret, first.session(), &replaced_hash, &nonce, &ciphertext).unwrap();
        assert_eq!((pair.access_token.as_str(), pair.refresh_token.as_str()), (second.access.as_str(), second.refresh.as_str()));
        let new = SessionToken::parse(&second.refresh).unwrap();
        assert!(grace::open(&new.secret, first.session(), &replaced_hash, &nonce, &ciphertext).is_none());
        assert!(grace::open(&random_token(), first.session(), &replaced_hash, &nonce, &ciphertext).is_none());

        // A grace row that does not open is a 401 that revokes nothing.
        sqlx::query("UPDATE oauth_refresh_grace SET ciphertext = '\\x00'::bytea || ciphertext")
            .execute(server.pool())
            .await
            .unwrap();
        server.refresh(&first.refresh).await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");
        assert!(!server.session_revoked(first.session()).await);
        assert!(server.bearer_works(&second.access).await);
    }
}

db_test! {
    async fn a_refresh_needs_a_live_device_session_and_an_active_user(pool: PgPool) {
        let server = Server::new(pool);
        let (alice, cookie) = server.logged_in("alice@example.com", "alice").await;

        // An expired session.
        let tokens = server.pair(&cookie, None).await;
        sqlx::query("UPDATE auth_sessions SET expires_at = now() - interval '1 second' WHERE id = $1")
            .bind(tokens.session())
            .execute(server.pool())
            .await
            .unwrap();
        server.refresh(&tokens.refresh).await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");

        // A web session's cookie token is no refresh token.
        server.refresh(&cookie).await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");

        // A disabled user.
        let tokens = server.pair(&cookie, None).await;
        sqlx::query("UPDATE users SET is_active = false WHERE id = $1").bind(alice).execute(server.pool()).await.unwrap();
        server.refresh(&tokens.refresh).await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");
        assert!(!server.bearer_works(&tokens.access).await);
        assert!(!server.session_revoked(tokens.session()).await, "a refused refresh changes nothing");
    }
}

db_test! {
    async fn the_cleanup_deletes_expired_grace_rows_and_day_old_codes(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        let first = server.pair(&cookie, None).await;
        server.refresh(&first.refresh).await;
        let other = server.pair(&cookie, None).await;
        server.refresh(&other.refresh).await;
        server.authorize(&cookie).await;
        sqlx::query("UPDATE oauth_refresh_grace SET expires_at = now() - interval '1 second' WHERE session_id = $1")
            .bind(first.session())
            .execute(server.pool())
            .await
            .unwrap();
        // Three codes: two used ones from the pairings, one open. One of each age.
        sqlx::query(
            "UPDATE oauth_authorization_codes SET expires_at = now() - interval '25 hours'
             WHERE session_id = $1",
        )
        .bind(first.session())
        .execute(server.pool())
        .await
        .unwrap();
        sqlx::query(
            "UPDATE oauth_authorization_codes SET expires_at = now() - interval '23 hours'
             WHERE session_id = $1",
        )
        .bind(other.session())
        .execute(server.pool())
        .await
        .unwrap();

        assert_eq!(oauth::cleanup(server.pool()).await.unwrap(), (1, 1));
        assert_eq!(server.count("SELECT count(*) FROM oauth_refresh_grace").await, 1);
        assert_eq!(server.count("SELECT count(*) FROM oauth_authorization_codes").await, 2);
        assert_eq!(oauth::cleanup(server.pool()).await.unwrap(), (0, 0));
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Bearer auth and the CSRF exemption

db_test! {
    async fn an_expired_access_token_gets_token_expired_and_a_refresh_fixes_it(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        let tokens = server.pair(&cookie, None).await;
        sqlx::query("UPDATE auth_sessions SET access_expires_at = now() - interval '1 second' WHERE id = $1")
            .bind(tokens.session())
            .execute(server.pool())
            .await
            .unwrap();
        server.get("/api/v1/devices/me").bearer(&tokens.access).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.token_expired");
        server.get("/api/v1/me").bearer(&tokens.access).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.token_expired");
        // A wrong secret is never "expired".
        server.get("/api/v1/devices/me").bearer(&tokens.forged_refresh()).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        // The refresh token is no access token.
        server.get("/api/v1/devices/me").bearer(&tokens.refresh).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        for junk in ["junk", "", "a.b"] {
            server.get("/api/v1/devices/me").bearer(junk).send().await
                .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        }
        let fresh = Tokens::from_reply(&server.refresh(&tokens.refresh).await);
        assert!(server.bearer_works(&fresh.access).await);
    }
}

db_test! {
    async fn a_bearer_token_is_refused_on_cookie_only_routes(pool: PgPool) {
        let server = Server::new(pool);
        let (_, admin) = server.admin().await;
        let tokens = server.pair(&admin, None).await;
        for (method, uri, body) in [
            (Method::GET, "/api/v1/admin/users", None),
            (Method::GET, "/api/v1/admin/invites", None),
            (Method::PUT, "/api/v1/admin/settings/registration", Some(json!({ "mode": "open" }))),
            (Method::PATCH, "/api/v1/me", Some(json!({ "display_name": "X" }))),
            (Method::POST, "/api/v1/me/password", Some(json!({ "current_password": PASSWORD, "new_password": "another long password" }))),
            (Method::GET, "/api/v1/me/sessions", None),
            (Method::POST, "/api/v1/auth/logout", None),
            (Method::GET, "/api/v1/devices", None),
            (Method::DELETE, &format!("/api/v1/devices/{}", tokens.device), None),
        ] {
            let call = |csrf: bool| {
                let mut call = server.call(method.clone(), uri).bearer(&tokens.access);
                if csrf {
                    call = call.origin(Some(super::ORIGIN)).header("x-gtt-csrf", "1");
                }
                if let Some(body) = &body {
                    call = call.json(body.clone());
                }
                call
            };
            // These routes take no bearer token, so a mutating request gets the CSRF check first.
            if method != Method::GET {
                call(false).send().await.assert_error(StatusCode::FORBIDDEN, "csrf.rejected");
            }
            let reply = call(true).send().await;
            reply.assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
            assert!(!reply.clears_cookie(), "{method} {uri}");
        }
        assert!(server.bearer_works(&tokens.access).await);
        assert_eq!(server.count("SELECT count(*) FROM server_settings WHERE key = 'registration_mode'").await, 0);
        // A cookie is no bearer token either.
        server.get("/api/v1/devices/me").session(&admin).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
    }
}

db_test! {
    async fn a_bearer_request_without_a_cookie_skips_the_csrf_check(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        let tokens = server.pair(&cookie, None).await;

        // Bearer and a cookie: the check applies, and fails without the header.
        server.delete("/api/v1/devices/me").bearer(&tokens.access).session(&cookie).send().await
            .assert_error(StatusCode::FORBIDDEN, "csrf.rejected");
        // A made-up bearer header does not exempt a cookie request.
        server.delete(&format!("/api/v1/devices/{}", tokens.device)).bearer("made-up").session(&cookie).send().await
            .assert_error(StatusCode::FORBIDDEN, "csrf.rejected");
        assert!(!server.device_revoked(tokens.device).await);

        // Bearer only: no Origin, no CSRF header, and it passes.
        let reply = server.delete("/api/v1/devices/me").bearer(&tokens.access).send().await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.json);
        assert!(server.device_revoked(tokens.device).await);
    }
}

db_test! {
    async fn a_made_up_bearer_header_does_not_exempt_routes_that_take_no_bearer_token(pool: PgPool) {
        // A page reached through DNS rebinding (ADR 0042 L3) sends its own `Origin`, the CSRF header and a made-up
        // bearer header, without a cookie. Only the bearer routes are exempt; everywhere else it is `403`.
        let server = Server::new(pool);
        let setup_token = server.issue_setup_token().await;
        let evil = |call: Call| call.bearer("made-up").origin(Some("http://evil.example")).header("x-gtt-csrf", "1");
        for (uri, body) in [
            ("/api/v1/setup", super::setup_body(&setup_token, "eve@example.com", "eve")),
            ("/api/v1/auth/login", json!({ "email": "eve@example.com", "password": PASSWORD })),
            ("/api/v1/auth/register", json!({ "email": "eve@example.com", "username": "eve", "password": PASSWORD })),
            ("/api/v1/auth/logout", json!({})),
            ("/api/v1/oauth/authorize", authorize_body("approve")),
        ] {
            evil(server.post(uri, body.clone())).send().await
                .assert_error(StatusCode::FORBIDDEN, "csrf.rejected");
            // No `Origin` at all: the same.
            server.post(uri, body).bearer("made-up").send().await
                .assert_error(StatusCode::FORBIDDEN, "csrf.rejected");
        }
        assert_eq!(server.count("SELECT count(*) FROM users").await, 0);

        // A cookie-only method on a path that also takes a bearer token for `GET`.
        evil(server.patch("/api/v1/me", json!({ "display_name": "X" }))).send().await
            .assert_error(StatusCode::FORBIDDEN, "csrf.rejected");

        // A real bearer route still works without `Origin` and without the CSRF header.
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        let tokens = server.pair(&cookie, None).await;
        let reply = server.post("/api/v1/sessions:delete", json!({ "local_session_ids": [] }))
            .bearer(&tokens.access).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        let reply = server.delete("/api/v1/devices/me").bearer(&tokens.access).send().await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.json);
    }
}

db_test! {
    async fn must_change_password_is_refused_on_bearer_routes(pool: PgPool) {
        let server = Server::new(pool);
        let (alice, cookie) = server.logged_in("alice@example.com", "alice").await;
        let tokens = server.pair(&cookie, None).await;
        sqlx::query("UPDATE users SET must_change_password = true WHERE id = $1")
            .bind(alice)
            .execute(server.pool())
            .await
            .unwrap();
        server.get("/api/v1/devices/me").bearer(&tokens.access).send().await
            .assert_error(StatusCode::FORBIDDEN, "auth.password_change_required");
        server.delete("/api/v1/devices/me").bearer(&tokens.access).send().await
            .assert_error(StatusCode::FORBIDDEN, "auth.password_change_required");
        server.get("/api/v1/me").bearer(&tokens.access).send().await
            .assert_error(StatusCode::FORBIDDEN, "auth.password_change_required");
        // The cookie may still read /me, to show the change form.
        let me = server.get("/api/v1/me").session(&cookie).send().await;
        assert_eq!(me.status, StatusCode::OK, "{}", me.json);
        assert_eq!(me.json["must_change_password"], true);
    }
}

db_test! {
    async fn bearer_use_is_recorded_at_most_every_five_minutes(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        let tokens = server.pair(&cookie, None).await;
        let set = |minutes: i32| {
            let pool = server.pool().clone();
            let (session, device) = (tokens.session(), tokens.device);
            async move {
                sqlx::query(
                    "UPDATE auth_sessions SET last_used_at = now() - make_interval(mins => $2), last_ip = NULL WHERE id = $1",
                )
                .bind(session)
                .bind(minutes)
                .execute(&pool)
                .await
                .unwrap();
                sqlx::query("UPDATE devices SET last_seen = now() - make_interval(mins => $2) WHERE id = $1")
                    .bind(device)
                    .bind(minutes)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
        };
        let ages = || async {
            sqlx::query_as::<_, (f64, f64, Option<String>)>(
                "SELECT extract(epoch FROM now() - s.last_used_at)::float8 / 60,
                        extract(epoch FROM now() - d.last_seen)::float8 / 60,
                        host(s.last_ip)
                 FROM auth_sessions s JOIN devices d ON d.id = s.device_id WHERE s.id = $1",
            )
            .bind(tokens.session())
            .fetch_one(server.pool())
            .await
            .unwrap()
        };

        set(4).await;
        assert!(server.bearer_works(&tokens.access).await);
        let (session_age, device_age, ip) = ages().await;
        assert!(session_age > 3.9 && device_age > 3.9, "{session_age} {device_age}");
        assert_eq!(ip, None);

        set(6).await;
        assert!(server.bearer_works(&tokens.access).await);
        let (session_age, device_age, ip) = ages().await;
        assert!(session_age < 0.1 && device_age < 0.1, "{session_age} {device_age}");
        assert_eq!(ip.as_deref(), Some("203.0.113.7"));
        // A bearer request never slides the 90 days.
        let days: f64 = sqlx::query_scalar("SELECT extract(epoch FROM expires_at - now())::float8 / 86400 FROM auth_sessions WHERE id = $1")
            .bind(tokens.session())
            .fetch_one(server.pool())
            .await
            .unwrap();
        assert!(days < 90.0);
    }
}
