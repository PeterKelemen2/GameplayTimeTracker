//! `POST /api/v1/auth/register` in each mode, and invites.

use protocol::RegistrationMode;
use time::Duration;

use super::*;
use crate::invites;

fn register_body(email: &str, username: &str, token: Option<&str>) -> Value {
    let mut body = json!({ "email": email, "username": username, "password": PASSWORD });
    if let Some(token) = token {
        body["invite_token"] = json!(token);
    }
    body
}

impl Server {
    async fn set_mode(&self, mode: RegistrationMode) {
        let mut conn = self.pool().acquire().await.unwrap();
        crate::settings::set_registration_mode(&mut conn, mode)
            .await
            .unwrap();
    }

    /// An invite for `role_id`, created by a new admin `inviter`. Returns its ID and token.
    async fn invite(&self, role_id: Uuid) -> (Uuid, String) {
        let inviter: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM users WHERE username = 'inviter'")
                .fetch_optional(self.pool())
                .await
                .unwrap();
        let inviter = match inviter {
            Some(id) => id,
            None => {
                self.user("inviter@example.com", "inviter", ADMIN_ROLE_ID, false)
                    .await
            }
        };
        let mut conn = self.pool().acquire().await.unwrap();
        let created = invites::create(&mut conn, inviter, role_id, Duration::hours(1))
            .await
            .unwrap();
        (created.id, created.token)
    }

    async fn register(&self, email: &str, username: &str, token: Option<&str>) -> Reply {
        self.post(
            "/api/v1/auth/register",
            register_body(email, username, token),
        )
        .send()
        .await
    }
}

db_test! {
    async fn registration_is_closed_by_default(pool: PgPool) {
        let server = Server::new(pool);
        let (_, token) = server.invite(USER_ROLE_ID).await;
        let work = server.state.hasher().work_done();
        server.register("a@example.com", "alice", None).await
            .assert_error(StatusCode::FORBIDDEN, "registration.closed");
        // A token does not open a closed server, and is not used.
        server.register("a@example.com", "alice", Some(&token)).await
            .assert_error(StatusCode::FORBIDDEN, "registration.closed");
        assert_eq!(server.state.hasher().work_done(), work);
        assert_eq!(server.count("SELECT count(*) FROM invites WHERE used_at IS NULL").await, 1);

        server.set_mode(RegistrationMode::Closed).await;
        server.register("a@example.com", "alice", None).await
            .assert_error(StatusCode::FORBIDDEN, "registration.closed");
        assert_eq!(server.count("SELECT count(*) FROM users WHERE username = 'alice'").await, 0);
    }
}

db_test! {
    async fn invite_mode_needs_a_usable_token_and_applies_its_role(pool: PgPool) {
        let server = Server::new(pool);
        server.set_mode(RegistrationMode::Invite).await;
        let (invite_id, token) = server.invite(ADMIN_ROLE_ID).await;

        let reply = server.register("a@example.com", "alice", None).await;
        reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        assert_eq!(reply.json["details"], json!({ "invite_token": "validation.required" }));
        server.register("a@example.com", "alice", Some("")).await
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");

        // A wrong token is refused before any hashing.
        let work = server.state.hasher().work_done();
        server.register("a@example.com", "alice", Some("not-a-token")).await
            .assert_error(StatusCode::FORBIDDEN, "invite.invalid");
        assert_eq!(server.state.hasher().work_done(), work);

        let reply = server.register(" Alice@Example.com ", "alice", Some(&token)).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.json);
        assert_eq!(reply.json["email"], "alice@example.com");
        assert_eq!(reply.json["roles"], json!(["admin"]));
        assert_eq!(reply.json["must_change_password"], false);
        let user_id: Uuid = reply.json["id"].as_str().unwrap().parse().unwrap();
        let cookie = reply.session_cookie().expect("registration logs the user in");
        let me = server.get("/api/v1/me").session(&cookie).send().await;
        assert_eq!(me.json["id"], reply.json["id"]);

        let (used_by, used): (Option<Uuid>, bool) =
            sqlx::query_as("SELECT used_by_user_id, used_at IS NOT NULL FROM invites WHERE id = $1")
                .bind(invite_id)
                .fetch_one(server.pool())
                .await
                .unwrap();
        assert_eq!(used_by, Some(user_id));
        assert!(used);

        let audit = server.audit().await;
        assert_eq!(audit.len(), 1, "{audit:?}");
        let row = &audit[0];
        assert_eq!(row.action, "user.register");
        assert_eq!(row.actor_user_id, Some(user_id));
        assert_eq!(row.target_type.as_deref(), Some("user"));
        assert_eq!(row.target_id, Some(user_id));
        assert_eq!(row.ip.as_deref(), Some("203.0.113.7"));
        assert_eq!(
            row.details(),
            json!({ "via": "invite", "invite_id": invite_id, "mode": "invite" })
        );
        assert!(!row.details.contains(&token));
        assert!(!row.details.contains(PASSWORD));
    }
}

db_test! {
    async fn open_mode_registers_without_a_token_and_still_uses_a_given_one(pool: PgPool) {
        let server = Server::new(pool);
        server.set_mode(RegistrationMode::Open).await;

        let reply = server.register("a@example.com", "alice", None).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.json);
        assert_eq!(reply.json["roles"], json!(["user"]));
        assert_eq!(reply.json["permissions"], json!(["stats.view_public"]));

        // A given token must work, and its role applies.
        server.register("b@example.com", "bob", Some("nope")).await
            .assert_error(StatusCode::FORBIDDEN, "invite.invalid");
        let (invite_id, token) = server.invite(ADMIN_ROLE_ID).await;
        let reply = server.register("b@example.com", "bob", Some(&token)).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.json);
        assert_eq!(reply.json["roles"], json!(["admin"]));

        let details: Vec<Value> = server
            .audit()
            .await
            .iter()
            .filter(|row| row.action == "user.register")
            .map(AuditRow::details)
            .collect();
        assert_eq!(
            details,
            [
                json!({ "via": "open", "mode": "open" }),
                json!({ "via": "invite", "invite_id": invite_id, "mode": "open" }),
            ]
        );
    }
}

db_test! {
    async fn registration_validates_the_input(pool: PgPool) {
        let server = Server::new(pool);
        server.set_mode(RegistrationMode::Open).await;
        let reply = server
            .post(
                "/api/v1/auth/register",
                json!({ "email": "nope", "username": "x", "password": "short" }),
            )
            .send()
            .await;
        reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        assert_eq!(
            reply.json["details"],
            json!({
                "email": "validation.email_invalid",
                "password": "validation.password_too_short",
                "username": "validation.username_too_short",
            })
        );
        // Taken email and username.
        server.user("a@example.com", "alice", USER_ROLE_ID, false).await;
        server.register("A@example.com", "other", None).await
            .assert_error(StatusCode::CONFLICT, "users.email_taken");
        server.register("b@example.com", "ALICE", None).await
            .assert_error(StatusCode::CONFLICT, "users.username_taken");
    }
}

db_test! {
    async fn an_invite_works_once(pool: PgPool) {
        let server = Server::new(pool);
        server.set_mode(RegistrationMode::Invite).await;
        let (_, token) = server.invite(USER_ROLE_ID).await;
        assert_eq!(server.register("a@example.com", "alice", Some(&token)).await.status, StatusCode::CREATED);
        server.register("b@example.com", "bob", Some(&token)).await
            .assert_error(StatusCode::FORBIDDEN, "invite.invalid");
        assert_eq!(server.count("SELECT count(*) FROM users WHERE username IN ('alice', 'bob')").await, 1);
    }
}

db_test! {
    async fn a_failed_registration_leaves_the_invite_unused(pool: PgPool) {
        let server = Server::new(pool);
        server.set_mode(RegistrationMode::Invite).await;
        server.user("a@example.com", "alice", USER_ROLE_ID, false).await;
        let (_, token) = server.invite(USER_ROLE_ID).await;
        // The email is taken: the transaction rolls back, with the invite.
        server.register("a@example.com", "other", Some(&token)).await
            .assert_error(StatusCode::CONFLICT, "users.email_taken");
        assert_eq!(server.register("b@example.com", "bob", Some(&token)).await.status, StatusCode::CREATED);
    }
}

db_test! {
    async fn two_concurrent_registrations_with_one_invite_create_one_user(pool: PgPool) {
        let server = Server::new(pool);
        server.set_mode(RegistrationMode::Invite).await;
        let (_, token) = server.invite(USER_ROLE_ID).await;
        let (a, b) = tokio::join!(
            server.register("a@example.com", "alice", Some(&token)),
            server.register("b@example.com", "bob", Some(&token)),
        );
        let mut statuses = [a.status, b.status];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::CREATED, StatusCode::FORBIDDEN], "{a:?} {b:?}");
        let loser = if a.status == StatusCode::CREATED { &b } else { &a };
        assert_eq!(loser.code(), "invite.invalid");
        assert_eq!(server.count("SELECT count(*) FROM users WHERE username IN ('alice', 'bob')").await, 1);
        assert_eq!(server.count("SELECT count(*) FROM audit_log WHERE action = 'user.register'").await, 1);
    }
}

db_test! {
    async fn expired_and_revoked_invites_are_invalid(pool: PgPool) {
        let server = Server::new(pool);
        server.set_mode(RegistrationMode::Invite).await;
        let (expired_id, expired) = server.invite(USER_ROLE_ID).await;
        sqlx::query("UPDATE invites SET expires_at = now() - interval '1 second' WHERE id = $1")
            .bind(expired_id)
            .execute(server.pool())
            .await
            .unwrap();
        server.register("a@example.com", "alice", Some(&expired)).await
            .assert_error(StatusCode::FORBIDDEN, "invite.invalid");

        let (_, admin) = server.admin().await;
        let (revoked_id, revoked) = server.invite(USER_ROLE_ID).await;
        let reply = server.delete(&format!("/api/v1/admin/invites/{revoked_id}")).session(&admin).send().await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.json);
        server.register("a@example.com", "alice", Some(&revoked)).await
            .assert_error(StatusCode::FORBIDDEN, "invite.invalid");
        assert_eq!(server.count("SELECT count(*) FROM users WHERE username = 'alice'").await, 0);
    }
}

db_test! {
    async fn registration_is_limited_per_ip_before_any_work(pool: PgPool) {
        let server = Server::new(pool);
        server.set_mode(RegistrationMode::Open).await;
        for n in 0..crate::auth::limits::CREATION_PER_IP_BURST {
            // Invalid input: counts, and costs no hash.
            let reply = server.register(&format!("{n}"), "x", None).await;
            assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
        }
        let work = server.state.hasher().work_done();
        let reply = server.register("a@example.com", "alice", None).await;
        reply.assert_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
        assert_eq!(reply.headers.get(header::RETRY_AFTER).unwrap(), "90");
        assert_eq!(server.state.hasher().work_done(), work);
        // Setup shares the budget.
        server
            .post("/api/v1/setup", setup_body("t", "b@example.com", "bob"))
            .send()
            .await
            .assert_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
        // Another IP is not limited.
        let reply = server
            .post("/api/v1/auth/register", register_body("a@example.com", "alice", None))
            .via(server.router_from([198, 51, 100, 1]))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.json);
    }
}

db_test! {
    async fn an_invite_of_a_disabled_or_demoted_admin_is_invalid_and_stays_unused(pool: PgPool) {
        let server = Server::new(pool);
        server.set_mode(RegistrationMode::Invite).await;
        let (invite_id, token) = server.invite(USER_ROLE_ID).await;
        let inviter: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE username = 'inviter'")
            .fetch_one(server.pool())
            .await
            .unwrap();
        let unused = || async {
            sqlx::query_scalar::<_, bool>("SELECT used_at IS NULL AND used_by_user_id IS NULL FROM invites WHERE id = $1")
                .bind(invite_id)
                .fetch_one(server.pool())
                .await
                .unwrap()
        };

        // Disabled: the invite does not work.
        sqlx::query("UPDATE users SET is_active = false WHERE id = $1")
            .bind(inviter)
            .execute(server.pool())
            .await
            .unwrap();
        server.register("a@example.com", "alice", Some(&token)).await
            .assert_error(StatusCode::FORBIDDEN, "invite.invalid");
        assert!(unused().await);

        // Active again, but demoted to a plain user: still not.
        sqlx::query("UPDATE users SET is_active = true WHERE id = $1")
            .bind(inviter)
            .execute(server.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE user_roles SET role_id = $2 WHERE user_id = $1")
            .bind(inviter)
            .bind(USER_ROLE_ID)
            .execute(server.pool())
            .await
            .unwrap();
        server.register("a@example.com", "alice", Some(&token)).await
            .assert_error(StatusCode::FORBIDDEN, "invite.invalid");
        assert!(unused().await);
        assert_eq!(server.count("SELECT count(*) FROM users WHERE username = 'alice'").await, 0);

        // An admin again: the same invite works.
        sqlx::query("UPDATE user_roles SET role_id = $2 WHERE user_id = $1")
            .bind(inviter)
            .bind(ADMIN_ROLE_ID)
            .execute(server.pool())
            .await
            .unwrap();
        assert_eq!(server.register("a@example.com", "alice", Some(&token)).await.status, StatusCode::CREATED);
        assert!(!unused().await);
    }
}

db_test! {
    async fn invites_consume_checks_the_creator_in_the_same_statement(pool: PgPool) {
        let server = Server::new(pool);
        let (invite_id, token) = server.invite(USER_ROLE_ID).await;
        sqlx::query("UPDATE users SET is_active = false WHERE username = 'inviter'")
            .execute(server.pool())
            .await
            .unwrap();
        let mut conn = server.pool().acquire().await.unwrap();
        assert!(!invites::is_usable(&mut conn, &token).await.unwrap());
        assert!(invites::consume(&mut conn, &token).await.unwrap().is_none());
        let used: bool = sqlx::query_scalar("SELECT used_at IS NOT NULL FROM invites WHERE id = $1")
            .bind(invite_id)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert!(!used);
    }
}

db_test! {
    async fn usernames_must_be_ascii_and_emails_are_compared_in_nfc(pool: PgPool) {
        let server = Server::new(pool);
        server.set_mode(RegistrationMode::Open).await;
        // A Cyrillic а (U+0430) that looks like the Latin a.
        let reply = server.register("a@example.com", "\u{430}lice", None).await;
        reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        assert_eq!(reply.json["details"], json!({ "username": "validation.username_invalid" }));

        // `é` composed and decomposed: one account, which logs in with either spelling.
        let reply = server.register("Jos\u{e9}@example.com", "jose", None).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.json);
        assert_eq!(reply.json["email"], "jos\u{e9}@example.com");
        server.register("jose\u{301}@example.com", "jose2", None).await
            .assert_error(StatusCode::CONFLICT, "users.email_taken");
        server.login("JOSE\u{301}@example.com", PASSWORD).await;
    }
}
