//! HTTP tests of the API, through the router. DB tests: see [`crate::testing`].
//!
//! This file has the helpers and the tests of setup, login, sessions and the CSRF check; the submodules have the rest.

mod admin;
mod devices;
mod games;
mod hardening;
mod login_limits;
mod pairing;
mod register;
mod reset_password;
mod server_info;
mod sessions;
mod sgdb;

use std::{net::SocketAddr, sync::Arc};

use argon2::Params;
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::connect_info::MockConnectInfo,
    http::{HeaderMap, Method, Request, StatusCode, header},
    middleware,
    routing::get,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::{
    AppState, Hasher, app,
    auth::{
        RequirePermission, UsersManage,
        limits::{Clock, Limits},
        session,
    },
    bootstrap::{self, StartupOutcome},
    config::{BootstrapAdmin, PublicOrigin, Redacted},
    db::{ADMIN_ROLE_ID, USER_ROLE_ID},
    request_context,
    testing::{config, db_test, hasher, state_with_config},
    users::{self, NewUser},
};

const HOST: &str = "127.0.0.1:8080";
const ORIGIN: &str = "http://127.0.0.1:8080";
const PASSWORD: &str = "correct horse battery";
const PEER: ([u8; 4], u16) = ([203, 0, 113, 7], 40000);

#[derive(Clone, Default)]
struct NoAssets;

impl crate::AssetSource for NoAssets {
    fn get(&self, _path: &str) -> Option<crate::Asset> {
        None
    }
}

/// The app with a fake TCP peer, as `main` serves it.
fn router_for(state: AppState) -> Router {
    app(state).layer(MockConnectInfo(SocketAddr::from(PEER)))
}

struct Server {
    router: Router,
    state: AppState,
}

impl Server {
    fn new(pool: PgPool) -> Self {
        Self::with(pool, config(), hasher(4))
    }

    /// A server whose rate limits run on a manual clock: `server.clock()` moves it.
    fn with_manual_clock(pool: PgPool) -> Self {
        let state = state_with_config(pool, config(), hasher(4), NoAssets)
            .with_limits(Limits::new(Clock::manual()));
        Self {
            router: router_for(state.clone()),
            state,
        }
    }

    fn clock(&self) -> &Clock {
        self.state.limits().clock()
    }

    /// The router with another TCP peer, for [`Call::via`].
    fn router_from(&self, ip: [u8; 4]) -> Router {
        app(self.state.clone()).layer(MockConnectInfo(SocketAddr::from((ip, 40000))))
    }

    fn put(&self, uri: &str, body: Value) -> Call {
        self.call(Method::PUT, uri).json(body)
    }

    fn patch(&self, uri: &str, body: Value) -> Call {
        self.call(Method::PATCH, uri).json(body)
    }

    fn delete(&self, uri: &str) -> Call {
        self.call(Method::DELETE, uri)
    }

    /// An admin `root@example.com`, logged in. Returns the ID and the session cookie value.
    async fn admin(&self) -> (Uuid, String) {
        let id = self
            .user("root@example.com", "root", ADMIN_ROLE_ID, false)
            .await;
        (id, self.login("root@example.com", PASSWORD).await)
    }

    /// Every `audit_log` row, oldest first, as `(action, actor, target_type, target_id, details, ip)`.
    async fn audit(&self) -> Vec<AuditRow> {
        sqlx::query_as(
            "SELECT action, actor_user_id, target_type, target_id, coalesce(details, 'null'::jsonb)::text AS details,
                    host(ip) AS ip
             FROM audit_log ORDER BY created_at, id",
        )
        .fetch_all(self.pool())
        .await
        .unwrap()
    }

    fn with(pool: PgPool, config: crate::Config, hasher: Arc<Hasher>) -> Self {
        let state = state_with_config(pool, config, hasher, NoAssets);
        Self {
            router: router_for(state.clone()),
            state,
        }
    }

    fn pool(&self) -> &PgPool {
        self.state.db()
    }

    fn call(&self, method: Method, uri: &str) -> Call {
        Call {
            router: self.router.clone(),
            method,
            uri: uri.to_owned(),
            body: None,
            cookie: None,
            origin: Some(ORIGIN.to_owned()),
            csrf: true,
            headers: Vec::new(),
            raw_body: None,
        }
    }

    fn get(&self, uri: &str) -> Call {
        self.call(Method::GET, uri)
    }

    fn post(&self, uri: &str, body: Value) -> Call {
        self.call(Method::POST, uri).json(body)
    }

    async fn login(&self, email: &str, password: &str) -> String {
        let reply = self
            .post(
                "/api/v1/auth/login",
                json!({ "email": email, "password": password }),
            )
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        reply.session_cookie().expect("login sets the cookie")
    }

    /// A user with [`PASSWORD`], hashed with the test hasher.
    async fn user(
        &self,
        email: &str,
        username: &str,
        role_id: Uuid,
        must_change_password: bool,
    ) -> Uuid {
        let hash = self.state.hasher().hash(PASSWORD).await.unwrap();
        let mut conn = self.pool().acquire().await.unwrap();
        users::insert(
            &mut conn,
            &NewUser {
                email,
                username,
                password_hash: &hash,
                display_name: None,
                must_change_password,
                role_id,
            },
        )
        .await
        .unwrap()
    }

    async fn issue_setup_token(&self) -> String {
        let mut conn = self.pool().acquire().await.unwrap();
        bootstrap::issue_setup_token(&mut conn).await.unwrap()
    }

    async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(self.pool())
            .await
            .unwrap()
    }
}

/// One `audit_log` row: see [`Server::audit`].
#[derive(Debug, sqlx::FromRow)]
struct AuditRow {
    action: String,
    actor_user_id: Option<Uuid>,
    target_type: Option<String>,
    target_id: Option<Uuid>,
    /// The JSON text.
    details: String,
    ip: Option<String>,
}

impl AuditRow {
    fn details(&self) -> Value {
        serde_json::from_str(&self.details).unwrap()
    }
}

struct Call {
    router: Router,
    method: Method,
    uri: String,
    body: Option<Value>,
    cookie: Option<String>,
    origin: Option<String>,
    csrf: bool,
    headers: Vec<(&'static str, String)>,
    raw_body: Option<Body>,
}

impl Call {
    /// Adds a request header.
    fn header(mut self, name: &'static str, value: &str) -> Self {
        self.headers.push((name, value.to_owned()));
        self
    }

    /// Sends this body as it is, instead of JSON, with `Content-Type: application/json`.
    fn raw_body(mut self, body: Body) -> Self {
        self.raw_body = Some(body);
        self
    }

    /// Sends this `Cookie` header as it is.
    fn cookie(mut self, cookie: &str) -> Self {
        self.cookie = Some(cookie.to_owned());
        self
    }

    fn json(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }

    /// Sends the session cookie `gtt_session=<value>`.
    fn session(mut self, value: &str) -> Self {
        self.cookie = Some(format!("gtt_session={value}"));
        self
    }

    fn origin(mut self, origin: Option<&str>) -> Self {
        self.origin = origin.map(str::to_owned);
        self
    }

    /// Sends through another router, for example [`Server::router_from`].
    fn via(mut self, router: Router) -> Self {
        self.router = router;
        self
    }

    fn without_csrf_header(mut self) -> Self {
        self.csrf = false;
        self
    }

    async fn send(self) -> Reply {
        let mut request = Request::builder()
            .method(self.method)
            .uri(&self.uri)
            .header(header::HOST, HOST)
            .header(header::USER_AGENT, "test-agent/1.0");
        if let Some(cookie) = &self.cookie {
            request = request.header(header::COOKIE, cookie);
        }
        if let Some(origin) = &self.origin {
            request = request.header(header::ORIGIN, origin);
        }
        if self.csrf {
            request = request.header("x-gtt-csrf", "1");
        }
        for (name, value) in &self.headers {
            request = request.header(*name, value);
        }
        let body = match (self.raw_body, self.body) {
            (Some(raw), _) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                raw
            }
            (None, Some(body)) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            (None, None) => Body::empty(),
        };
        let response = self
            .router
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, usize::MAX).await.unwrap();
        Reply {
            status: parts.status,
            headers: parts.headers,
            json: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }
}

#[derive(Debug)]
struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    json: Value,
}

impl Reply {
    fn set_cookie(&self) -> Option<&str> {
        self.headers
            .get(header::SET_COOKIE)
            .map(|value| value.to_str().unwrap())
    }

    /// The value of a `gtt_session` cookie that the response sets (not one it clears).
    fn session_cookie(&self) -> Option<String> {
        let cookie = self.set_cookie()?;
        let value = cookie.strip_prefix("gtt_session=")?.split(';').next()?;
        (!value.is_empty()).then(|| value.to_owned())
    }

    fn clears_cookie(&self) -> bool {
        self.set_cookie()
            .is_some_and(|c| c.starts_with("gtt_session=;") && c.contains("Max-Age=0"))
    }

    fn code(&self) -> &str {
        self.json["code"].as_str().unwrap_or("")
    }

    fn assert_error(&self, status: StatusCode, code: &str) {
        assert_eq!(self.status, status, "{}", self.json);
        assert_eq!(self.code(), code, "{}", self.json);
    }
}

fn setup_body(token: &str, email: &str, username: &str) -> Value {
    json!({ "token": token, "email": email, "username": username, "password": PASSWORD })
}

// ---------------------------------------------------------------------------------------------------------------
// Setup and the env bootstrap

db_test! {
    async fn setup_creates_the_admin_and_logs_them_in(pool: PgPool) {
        let server = Server::new(pool);
        let token = server.issue_setup_token().await;
        let other = server.issue_setup_token().await;
        assert_ne!(token, other);

        let reply = server
            .post("/api/v1/setup", setup_body(&token, " Admin@Example.com ", "Ａdmin"))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.json);
        assert_eq!(reply.json["email"], "admin@example.com");
        assert_eq!(reply.json["username"], "Admin");
        assert_eq!(reply.json["roles"], json!(["admin"]));
        assert_eq!(reply.json["must_change_password"], false);
        assert!(reply.json["permissions"].as_array().unwrap().contains(&json!("users.manage")));
        let cookie = reply.session_cookie().expect("setup logs the admin in");

        // Every setup token is gone, and the audit log has the bootstrap.
        assert_eq!(server.count("SELECT count(*) FROM server_settings WHERE key LIKE 'setup\\_token.%'").await, 0);
        assert_eq!(server.count("SELECT count(*) FROM audit_log WHERE action = 'user.bootstrap'").await, 1);
        let ip: String = sqlx::query_scalar("SELECT host(ip) FROM audit_log")
            .fetch_one(server.pool())
            .await
            .unwrap();
        assert_eq!(ip, "203.0.113.7");

        let me = server.get("/api/v1/me").session(&cookie).send().await;
        assert_eq!(me.status, StatusCode::OK);
        assert_eq!(me.json["email"], "admin@example.com");

        // Done: the other token no longer works, and the answer is 409.
        let again = server.post("/api/v1/setup", setup_body(&other, "b@example.com", "bob")).send().await;
        again.assert_error(StatusCode::CONFLICT, "setup.already_done");
    }
}

db_test! {
    async fn setup_refuses_a_bad_or_expired_token(pool: PgPool) {
        let server = Server::new(pool);
        let token = server.issue_setup_token().await;

        let reply = server
            .post("/api/v1/setup", setup_body("not-the-token", "a@example.com", "alice"))
            .send()
            .await;
        reply.assert_error(StatusCode::FORBIDDEN, "setup.invalid_token");

        sqlx::query(
            "UPDATE server_settings SET value = jsonb_build_object('expires_at', now() - interval '1 second')",
        )
        .execute(server.pool())
        .await
        .unwrap();
        let reply = server.post("/api/v1/setup", setup_body(&token, "a@example.com", "alice")).send().await;
        reply.assert_error(StatusCode::FORBIDDEN, "setup.invalid_token");
        assert_eq!(server.count("SELECT count(*) FROM users").await, 0);
    }
}

db_test! {
    async fn setup_validates_the_input_first(pool: PgPool) {
        let server = Server::new(pool);
        let reply = server
            .post(
                "/api/v1/setup",
                json!({ "token": "", "email": "nope", "username": "_x", "password": "short" }),
            )
            .send()
            .await;
        reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        assert_eq!(
            reply.json["details"],
            json!({
                "email": "validation.email_invalid",
                "password": "validation.password_too_short",
                "token": "validation.required",
                "username": "validation.username_too_short",
            })
        );

        let reply = server.post("/api/v1/setup", json!({ "token": "x" })).send().await;
        reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        assert_eq!(reply.json["details"], json!({ "body": "validation.invalid_body" }));
    }
}

/// Runs two setup requests at once and checks that exactly one admin exists afterwards.
async fn race_two_setups(server: &Server, first: &str, second: &str) {
    let a = server
        .post("/api/v1/setup", setup_body(first, "a@example.com", "alice"))
        .send();
    let b = server
        .post("/api/v1/setup", setup_body(second, "b@example.com", "bob"))
        .send();
    let (a, b) = tokio::join!(a, b);

    let mut statuses = [a.status, b.status];
    statuses.sort();
    assert_eq!(statuses[0], StatusCode::CREATED, "{a:?} {b:?}");
    let loser = if a.status == StatusCode::CREATED {
        &b
    } else {
        &a
    };
    assert!(
        matches!(loser.code(), "setup.already_done" | "setup.invalid_token"),
        "{loser:?}"
    );
    assert_eq!(server.count("SELECT count(*) FROM users").await, 1);
    assert_eq!(server.count("SELECT count(*) FROM user_roles").await, 1);
    assert_eq!(
        server
            .count("SELECT count(*) FROM audit_log WHERE action = 'user.bootstrap'")
            .await,
        1
    );
}

db_test! {
    async fn two_setups_with_the_same_token_create_one_admin(pool: PgPool) {
        let server = Server::new(pool);
        let token = server.issue_setup_token().await;
        race_two_setups(&server, &token, &token).await;
    }
}

db_test! {
    async fn two_setups_with_different_tokens_create_one_admin(pool: PgPool) {
        let server = Server::new(pool);
        let first = server.issue_setup_token().await;
        let second = server.issue_setup_token().await;
        race_two_setups(&server, &first, &second).await;
    }
}

fn bootstrap_config(email: &str, password: &str) -> crate::Config {
    let mut config = config();
    config.bootstrap_admin = Some(BootstrapAdmin {
        email: email.to_owned(),
        username: "admin".to_owned(),
        password: Redacted::new(password.to_owned()),
    });
    config
}

db_test! {
    async fn the_env_bootstrap_creates_one_admin_and_no_token(pool: PgPool) {
        let config = bootstrap_config("Root@Example.com", PASSWORD);
        let hasher = hasher(1);
        let mut conn = pool.acquire().await.unwrap();

        // An expired token from an earlier start is deleted.
        bootstrap::issue_setup_token(&mut conn).await.unwrap();
        sqlx::query("UPDATE server_settings SET value = jsonb_build_object('expires_at', now() - interval '1 hour')")
            .execute(&mut *conn)
            .await
            .unwrap();

        let outcome = bootstrap::at_startup(&mut conn, &config, &hasher).await.unwrap();
        let StartupOutcome::EnvAdminCreated { user_id } = outcome else {
            panic!("{outcome:?}");
        };
        let admin = users::load(&mut conn, user_id).await.unwrap().unwrap();
        assert_eq!(admin.email, "root@example.com");
        assert_eq!(admin.username, "admin");
        assert_eq!(admin.roles, ["admin"]);
        assert!(!admin.must_change_password);
        let tokens: i64 = sqlx::query_scalar("SELECT count(*) FROM server_settings")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert_eq!(tokens, 0);

        // The next start finds users: the variables are ignored with a warning, and nothing changes.
        let outcome = bootstrap::at_startup(&mut conn, &config, &hasher).await.unwrap();
        assert_eq!(outcome, StartupOutcome::UsersExist { env_ignored: true });
        let outcome = bootstrap::at_startup(&mut conn, &crate::testing::config(), &hasher).await.unwrap();
        assert_eq!(outcome, StartupOutcome::UsersExist { env_ignored: false });
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM users").fetch_one(&mut *conn).await.unwrap();
        assert_eq!(count, 1);

        // The admin can log in with the env password.
        let server = Server::with(pool.clone(), crate::testing::config(), hasher);
        server.login("root@example.com", PASSWORD).await;
    }
}

db_test! {
    async fn a_bootstrap_password_that_breaks_the_policy_stops_the_start(pool: PgPool) {
        let mut conn = pool.acquire().await.unwrap();
        let error = bootstrap::at_startup(&mut conn, &bootstrap_config("a@example.com", "short"), &hasher(1))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("GTT_BOOTSTRAP_ADMIN_PASSWORD"), "{error}");
        assert!(!error.contains("short"), "{error}");
        let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users").fetch_one(&mut *conn).await.unwrap();
        assert_eq!(users, 0);
    }
}

db_test! {
    async fn without_env_bootstrap_a_working_setup_token_is_issued(pool: PgPool) {
        let mut conn = pool.acquire().await.unwrap();
        let outcome = bootstrap::at_startup(&mut conn, &config(), &hasher(1)).await.unwrap();
        let StartupOutcome::SetupTokenIssued { token } = outcome else {
            panic!("{outcome:?}");
        };
        drop(conn);
        let server = Server::new(pool);
        let reply = server.post("/api/v1/setup", setup_body(&token, "a@example.com", "alice")).send().await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.json);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Login

db_test! {
    async fn login_normalizes_the_email_and_sets_the_plain_http_cookie(pool: PgPool) {
        let server = Server::new(pool);
        let id = server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;

        let reply = server
            .post("/api/v1/auth/login", json!({ "email": "  ALICE@Example.COM\t", "password": PASSWORD }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(reply.json["id"], id.to_string());
        assert_eq!(reply.json["roles"], json!(["user"]));
        assert_eq!(reply.json["permissions"], json!(["stats.view_public"]));
        assert_eq!(reply.json["display_name"], Value::Null);
        assert!(reply.json["created_at"].as_str().unwrap().contains('T'));

        let cookie = reply.set_cookie().unwrap();
        assert!(cookie.starts_with("gtt_session="), "{cookie}");
        assert!(cookie.contains("; HttpOnly; SameSite=Lax; Path=/; Max-Age=259"), "{cookie}");
        assert!(!cookie.contains("Secure"), "{cookie}");
        assert!(!cookie.contains("__Host-"), "{cookie}");

        // The session row: hashed secret, user agent and IP.
        let value = reply.session_cookie().unwrap();
        let (session_id, secret) = value.split_once('.').unwrap();
        let (hash, agent, ip): (String, String, String) = sqlx::query_as(
            "SELECT token_hash, user_agent, host(last_ip) FROM auth_sessions WHERE id = $1::uuid",
        )
        .bind(session_id)
        .fetch_one(server.pool())
        .await
        .unwrap();
        assert_eq!(hash, crate::auth::token::hash_hex(secret));
        assert_eq!(agent, "test-agent/1.0");
        assert_eq!(ip, "203.0.113.7");
    }
}

db_test! {
    async fn an_unknown_email_fails_like_a_wrong_password_through_the_dummy_hash(pool: PgPool) {
        let server = Server::new(pool);
        server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        let hasher = server.state.hasher();
        assert_eq!(hasher.dummy_verifications(), 0);

        let wrong = server
            .post("/api/v1/auth/login", json!({ "email": "alice@example.com", "password": "wrong password!" }))
            .send()
            .await;
        assert_eq!(hasher.dummy_verifications(), 0);

        let unknown = server
            .post("/api/v1/auth/login", json!({ "email": "nobody@example.com", "password": PASSWORD }))
            .send()
            .await;
        assert_eq!(hasher.dummy_verifications(), 1);

        wrong.assert_error(StatusCode::UNAUTHORIZED, "auth.invalid_credentials");
        assert_eq!(wrong.status, unknown.status);
        assert_eq!(wrong.json, unknown.json);
        assert!(wrong.set_cookie().is_none() && unknown.set_cookie().is_none());
    }
}

db_test! {
    async fn a_disabled_user_gets_the_generic_failure_after_a_real_verify(pool: PgPool) {
        let server = Server::new(pool);
        let id = server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        sqlx::query("UPDATE users SET is_active = false WHERE id = $1").bind(id).execute(server.pool()).await.unwrap();

        let reply = server
            .post("/api/v1/auth/login", json!({ "email": "alice@example.com", "password": PASSWORD }))
            .send()
            .await;
        reply.assert_error(StatusCode::UNAUTHORIZED, "auth.invalid_credentials");
        assert_eq!(server.state.hasher().dummy_verifications(), 0);
        assert_eq!(server.count("SELECT count(*) FROM auth_sessions").await, 0);
    }
}

db_test! {
    async fn login_with_no_free_hashing_slot_is_busy(pool: PgPool) {
        let server = Server::with(pool, config(), hasher(1));
        server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        let held = server.state.hasher().hold_all_permits();

        let reply = server
            .post("/api/v1/auth/login", json!({ "email": "alice@example.com", "password": PASSWORD }))
            .send()
            .await;
        reply.assert_error(StatusCode::TOO_MANY_REQUESTS, "auth.busy");
        assert_eq!(reply.headers.get(header::RETRY_AFTER).unwrap(), "1");
        // An unknown email too: it would hash the dummy.
        let reply = server
            .post("/api/v1/auth/login", json!({ "email": "nobody@example.com", "password": PASSWORD }))
            .send()
            .await;
        reply.assert_error(StatusCode::TOO_MANY_REQUESTS, "auth.busy");

        drop(held);
        server.login("alice@example.com", PASSWORD).await;
    }
}

db_test! {
    async fn login_upgrades_a_hash_with_old_parameters(pool: PgPool) {
        let server = Server::new(pool);
        let old = Hasher::with_params(Params::new(32, 1, 1, None).unwrap(), 1.try_into().unwrap()).unwrap();
        let old_hash = old.hash(PASSWORD).await.unwrap();
        assert!(old_hash.contains("m=32,"), "{old_hash}");
        let mut conn = server.pool().acquire().await.unwrap();
        users::insert(
            &mut conn,
            &NewUser {
                email: "alice@example.com",
                username: "alice",
                password_hash: &old_hash,
                display_name: None,
                must_change_password: false,
                role_id: USER_ROLE_ID,
            },
        )
        .await
        .unwrap();
        drop(conn);

        server.login("alice@example.com", PASSWORD).await;
        let stored: String = sqlx::query_scalar("SELECT password_hash FROM users").fetch_one(server.pool()).await.unwrap();
        assert!(stored.contains("m=64,t=1,p=1"), "{stored}");
        // And it still works.
        server.login("alice@example.com", PASSWORD).await;
    }
}

// ---------------------------------------------------------------------------------------------------------------
// CSRF

db_test! {
    async fn mutating_requests_need_the_csrf_header_and_the_origin(pool: PgPool) {
        let server = Server::new(pool);
        server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        let cookie = server.login("alice@example.com", PASSWORD).await;
        let patch = || server.call(Method::PATCH, "/api/v1/me").json(json!({ "display_name": "A" })).session(&cookie);

        patch().origin(None).send().await.assert_error(StatusCode::FORBIDDEN, "csrf.rejected");
        patch()
            .origin(Some("http://evil.example"))
            .send()
            .await
            .assert_error(StatusCode::FORBIDDEN, "csrf.rejected");
        patch()
            .origin(Some("https://127.0.0.1:8080"))
            .send()
            .await
            .assert_error(StatusCode::FORBIDDEN, "csrf.rejected");
        patch().without_csrf_header().send().await.assert_error(StatusCode::FORBIDDEN, "csrf.rejected");
        assert_eq!(patch().send().await.status, StatusCode::OK);

        // Login and setup too, with or without a cookie.
        let login = json!({ "email": "alice@example.com", "password": PASSWORD });
        server
            .post("/api/v1/auth/login", login.clone())
            .origin(None)
            .send()
            .await
            .assert_error(StatusCode::FORBIDDEN, "csrf.rejected");
        server
            .post("/api/v1/auth/login", login)
            .without_csrf_header()
            .send()
            .await
            .assert_error(StatusCode::FORBIDDEN, "csrf.rejected");
        server
            .post("/api/v1/setup", setup_body("x", "b@example.com", "bob"))
            .origin(None)
            .send()
            .await
            .assert_error(StatusCode::FORBIDDEN, "csrf.rejected");
        // A logout without the header does not log out.
        server
            .post("/api/v1/auth/logout", json!({}))
            .session(&cookie)
            .without_csrf_header()
            .send()
            .await
            .assert_error(StatusCode::FORBIDDEN, "csrf.rejected");

        // Reads need neither.
        let me = server.get("/api/v1/me").session(&cookie).origin(None).without_csrf_header().send().await;
        assert_eq!(me.status, StatusCode::OK);
    }
}

db_test! {
    async fn with_gtt_public_url_the_origin_must_match_it(pool: PgPool) {
        let mut config = config();
        config.public_url = Some(PublicOrigin::parse("https://gtt.example.com").unwrap());
        let server = Server::with(pool, config, hasher(2));
        server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        let login = json!({ "email": "alice@example.com", "password": PASSWORD });

        // The Host-based origin no longer counts.
        server
            .post("/api/v1/auth/login", login.clone())
            .send()
            .await
            .assert_error(StatusCode::FORBIDDEN, "csrf.rejected");
        let reply = server
            .post("/api/v1/auth/login", login)
            .origin(Some("https://gtt.example.com"))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Sessions

db_test! {
    async fn a_disabled_user_is_refused_on_the_next_request(pool: PgPool) {
        let server = Server::new(pool);
        let id = server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        let cookie = server.login("alice@example.com", PASSWORD).await;
        assert_eq!(server.get("/api/v1/me").session(&cookie).send().await.status, StatusCode::OK);

        sqlx::query("UPDATE users SET is_active = false WHERE id = $1").bind(id).execute(server.pool()).await.unwrap();
        let reply = server.get("/api/v1/me").session(&cookie).send().await;
        reply.assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        assert!(reply.clears_cookie());
    }
}

db_test! {
    async fn revoked_expired_tampered_and_malformed_sessions_get_401(pool: PgPool) {
        let server = Server::new(pool);
        server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;

        // No cookie at all: 401, nothing to clear.
        let reply = server.get("/api/v1/me").send().await;
        reply.assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        assert!(reply.set_cookie().is_none());

        // Revoked.
        let cookie = server.login("alice@example.com", PASSWORD).await;
        let id = cookie.split_once('.').unwrap().0.to_owned();
        sqlx::query("UPDATE auth_sessions SET revoked_at = now() WHERE id = $1::uuid")
            .bind(&id)
            .execute(server.pool())
            .await
            .unwrap();
        let reply = server.get("/api/v1/me").session(&cookie).send().await;
        reply.assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        assert!(reply.clears_cookie());

        // Expired.
        let cookie = server.login("alice@example.com", PASSWORD).await;
        let id = cookie.split_once('.').unwrap().0.to_owned();
        sqlx::query("UPDATE auth_sessions SET expires_at = now() - interval '1 second' WHERE id = $1::uuid")
            .bind(&id)
            .execute(server.pool())
            .await
            .unwrap();
        server.get("/api/v1/me").session(&cookie).send().await.assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");

        // Tampered: the right session ID with another secret of the right shape.
        let cookie = server.login("alice@example.com", PASSWORD).await;
        let (id, secret) = cookie.split_once('.').unwrap();
        let flipped = if secret.starts_with('A') { "B" } else { "A" };
        let tampered = format!("{id}.{flipped}{}", &secret[1..]);
        let reply = server.get("/api/v1/me").session(&tampered).send().await;
        reply.assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        assert!(reply.clears_cookie());
        // The real one still works: a wrong secret revokes nothing.
        assert_eq!(server.get("/api/v1/me").session(&cookie).send().await.status, StatusCode::OK);

        // Malformed.
        for bad in ["", "garbage", "x.y", id, &format!("{id}.{secret}.x")] {
            let reply = server.get("/api/v1/me").session(bad).send().await;
            reply.assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        }

        // The TLS cookie name is not read over plain HTTP.
        let mut call = server.get("/api/v1/me");
        call.cookie = Some(format!("__Host-gtt_session={cookie}"));
        call.send().await.assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
    }
}

db_test! {
    async fn the_write_throttle_touches_a_session_once_per_five_minutes(pool: PgPool) {
        let server = Server::new(pool);
        server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        let cookie = server.login("alice@example.com", PASSWORD).await;
        let id = cookie.split_once('.').unwrap().0.to_owned();
        let last_used = || async {
            let at: time::OffsetDateTime =
                sqlx::query_scalar("SELECT last_used_at FROM auth_sessions WHERE id = $1::uuid")
                    .bind(&id)
                    .fetch_one(server.pool())
                    .await
                    .unwrap();
            at
        };

        // Just logged in: no write, no cookie.
        let at_login = last_used().await;
        let reply = server.get("/api/v1/me").session(&cookie).send().await;
        assert_eq!(reply.status, StatusCode::OK);
        assert!(reply.set_cookie().is_none());
        assert_eq!(last_used().await, at_login);

        // Ten minutes later: one write, and the cookie again with a fresh Max-Age.
        sqlx::query(
            "UPDATE auth_sessions SET last_used_at = now() - interval '10 minutes',
                                      expires_at = now() + interval '1 day' WHERE id = $1::uuid",
        )
        .bind(&id)
        .execute(server.pool())
        .await
        .unwrap();
        let old = last_used().await;
        let reply = server.get("/api/v1/me").session(&cookie).send().await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.session_cookie().as_deref(), Some(cookie.as_str()));
        assert!(reply.set_cookie().unwrap().contains("Max-Age=259"), "{:?}", reply.set_cookie());
        let touched = last_used().await;
        assert!(touched > old);
        let expires: time::OffsetDateTime =
            sqlx::query_scalar("SELECT expires_at FROM auth_sessions WHERE id = $1::uuid")
                .bind(&id)
                .fetch_one(server.pool())
                .await
                .unwrap();
        assert!(expires - touched > time::Duration::days(29));

        // Right after: nothing.
        for _ in 0..3 {
            let reply = server.get("/api/v1/me").session(&cookie).send().await;
            assert!(reply.set_cookie().is_none());
        }
        assert_eq!(last_used().await, touched);
    }
}

db_test! {
    async fn logout_revokes_the_session_and_clears_the_cookie(pool: PgPool) {
        let server = Server::new(pool);
        server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        let cookie = server.login("alice@example.com", PASSWORD).await;

        let reply = server.post("/api/v1/auth/logout", json!({})).session(&cookie).send().await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        assert!(reply.clears_cookie(), "{:?}", reply.set_cookie());
        server.get("/api/v1/me").session(&cookie).send().await.assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
    }
}

db_test! {
    async fn users_list_and_revoke_only_their_own_sessions(pool: PgPool) {
        let server = Server::new(pool);
        server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        server.user("bob@example.com", "bob", USER_ROLE_ID, false).await;
        let first = server.login("alice@example.com", PASSWORD).await;
        let second = server.login("alice@example.com", PASSWORD).await;
        let bobs = server.login("bob@example.com", PASSWORD).await;
        let id_of = |cookie: &str| cookie.split_once('.').unwrap().0.to_owned();

        let list = server.get("/api/v1/me/sessions").session(&first).send().await;
        assert_eq!(list.status, StatusCode::OK);
        let sessions = list.json.as_array().unwrap();
        assert_eq!(sessions.len(), 2);
        let current: Vec<_> = sessions.iter().filter(|s| s["current"] == true).collect();
        assert_eq!(current.len(), 1);
        assert_eq!(current[0]["id"], id_of(&first));
        assert_eq!(current[0]["last_ip"], "203.0.113.7");
        assert_eq!(current[0]["user_agent"], "test-agent/1.0");
        for key in ["created_at", "last_used_at", "expires_at"] {
            assert!(current[0][key].is_string(), "{key}");
        }

        let delete = |target: String| {
            server.call(Method::DELETE, &format!("/api/v1/me/sessions/{target}")).session(&first).send()
        };
        // Bob's session, an unknown ID and junk: 404.
        delete(id_of(&bobs)).await.assert_error(StatusCode::NOT_FOUND, "not_found");
        delete(Uuid::now_v7().to_string()).await.assert_error(StatusCode::NOT_FOUND, "not_found");
        delete("not-a-uuid".to_owned()).await.assert_error(StatusCode::NOT_FOUND, "not_found");
        assert_eq!(server.get("/api/v1/me").session(&bobs).send().await.status, StatusCode::OK);

        // The other session: gone.
        let reply = delete(id_of(&second)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        assert!(reply.set_cookie().is_none());
        assert_eq!(server.get("/api/v1/me").session(&second).send().await.status, StatusCode::UNAUTHORIZED);
        delete(id_of(&second)).await.assert_error(StatusCode::NOT_FOUND, "not_found");

        // The current one: gone, and the cookie is cleared.
        let reply = delete(id_of(&first)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        assert!(reply.clears_cookie());
        assert_eq!(server.get("/api/v1/me").session(&first).send().await.status, StatusCode::UNAUTHORIZED);
    }
}

db_test! {
    async fn revoke_all_locks_every_session_of_a_user_out(pool: PgPool) {
        let server = Server::new(pool);
        let alice = server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        server.user("bob@example.com", "bob", USER_ROLE_ID, false).await;
        let a1 = server.login("alice@example.com", PASSWORD).await;
        let a2 = server.login("alice@example.com", PASSWORD).await;
        let bob = server.login("bob@example.com", PASSWORD).await;

        let mut conn = server.pool().acquire().await.unwrap();
        assert_eq!(session::revoke_all(&mut conn, alice).await.unwrap(), 2);
        assert_eq!(session::revoke_all(&mut conn, alice).await.unwrap(), 0);
        drop(conn);

        for cookie in [&a1, &a2] {
            server.get("/api/v1/me").session(cookie).send().await.assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        }
        assert_eq!(server.get("/api/v1/me").session(&bob).send().await.status, StatusCode::OK);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The profile and the password

db_test! {
    async fn patch_me_sets_and_clears_the_display_name(pool: PgPool) {
        let server = Server::new(pool);
        server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        let cookie = server.login("alice@example.com", PASSWORD).await;
        let patch = |body: Value| server.call(Method::PATCH, "/api/v1/me").json(body).session(&cookie).send();

        let reply = patch(json!({ "display_name": "  Alice A.  " })).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(reply.json["display_name"], "Alice A.");

        let reply = patch(json!({ "display_name": "x".repeat(65) })).await;
        reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        assert_eq!(reply.json["details"], json!({ "display_name": "validation.display_name_too_long" }));

        // A bidi override could make the name read backwards; zero-width characters hide a difference.
        for bad in ["Alice\u{202e}gnp.exe", "Al\u{200b}ice"] {
            let reply = patch(json!({ "display_name": bad })).await;
            reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
            assert_eq!(reply.json["details"], json!({ "display_name": "validation.display_name_invalid" }));
        }

        let reply = patch(json!({ "display_name": null })).await;
        assert_eq!(reply.json["display_name"], Value::Null);
    }
}

db_test! {
    async fn must_change_password_blocks_everything_but_three_calls(pool: PgPool) {
        let server = Server::new(pool);
        let id = server.user("alice@example.com", "alice", USER_ROLE_ID, true).await;
        let cookie = server.login("alice@example.com", PASSWORD).await;
        let other = server.login("alice@example.com", PASSWORD).await;

        // GET /me answers, with the flag.
        let me = server.get("/api/v1/me").session(&cookie).send().await;
        assert_eq!(me.status, StatusCode::OK);
        assert_eq!(me.json["must_change_password"], true);

        // Everything else is refused.
        let refused = [
            server.call(Method::PATCH, "/api/v1/me").json(json!({ "display_name": "A" })).session(&cookie).send().await,
            server.get("/api/v1/me/sessions").session(&cookie).send().await,
            server
                .call(Method::DELETE, &format!("/api/v1/me/sessions/{}", other.split_once('.').unwrap().0))
                .session(&cookie)
                .send()
                .await,
        ];
        for reply in refused {
            reply.assert_error(StatusCode::FORBIDDEN, "auth.password_change_required");
        }

        // The change needs the current (temporary) password, and the new one must pass the policy.
        let change = |current: &str, new: &str| {
            server
                .post("/api/v1/me/password", json!({ "current_password": current, "new_password": new }))
                .session(&cookie)
                .send()
        };
        let reply = change("wrong password!", "a brand new password").await;
        reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        assert_eq!(reply.json["details"], json!({ "current_password": "validation.current_password_wrong" }));
        let reply = change(PASSWORD, "short").await;
        assert_eq!(reply.json["details"], json!({ "new_password": "validation.password_too_short" }));
        // The new password must differ from the current one.
        let reply = change(PASSWORD, PASSWORD).await;
        reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        assert_eq!(reply.json["details"], json!({ "new_password": "validation.password_unchanged" }));

        let reply = change(PASSWORD, "a brand new password").await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.json);

        // The flag is clear, this session works for everything, the other one is revoked.
        let flag: bool = sqlx::query_scalar("SELECT must_change_password FROM users WHERE id = $1")
            .bind(id)
            .fetch_one(server.pool())
            .await
            .unwrap();
        assert!(!flag);
        assert_eq!(server.get("/api/v1/me/sessions").session(&cookie).send().await.status, StatusCode::OK);
        server.get("/api/v1/me").session(&other).send().await.assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        // The new password logs in, the old one does not.
        server.login("alice@example.com", "a brand new password").await;
        server
            .post("/api/v1/auth/login", json!({ "email": "alice@example.com", "password": PASSWORD }))
            .send()
            .await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.invalid_credentials");
    }
}

db_test! {
    async fn logout_works_while_the_password_must_change(pool: PgPool) {
        let server = Server::new(pool);
        server.user("alice@example.com", "alice", USER_ROLE_ID, true).await;
        let cookie = server.login("alice@example.com", PASSWORD).await;
        let reply = server.post("/api/v1/auth/logout", json!({})).session(&cookie).send().await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Permissions

/// The app plus a route that needs `users.manage`.
fn router_with_admin_route(state: AppState) -> Router {
    async fn admin_only(admin: RequirePermission<UsersManage>) -> String {
        admin.user.username.clone()
    }
    let extra: Router = Router::new()
        .route("/api/v1/test/admin", get(admin_only))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            request_context::layer,
        ))
        .with_state(state.clone());
    app(state)
        .merge(extra)
        .layer(MockConnectInfo(SocketAddr::from(PEER)))
}

db_test! {
    async fn require_permission_checks_the_roles(pool: PgPool) {
        let mut server = Server::new(pool);
        server.router = router_with_admin_route(server.state.clone());
        server.user("root@example.com", "root", ADMIN_ROLE_ID, false).await;
        server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        server.user("temp@example.com", "temp", ADMIN_ROLE_ID, true).await;
        let admin = server.login("root@example.com", PASSWORD).await;
        let user = server.login("alice@example.com", PASSWORD).await;
        let temp = server.login("temp@example.com", PASSWORD).await;

        server.get("/api/v1/test/admin").send().await.assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        server.get("/api/v1/test/admin").session(&user).send().await.assert_error(StatusCode::FORBIDDEN, "auth.forbidden");
        server
            .get("/api/v1/test/admin")
            .session(&temp)
            .send()
            .await
            .assert_error(StatusCode::FORBIDDEN, "auth.password_change_required");
        assert_eq!(server.get("/api/v1/test/admin").session(&admin).send().await.status, StatusCode::OK);
    }
}
