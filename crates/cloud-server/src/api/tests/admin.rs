//! The admin API: permissions, users, roles, the last-admin guard, password resets, invites and the registration
//! mode, each with its audit entry.

use super::*;

const TEMPORARY: &str = "temporary password 1";

/// Every admin route, with a body that would pass the JSON parsing.
fn admin_routes(id: Uuid) -> Vec<(Method, String, Option<Value>)> {
    vec![
        (Method::GET, "/api/v1/admin/users".into(), None),
        (
            Method::POST,
            "/api/v1/admin/users".into(),
            Some(
                json!({ "email": "x@example.com", "username": "xx_x", "password": PASSWORD, "role": "user" }),
            ),
        ),
        (
            Method::PATCH,
            format!("/api/v1/admin/users/{id}"),
            Some(json!({ "is_active": false })),
        ),
        (
            Method::PUT,
            format!("/api/v1/admin/users/{id}/roles"),
            Some(json!({ "roles": ["user"] })),
        ),
        (
            Method::POST,
            format!("/api/v1/admin/users/{id}/password-reset"),
            Some(json!({ "temporary_password": TEMPORARY })),
        ),
        (Method::GET, "/api/v1/admin/roles".into(), None),
        (Method::GET, "/api/v1/admin/invites".into(), None),
        (
            Method::POST,
            "/api/v1/admin/invites".into(),
            Some(json!({ "role": "user" })),
        ),
        (Method::DELETE, format!("/api/v1/admin/invites/{id}"), None),
        (
            Method::GET,
            "/api/v1/admin/settings/registration".into(),
            None,
        ),
        (
            Method::PUT,
            "/api/v1/admin/settings/registration".into(),
            Some(json!({ "mode": "open" })),
        ),
    ]
}

impl Server {
    fn admin_call(&self, method: &Method, uri: &str, body: Option<&Value>) -> Call {
        let call = self.call(method.clone(), uri);
        match body {
            Some(body) => call.json(body.clone()),
            None => call,
        }
    }

    async fn audit_actions(&self) -> Vec<String> {
        self.audit()
            .await
            .into_iter()
            .map(|row| row.action)
            .collect()
    }

    async fn is_active(&self, id: Uuid) -> bool {
        sqlx::query_scalar("SELECT is_active FROM users WHERE id = $1")
            .bind(id)
            .fetch_one(self.pool())
            .await
            .unwrap()
    }

    async fn active_admins(&self) -> i64 {
        self.count(
            "SELECT count(*) FROM users u JOIN user_roles ur ON ur.user_id = u.id
             WHERE ur.role_id = '00000000-0000-7000-8000-000000000001' AND u.is_active",
        )
        .await
    }
}

/// Every audit row's details: no password, no token.
fn assert_no_secrets(rows: &[AuditRow], secrets: &[&str]) {
    for row in rows {
        for secret in secrets {
            assert!(!row.details.contains(secret), "{row:?} holds {secret}");
        }
    }
}

db_test! {
    async fn every_admin_route_needs_a_session_and_the_permission(pool: PgPool) {
        let server = Server::new(pool);
        let (admin_id, _) = server.admin().await;
        server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        let user = server.login("alice@example.com", PASSWORD).await;

        for (method, uri, body) in admin_routes(admin_id) {
            server
                .admin_call(&method, &uri, body.as_ref())
                .send()
                .await
                .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
            let reply = server.admin_call(&method, &uri, body.as_ref()).session(&user).send().await;
            assert_eq!(reply.status, StatusCode::FORBIDDEN, "{method} {uri}: {}", reply.json);
            assert_eq!(reply.code(), "auth.forbidden", "{method} {uri}");
            // A body that does not parse still gets the 403: the permission is checked first.
            if body.is_some() {
                let reply = server.admin_call(&method, &uri, Some(&json!([1]))).session(&user).send().await;
                assert_eq!(reply.code(), "auth.forbidden", "{method} {uri}");
            }
        }
        // Nothing changed.
        assert!(server.audit().await.is_empty());
        assert!(server.is_active(admin_id).await);
        assert_eq!(server.count("SELECT count(*) FROM invites").await, 0);
    }
}

db_test! {
    async fn an_admin_creates_a_user_who_must_change_the_password(pool: PgPool) {
        let server = Server::new(pool);
        let (admin_id, admin) = server.admin().await;

        let reply = server
            .post(
                "/api/v1/admin/users",
                json!({ "email": " Bob@Example.com ", "username": "bob", "password": PASSWORD, "role": "user" }),
            )
            .session(&admin)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.json);
        assert_eq!(reply.json["email"], "bob@example.com");
        assert_eq!(reply.json["roles"], json!(["user"]));
        assert_eq!(reply.json["must_change_password"], true);
        assert_eq!(reply.json["is_active"], true);
        let bob: Uuid = reply.json["id"].as_str().unwrap().parse().unwrap();

        let bob_session = server.login("bob@example.com", PASSWORD).await;
        server.get("/api/v1/me/sessions").session(&bob_session).send().await
            .assert_error(StatusCode::FORBIDDEN, "auth.password_change_required");

        let audit = server.audit().await;
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action, "user.create");
        assert_eq!(audit[0].actor_user_id, Some(admin_id));
        assert_eq!(audit[0].target_type.as_deref(), Some("user"));
        assert_eq!(audit[0].target_id, Some(bob));
        assert_eq!(audit[0].ip.as_deref(), Some("203.0.113.7"));
        assert_eq!(audit[0].details(), json!({ "email": "bob@example.com", "username": "bob", "role": "user" }));
        assert_no_secrets(&audit, &[PASSWORD]);

        // The list, oldest first.
        let list = server.get("/api/v1/admin/users").session(&admin).send().await;
        assert_eq!(list.status, StatusCode::OK);
        let names: Vec<&str> = list.json.as_array().unwrap().iter().map(|u| u["username"].as_str().unwrap()).collect();
        assert_eq!(names, ["root", "bob"]);
        assert_eq!(list.json[0]["roles"], json!(["admin"]));
        assert!(list.json[0].get("password_hash").is_none());

        // Bad input: every field at once, and no row.
        let reply = server
            .post(
                "/api/v1/admin/users",
                json!({ "email": "nope", "username": "b", "password": "short", "role": "boss" }),
            )
            .session(&admin)
            .send()
            .await;
        reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        assert_eq!(
            reply.json["details"],
            json!({
                "email": "validation.email_invalid",
                "password": "validation.password_too_short",
                "role": "validation.role_unknown",
                "username": "validation.username_too_short",
            })
        );
        server
            .post(
                "/api/v1/admin/users",
                json!({ "email": "bob@example.com", "username": "bobby", "password": PASSWORD, "role": "user" }),
            )
            .session(&admin)
            .send()
            .await
            .assert_error(StatusCode::CONFLICT, "users.email_taken");
        assert_eq!(server.audit().await.len(), 1);

        // NFC before lower case: a decomposed `é` is the same email as a composed one.
        let create = |email: &str, username: &str| {
            server
                .post(
                    "/api/v1/admin/users",
                    json!({ "email": email, "username": username, "password": PASSWORD, "role": "user" }),
                )
                .session(&admin)
                .send()
        };
        let reply = create("Ren\u{e9}@example.com", "rene").await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.json);
        create("rene\u{301}@example.com", "rene2").await.assert_error(StatusCode::CONFLICT, "users.email_taken");
        // ASCII usernames only.
        let reply = create("c@example.com", "\u{441}arol").await;
        assert_eq!(reply.json["details"], json!({ "username": "validation.username_invalid" }));
    }
}

db_test! {
    async fn disabling_a_user_ends_their_sessions_and_enabling_lets_them_back(pool: PgPool) {
        let server = Server::new(pool);
        let (admin_id, admin) = server.admin().await;
        let alice = server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        let session = server.login("alice@example.com", PASSWORD).await;
        let uri = format!("/api/v1/admin/users/{alice}");

        let reply = server.patch(&uri, json!({ "is_active": false })).session(&admin).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(reply.json["is_active"], false);
        server.get("/api/v1/me").session(&session).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        assert_eq!(
            server.count("SELECT count(*) FROM auth_sessions WHERE revoked_at IS NULL AND user_id <> (SELECT id FROM users WHERE username = 'root')").await,
            0
        );
        server.try_login_fails("alice@example.com").await;

        // Again: nothing changes, no audit row.
        assert_eq!(server.patch(&uri, json!({ "is_active": false })).session(&admin).send().await.status, StatusCode::OK);

        let reply = server.patch(&uri, json!({ "is_active": true })).session(&admin).send().await;
        assert_eq!(reply.json["is_active"], true);
        server.login("alice@example.com", PASSWORD).await;

        // The display name: set, unchanged, cleared with null; a field that is left out stays.
        let reply = server.patch(&uri, json!({ "display_name": "Alice A." })).session(&admin).send().await;
        assert_eq!(reply.json["display_name"], "Alice A.");
        server.patch(&uri, json!({ "display_name": "Alice A." })).session(&admin).send().await;
        let reply = server.patch(&uri, json!({ "is_active": true })).session(&admin).send().await;
        assert_eq!(reply.json["display_name"], "Alice A.");
        let reply = server.patch(&uri, json!({ "display_name": null })).session(&admin).send().await;
        assert!(reply.json["display_name"].is_null(), "{}", reply.json);
        server.patch(&uri, json!({ "display_name": "\u{7}" })).session(&admin).send().await
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");

        let audit = server.audit().await;
        let actions: Vec<&str> = audit.iter().map(|row| row.action.as_str()).collect();
        assert_eq!(actions, ["user.disable", "user.enable", "user.update", "user.update"]);
        assert!(audit.iter().all(|row| row.actor_user_id == Some(admin_id) && row.target_id == Some(alice)));
        assert_eq!(
            audit[0].details(),
            json!({ "is_active": { "before": true, "after": false }, "revoked_sessions": 1, "revoked_devices": 0 })
        );
        assert_eq!(audit[2].details(), json!({ "display_name": { "before": null, "after": "Alice A." } }));

        // Unknown users.
        server.patch(&format!("/api/v1/admin/users/{}", Uuid::now_v7()), json!({ "is_active": false }))
            .session(&admin).send().await.assert_error(StatusCode::NOT_FOUND, "not_found");
        server.patch("/api/v1/admin/users/not-a-uuid", json!({})).session(&admin).send().await
            .assert_error(StatusCode::NOT_FOUND, "not_found");
    }
}

impl Server {
    async fn try_login_fails(&self, email: &str) {
        self.post(
            "/api/v1/auth/login",
            json!({ "email": email, "password": PASSWORD }),
        )
        .send()
        .await
        .assert_error(StatusCode::UNAUTHORIZED, "auth.invalid_credentials");
    }
}

db_test! {
    async fn an_admin_cannot_disable_themselves_or_the_last_admin(pool: PgPool) {
        let server = Server::new(pool);
        let (root, admin) = server.admin().await;
        server.patch(&format!("/api/v1/admin/users/{root}"), json!({ "is_active": false }))
            .session(&admin).send().await
            .assert_error(StatusCode::CONFLICT, "users.cannot_disable_self");

        // With a second admin: root may drop its own admin role, once.
        let other = server.user("other@example.com", "other", ADMIN_ROLE_ID, false).await;
        // `other` is disabled, so root is the last active admin.
        let reply = server.patch(&format!("/api/v1/admin/users/{other}"), json!({ "is_active": false }))
            .session(&admin).send().await;
        assert_eq!(reply.status, StatusCode::OK);
        server.put(&format!("/api/v1/admin/users/{root}/roles"), json!({ "roles": ["user"] }))
            .session(&admin).send().await
            .assert_error(StatusCode::CONFLICT, "users.last_admin");
        // A disabled admin can lose the role: it does not count.
        let reply = server.put(&format!("/api/v1/admin/users/{other}/roles"), json!({ "roles": ["user"] }))
            .session(&admin).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(server.active_admins().await, 1);
        assert_eq!(server.audit_actions().await, ["user.disable", "role.set"]);
    }
}

db_test! {
    async fn a_disabled_admin_does_not_count_as_another_admin(pool: PgPool) {
        let server = Server::new(pool);
        let (root, admin) = server.admin().await;
        let other_id = server.user("other@example.com", "other", ADMIN_ROLE_ID, false).await;
        let other = server.login("other@example.com", PASSWORD).await;
        // With another active admin, root may drop its own admin role, and then no longer manages users.
        let reply = server.put(&format!("/api/v1/admin/users/{root}/roles"), json!({ "roles": ["user"] }))
            .session(&admin).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        server.get("/api/v1/admin/users").session(&admin).send().await
            .assert_error(StatusCode::FORBIDDEN, "auth.forbidden");

        // root is an admin again, but disabled: `other` is still the last active admin.
        sqlx::query("UPDATE users SET is_active = false WHERE id = $1").bind(root).execute(server.pool()).await.unwrap();
        users::grant_role(&mut server.pool().acquire().await.unwrap(), root, ADMIN_ROLE_ID).await.unwrap();
        server.put(&format!("/api/v1/admin/users/{other_id}/roles"), json!({ "roles": [] }))
            .session(&other).send().await
            .assert_error(StatusCode::CONFLICT, "users.last_admin");
        server.patch(&format!("/api/v1/admin/users/{other_id}"), json!({ "is_active": false }))
            .session(&other).send().await
            .assert_error(StatusCode::CONFLICT, "users.cannot_disable_self");
        assert_eq!(server.active_admins().await, 1);
        assert_eq!(server.audit_actions().await, ["role.set"]);
    }
}

/// Two admins act on each other at the same time. Whatever the order, one active admin stays.
///
/// To make the two requests overlap for sure, a third transaction holds both users' rows while the requests start,
/// and lets go only when both wait on a lock in Postgres. With the advisory lock, one waits for it and runs second, and
/// sees the first one's change; without it, both would wait on the row locks, then both count the other as an active
/// admin, and both win.
async fn race_two_admins(
    server: &Server,
    body_a: Value,
    body_b: Value,
    path: &str,
    method: Method,
) {
    let a = server
        .user("a@example.com", "admin_a", ADMIN_ROLE_ID, false)
        .await;
    let b = server
        .user("b@example.com", "admin_b", ADMIN_ROLE_ID, false)
        .await;
    let session_a = server.login("a@example.com", PASSWORD).await;
    let session_b = server.login("b@example.com", PASSWORD).await;

    let mut blocker = server.pool().begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = ANY($1) FOR NO KEY UPDATE")
        .bind([a, b])
        .execute(&mut *blocker)
        .await
        .unwrap();
    let ra = tokio::spawn(
        server
            .call(method.clone(), &format!("/api/v1/admin/users/{b}{path}"))
            .json(body_a)
            .session(&session_a)
            .send(),
    );
    let rb = tokio::spawn(
        server
            .call(method.clone(), &format!("/api/v1/admin/users/{a}{path}"))
            .json(body_b)
            .session(&session_b)
            .send(),
    );
    let mut waited = 0;
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(server.pool())
        .await
        .unwrap();
        if waiting >= 2 {
            break;
        }
        waited += 1;
        assert!(waited < 500, "the requests never both waited on a lock");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    blocker.rollback().await.unwrap();
    let (ra, rb) = (ra.await.unwrap(), rb.await.unwrap());

    let ok = [&ra, &rb]
        .iter()
        .filter(|r| r.status == StatusCode::OK)
        .count();
    assert_eq!(ok, 1, "{ra:?} {rb:?}");
    let loser = if ra.status == StatusCode::OK {
        &rb
    } else {
        &ra
    };
    loser.assert_error(StatusCode::CONFLICT, "users.last_admin");
    assert_eq!(server.active_admins().await, 1);
    assert_eq!(server.audit().await.len(), 1);
}

db_test! {
    async fn two_admins_demoting_each_other_at_once_leave_one_admin(pool: PgPool) {
        let server = Server::new(pool);
        race_two_admins(&server, json!({ "roles": ["user"] }), json!({ "roles": ["user"] }), "/roles", Method::PUT).await;
    }
}

db_test! {
    async fn two_admins_disabling_each_other_at_once_leave_one_admin(pool: PgPool) {
        let server = Server::new(pool);
        race_two_admins(&server, json!({ "is_active": false }), json!({ "is_active": false }), "", Method::PATCH).await;
    }
}

db_test! {
    async fn an_admin_sets_roles_by_name(pool: PgPool) {
        let server = Server::new(pool);
        let (_, admin) = server.admin().await;
        let alice = server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        let uri = format!("/api/v1/admin/users/{alice}/roles");

        let reply = server.put(&uri, json!({ "roles": ["user", "admin", "user"] })).session(&admin).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(reply.json["roles"], json!(["admin", "user"]));
        // The new role works at once.
        let session = server.login("alice@example.com", PASSWORD).await;
        assert_eq!(server.get("/api/v1/admin/roles").session(&session).send().await.status, StatusCode::OK);

        // The same set again: no change, no row.
        server.put(&uri, json!({ "roles": ["admin", "user"] })).session(&admin).send().await;
        let reply = server.put(&uri, json!({ "roles": ["user", "root"] })).session(&admin).send().await;
        reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        assert_eq!(reply.json["details"], json!({ "roles": "validation.role_unknown" }));
        server.put(&format!("/api/v1/admin/users/{}/roles", Uuid::now_v7()), json!({ "roles": ["user"] }))
            .session(&admin).send().await.assert_error(StatusCode::NOT_FOUND, "not_found");

        let audit = server.audit().await;
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action, "role.set");
        assert_eq!(audit[0].details(), json!({ "before": ["user"], "after": ["admin", "user"] }));

        let roles = server.get("/api/v1/admin/roles").session(&admin).send().await;
        assert_eq!(roles.json[0]["name"], "admin");
        assert_eq!(roles.json[0]["permissions"].as_array().unwrap().len(), 7);
        assert_eq!(roles.json[1], json!({
            "name": "user",
            "description": "A regular account",
            "permissions": ["stats.view_public"],
        }));
    }
}

db_test! {
    async fn a_password_reset_ends_the_sessions_and_forces_a_change(pool: PgPool) {
        let server = Server::new(pool);
        let (_, admin) = server.admin().await;
        let alice = server.user("alice@example.com", "alice", USER_ROLE_ID, false).await;
        let session = server.login("alice@example.com", PASSWORD).await;
        let uri = format!("/api/v1/admin/users/{alice}/password-reset");

        server.post(&uri, json!({ "temporary_password": "short" })).session(&admin).send().await
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        let reply = server.post(&uri, json!({ "temporary_password": TEMPORARY })).session(&admin).send().await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.json);

        server.get("/api/v1/me").session(&session).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        server.try_login_fails("alice@example.com").await;
        let session = server.login("alice@example.com", TEMPORARY).await;
        let me = server.get("/api/v1/me").session(&session).send().await;
        assert_eq!(me.json["must_change_password"], true);

        server.post(&format!("/api/v1/admin/users/{}/password-reset", Uuid::now_v7()), json!({ "temporary_password": TEMPORARY }))
            .session(&admin).send().await.assert_error(StatusCode::NOT_FOUND, "not_found");

        let audit = server.audit().await;
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action, "user.password_reset");
        assert_eq!(audit[0].target_id, Some(alice));
        assert_eq!(audit[0].details(), json!({ "revoked_sessions": 1, "revoked_devices": 0 }));
        assert_no_secrets(&audit, &[TEMPORARY, PASSWORD]);
    }
}

db_test! {
    async fn admins_create_list_and_revoke_invites(pool: PgPool) {
        let server = Server::new(pool);
        let (root, admin) = server.admin().await;

        for (body, field) in [
            (json!({ "role": "user", "expires_in_hours": 0 }), "expires_in_hours"),
            (json!({ "role": "user", "expires_in_hours": 721 }), "expires_in_hours"),
            (json!({ "role": "boss" }), "role"),
        ] {
            let reply = server.post("/api/v1/admin/invites", body).session(&admin).send().await;
            reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
            assert!(reply.json["details"].get(field).is_some(), "{}", reply.json);
        }

        let reply = server.post("/api/v1/admin/invites", json!({ "role": "admin" })).session(&admin).send().await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.json);
        let used_token = reply.json["token"].as_str().unwrap().to_owned();
        assert!(crate::auth::token::is_secret_shaped(&used_token));
        assert_eq!(reply.json["path"], format!("/invite?token={used_token}"));
        let used_id: Uuid = reply.json["id"].as_str().unwrap().parse().unwrap();
        // The default lifetime: 7 days.
        let hours: f64 = sqlx::query_scalar("SELECT extract(epoch FROM expires_at - created_at)::float8 / 3600 FROM invites WHERE id = $1")
            .bind(used_id).fetch_one(server.pool()).await.unwrap();
        assert!((hours - 168.0).abs() < 0.01, "{hours}");
        let stored: String = sqlx::query_scalar("SELECT token_hash FROM invites WHERE id = $1")
            .bind(used_id).fetch_one(server.pool()).await.unwrap();
        assert_eq!(stored, crate::auth::token::hash_hex(&used_token));

        let reply = server.post("/api/v1/admin/invites", json!({ "role": "user", "expires_in_hours": 1 }))
            .session(&admin).send().await;
        let active_token = reply.json["token"].as_str().unwrap().to_owned();
        let active_id: Uuid = reply.json["id"].as_str().unwrap().parse().unwrap();
        let reply = server.post("/api/v1/admin/invites", json!({ "role": "user", "expires_in_hours": 720 }))
            .session(&admin).send().await;
        let expired_token = reply.json["token"].as_str().unwrap().to_owned();
        let expired_id: Uuid = reply.json["id"].as_str().unwrap().parse().unwrap();
        sqlx::query("UPDATE invites SET expires_at = now() - interval '1 second' WHERE id = $1")
            .bind(expired_id).execute(server.pool()).await.unwrap();

        // Use one.
        let mut conn = server.pool().acquire().await.unwrap();
        crate::settings::set_registration_mode(&mut conn, protocol::RegistrationMode::Invite).await.unwrap();
        drop(conn);
        let reply = server
            .post("/api/v1/auth/register", json!({ "email": "new@example.com", "username": "newbie", "password": PASSWORD, "invite_token": used_token }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.json);
        let newbie = reply.json["id"].clone();

        let list = server.get("/api/v1/admin/invites").session(&admin).send().await;
        assert_eq!(list.status, StatusCode::OK);
        let text = list.json.to_string();
        for token in [&used_token, &active_token, &expired_token] {
            assert!(!text.contains(token.as_str()), "the list shows a token");
        }
        let by_id = |id: Uuid| {
            list.json.as_array().unwrap().iter().find(|i| i["id"] == json!(id)).unwrap().clone()
        };
        let used = by_id(used_id);
        assert_eq!(used["status"], "used");
        assert_eq!(used["role"], "admin");
        assert_eq!(used["used_by"], json!({ "id": newbie, "username": "newbie" }));
        assert_eq!(used["created_by"], json!({ "id": root, "username": "root" }));
        assert!(used["used_at"].is_string());
        assert_eq!(by_id(active_id)["status"], "active");
        assert!(by_id(active_id)["used_by"].is_null());
        assert_eq!(by_id(expired_id)["status"], "expired");

        // Revoke: a used or unknown invite is 404; an active or expired one goes.
        server.delete(&format!("/api/v1/admin/invites/{used_id}")).session(&admin).send().await
            .assert_error(StatusCode::NOT_FOUND, "not_found");
        server.delete(&format!("/api/v1/admin/invites/{}", Uuid::now_v7())).session(&admin).send().await
            .assert_error(StatusCode::NOT_FOUND, "not_found");
        server.delete("/api/v1/admin/invites/nope").session(&admin).send().await
            .assert_error(StatusCode::NOT_FOUND, "not_found");
        for id in [active_id, expired_id] {
            let reply = server.delete(&format!("/api/v1/admin/invites/{id}")).session(&admin).send().await;
            assert_eq!(reply.status, StatusCode::NO_CONTENT);
        }
        assert_eq!(server.count("SELECT count(*) FROM invites").await, 1);

        let audit = server.audit().await;
        let actions: Vec<&str> = audit.iter().map(|row| row.action.as_str()).collect();
        assert_eq!(
            actions,
            ["invite.create", "invite.create", "invite.create", "user.register", "invite.revoke", "invite.revoke"]
        );
        assert_eq!(audit[0].details(), json!({ "role": "admin", "expires_in_hours": 168 }));
        assert_eq!(audit[0].target_id, Some(used_id));
        assert_eq!(audit[4].target_id, Some(active_id));
        assert_eq!(audit[4].details(), json!({ "role": "user" }));
        assert_no_secrets(&audit, &[&used_token, &active_token, &expired_token, PASSWORD]);
        // Not even the stored hash.
        assert_no_secrets(&audit, &[&stored]);
    }
}

db_test! {
    async fn admins_read_and_set_the_registration_mode(pool: PgPool) {
        let server = Server::new(pool);
        let (admin_id, admin) = server.admin().await;
        let uri = "/api/v1/admin/settings/registration";

        let reply = server.get(uri).session(&admin).send().await;
        assert_eq!(reply.json, json!({ "mode": "closed" }));

        let reply = server.put(uri, json!({ "mode": "open" })).session(&admin).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(reply.json, json!({ "mode": "open" }));
        assert_eq!(server.get(uri).session(&admin).send().await.json, json!({ "mode": "open" }));
        assert_eq!(server.get("/api/v1/server-info").send().await.json["registration_mode"], "open");

        // The same mode again: no row. An unknown mode: 422.
        server.put(uri, json!({ "mode": "open" })).session(&admin).send().await;
        server.put(uri, json!({ "mode": "everyone" })).session(&admin).send().await
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        server.put(uri, json!({ "mode": "invite" })).session(&admin).send().await;

        let audit = server.audit().await;
        assert_eq!(audit.len(), 2);
        assert!(audit.iter().all(|row| row.action == "settings.registration_mode"
            && row.actor_user_id == Some(admin_id)
            && row.target_type.is_none()));
        assert_eq!(audit[0].details(), json!({ "before": "closed", "after": "open" }));
        assert_eq!(audit[1].details(), json!({ "before": "open", "after": "invite" }));
    }
}
