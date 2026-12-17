//! The login rate limits through the router ([ADR 0039]). The limiter's own rules have unit tests in
//! `crate::auth::limits`; these check the wiring: the order "limit, then hash", the outcome reports, and that an
//! unknown email is treated like a known one.
//!
//! [ADR 0039]: ../../../../../docs/decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md

use std::time::Duration;

use super::*;
use crate::auth::limits::LOGIN_PER_IP_BURST;

const WRONG: &str = "wrong password!!";

impl Server {
    async fn try_login(&self, email: &str, password: &str) -> Reply {
        self.post(
            "/api/v1/auth/login",
            json!({ "email": email, "password": password }),
        )
        .send()
        .await
    }

    async fn try_login_from(&self, ip: [u8; 4], email: &str, password: &str) -> Reply {
        self.post(
            "/api/v1/auth/login",
            json!({ "email": email, "password": password }),
        )
        .via(self.router_from(ip))
        .send()
        .await
    }
}

fn retry_after(reply: &Reply) -> &str {
    reply
        .headers
        .get(header::RETRY_AFTER)
        .unwrap()
        .to_str()
        .unwrap()
}

db_test! {
    async fn the_per_ip_login_limit_refuses_before_any_hashing(pool: PgPool) {
        let server = Server::with_manual_clock(pool);
        server.user("a@example.com", "alice", USER_ROLE_ID, false).await;
        for n in 0..LOGIN_PER_IP_BURST {
            // Another email each time, so no (email, IP) backoff starts.
            let reply = server.try_login(&format!("{n}@example.com"), WRONG).await;
            reply.assert_error(StatusCode::UNAUTHORIZED, "auth.invalid_credentials");
        }
        let work = server.state.hasher().work_done();
        let reply = server.try_login("a@example.com", PASSWORD).await;
        reply.assert_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
        assert_eq!(retry_after(&reply), "15");
        assert_eq!(server.state.hasher().work_done(), work, "nothing was hashed");

        // Another IP still logs in; this one does after the wait.
        assert_eq!(server.try_login_from([198, 51, 100, 1], "a@example.com", PASSWORD).await.status, StatusCode::OK);
        server.clock().advance(Duration::from_secs(15));
        assert_eq!(server.try_login("a@example.com", PASSWORD).await.status, StatusCode::OK);
    }
}

db_test! {
    async fn the_email_ip_backoff_starts_after_five_failures_and_a_success_clears_it(pool: PgPool) {
        let server = Server::with_manual_clock(pool);
        server.user("a@example.com", "alice", USER_ROLE_ID, false).await;
        for _ in 0..5 {
            server.try_login("a@example.com", WRONG).await
                .assert_error(StatusCode::UNAUTHORIZED, "auth.invalid_credentials");
        }
        let work = server.state.hasher().work_done();
        // Even the right password is refused during the backoff, and nothing is hashed.
        let reply = server.try_login("A@Example.com", PASSWORD).await;
        reply.assert_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
        assert_eq!(retry_after(&reply), "1");
        assert_eq!(server.state.hasher().work_done(), work);

        server.clock().advance(Duration::from_secs(1));
        server.try_login("a@example.com", WRONG).await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.invalid_credentials");
        let reply = server.try_login("a@example.com", PASSWORD).await;
        assert_eq!(retry_after(&reply), "2", "n = 6: 2 s");

        server.clock().advance(Duration::from_secs(2));
        assert_eq!(server.try_login("a@example.com", PASSWORD).await.status, StatusCode::OK);
        // Cleared: four failures are free again, the fifth starts the backoff.
        for _ in 0..5 {
            server.try_login("a@example.com", WRONG).await
                .assert_error(StatusCode::UNAUTHORIZED, "auth.invalid_credentials");
        }
        server.try_login("a@example.com", WRONG).await
            .assert_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    }
}

/// Fails `email` once from each of 12 IPs, and returns what each attempt got: its status and how long it waited.
async fn twelve_failures_from_twelve_ips(
    server: &Server,
    email: &str,
) -> Vec<(StatusCode, Duration)> {
    let mut seen = Vec::new();
    for n in 0..12 {
        let before = server.clock().slept();
        let reply = server.try_login_from([198, 51, 100, n], email, WRONG).await;
        seen.push((reply.status, server.clock().slept() - before));
    }
    seen
}

db_test! {
    async fn the_per_email_delay_slows_but_never_refuses_and_unknown_emails_get_the_same(pool: PgPool) {
        let server = Server::with_manual_clock(pool);
        server.user("known@example.com", "known", USER_ROLE_ID, false).await;

        let known = twelve_failures_from_twelve_ips(&server, "known@example.com").await;
        let mut expected = vec![(StatusCode::UNAUTHORIZED, Duration::ZERO); 10];
        expected.push((StatusCode::UNAUTHORIZED, Duration::from_secs(1)));
        expected.push((StatusCode::UNAUTHORIZED, Duration::from_secs(2)));
        assert_eq!(known, expected);

        let dummies = server.state.hasher().dummy_verifications();
        let unknown = twelve_failures_from_twelve_ips(&server, "nobody@example.com").await;
        assert_eq!(unknown, expected);
        assert_eq!(server.state.hasher().dummy_verifications(), dummies + 12);

        // The delay never blocks the right password.
        let before = server.clock().slept();
        let reply = server.try_login_from([198, 51, 100, 200], "known@example.com", PASSWORD).await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(server.clock().slept() - before, Duration::from_secs(3));
    }
}

db_test! {
    async fn a_password_change_counts_as_a_login_attempt_for_the_limits(pool: PgPool) {
        let server = Server::with_manual_clock(pool);
        server.user("a@example.com", "alice", USER_ROLE_ID, false).await;
        let cookie = server.login("a@example.com", PASSWORD).await;
        let change = |current: &str| {
            server
                .post(
                    "/api/v1/me/password",
                    json!({ "current_password": current, "new_password": "a brand new password" }),
                )
                .session(&cookie)
                .send()
        };
        for _ in 0..5 {
            let reply = change(WRONG).await;
            reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
            assert_eq!(reply.json["details"], json!({ "current_password": "validation.current_password_wrong" }));
        }
        // The (email, IP) backoff: refused before anything is hashed, even with the right password.
        let work = server.state.hasher().work_done();
        let reply = change(PASSWORD).await;
        reply.assert_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
        assert_eq!(retry_after(&reply), "1");
        assert_eq!(server.state.hasher().work_done(), work, "nothing was hashed");
        // The same counter as the login form: a login from this IP waits too.
        server.try_login("a@example.com", PASSWORD).await
            .assert_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");

        // After the wait the right password works, and the success clears the counter.
        server.clock().advance(Duration::from_secs(1));
        let reply = change(PASSWORD).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.json);
        assert_eq!(server.try_login("a@example.com", "a brand new password").await.status, StatusCode::OK);
    }
}

db_test! {
    async fn password_changes_from_one_ip_meet_the_per_ip_login_limit(pool: PgPool) {
        let server = Server::with_manual_clock(pool);
        server.user("a@example.com", "alice", USER_ROLE_ID, false).await;
        let cookie = server.login("a@example.com", PASSWORD).await;
        // The login above used one attempt of the burst. Other emails, so no pair backoff starts.
        for n in 1..LOGIN_PER_IP_BURST {
            server.try_login(&format!("{n}@example.com"), WRONG).await
                .assert_error(StatusCode::UNAUTHORIZED, "auth.invalid_credentials");
        }
        let work = server.state.hasher().work_done();
        let reply = server
            .post(
                "/api/v1/me/password",
                json!({ "current_password": PASSWORD, "new_password": "a brand new password" }),
            )
            .session(&cookie)
            .send()
            .await;
        reply.assert_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
        assert_eq!(server.state.hasher().work_done(), work, "nothing was hashed");
    }
}
