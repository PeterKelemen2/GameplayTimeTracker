//! The devices API, revocation and device succession ([ADR 0043]).
//!
//! [ADR 0043]: ../../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md

use axum::http::StatusCode;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use super::{PASSWORD, Server, pairing::Tokens};
use crate::testing::db_test;

db_test! {
    async fn users_list_rename_and_restrict_their_devices(pool: PgPool) {
        let server = Server::new(pool);
        let (alice, cookie) = server.logged_in("alice@example.com", "alice").await;
        let first = server.pair(&cookie, None).await;
        let second = server.pair(&cookie, None).await;

        let list = server.get("/api/v1/devices").session(&cookie).send().await;
        assert_eq!(list.status, StatusCode::OK, "{}", list.json);
        let ids: Vec<&str> = list.json.as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap()).collect();
        assert_eq!(ids, [second.device.to_string(), first.device.to_string()]);
        assert_eq!(list.json[0]["name"], "Gaming PC");
        assert!(list.json[0]["last_seen"].is_string());

        let uri = format!("/api/v1/devices/{}", first.device);
        let reply = server.patch(&uri, json!({ "name": " Laptop ", "can_download": false })).session(&cookie).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(reply.json["name"], "Laptop");
        assert_eq!(reply.json["can_upload"], true);
        assert_eq!(reply.json["can_download"], false);
        // The same values again change nothing and write no audit row.
        let reply = server.patch(&uri, json!({ "name": "Laptop", "can_download": false })).session(&cookie).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        // A bad name, an unknown field.
        let reply = server.patch(&uri, json!({ "name": "" })).session(&cookie).send().await;
        reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        assert_eq!(reply.json["details"], json!({ "name": "validation.required" }));
        server.patch(&uri, json!({ "revoked": true })).session(&cookie).send().await
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        // The desktop sees its new permissions.
        let me = server.get("/api/v1/devices/me").bearer(&first.access).send().await;
        assert_eq!(me.json["can_download"], false);

        let updates: Vec<_> = server.audit().await.into_iter().filter(|row| row.action == "device.update").collect();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].actor_user_id, Some(alice));
        assert_eq!(updates[0].target_id, Some(first.device));
        assert_eq!(
            updates[0].details(),
            json!({ "name": { "before": "Gaming PC", "after": "Laptop" }, "can_download": { "before": true, "after": false } })
        );
    }
}

db_test! {
    async fn revoking_a_device_ends_its_session_and_it_cannot_change_any_more(pool: PgPool) {
        let server = Server::new(pool);
        let (alice, cookie) = server.logged_in("alice@example.com", "alice").await;
        let tokens = server.pair(&cookie, None).await;
        let other = server.pair(&cookie, None).await;
        let uri = format!("/api/v1/devices/{}", tokens.device);

        let reply = server.delete(&uri).session(&cookie).send().await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.json);
        assert!(!server.bearer_works(&tokens.access).await);
        server.refresh(&tokens.refresh).await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");
        assert!(server.bearer_works(&other.access).await);
        // Again: nothing changes, no second audit row.
        assert_eq!(server.delete(&uri).session(&cookie).send().await.status, StatusCode::NO_CONTENT);
        server.patch(&uri, json!({ "name": "X" })).session(&cookie).send().await
            .assert_error(StatusCode::CONFLICT, "devices.revoked");

        // Revoked devices stay in the list.
        let list = server.get("/api/v1/devices").session(&cookie).send().await;
        let revoked = list.json.as_array().unwrap().iter().find(|d| d["id"] == json!(tokens.device)).unwrap();
        assert!(revoked["revoked_at"].is_string());

        // The desktop's own Disconnect.
        let reply = server.delete("/api/v1/devices/me").bearer(&other.access).send().await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.json);
        assert!(server.device_revoked(other.device).await);
        assert!(!server.bearer_works(&other.access).await);
        server.delete("/api/v1/devices/me").bearer(&other.access).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");

        let revokes: Vec<_> = server.audit().await.into_iter().filter(|row| row.action == "device.revoke").collect();
        assert_eq!(revokes.len(), 2);
        assert_eq!((revokes[0].actor_user_id, revokes[0].target_id), (Some(alice), Some(tokens.device)));
        assert_eq!(revokes[0].details(), json!({ "from": "web" }));
        assert_eq!((revokes[1].actor_user_id, revokes[1].target_id), (Some(alice), Some(other.device)));
        assert_eq!(revokes[1].details(), json!({ "from": "desktop" }));
    }
}

db_test! {
    async fn another_users_device_id_is_not_found(pool: PgPool) {
        let server = Server::new(pool);
        let (_, alice) = server.logged_in("alice@example.com", "alice").await;
        let (_, bob) = server.logged_in("bob@example.com", "bob").await;
        let tokens = server.pair(&alice, None).await;
        let uri = format!("/api/v1/devices/{}", tokens.device);

        server.patch(&uri, json!({ "name": "Mine now" })).session(&bob).send().await
            .assert_error(StatusCode::NOT_FOUND, "not_found");
        server.delete(&uri).session(&bob).send().await.assert_error(StatusCode::NOT_FOUND, "not_found");
        for unknown in [format!("/api/v1/devices/{}", Uuid::now_v7()), "/api/v1/devices/not-a-uuid".to_owned()] {
            server.patch(&unknown, json!({ "name": "X" })).session(&alice).send().await
                .assert_error(StatusCode::NOT_FOUND, "not_found");
            server.delete(&unknown).session(&alice).send().await.assert_error(StatusCode::NOT_FOUND, "not_found");
        }
        let list = server.get("/api/v1/devices").session(&bob).send().await;
        assert_eq!(list.json, json!([]));

        assert!(server.bearer_works(&tokens.access).await);
        let me = server.get("/api/v1/devices/me").bearer(&tokens.access).send().await;
        assert_eq!(me.json["name"], "Gaming PC");
        assert!(server.audit().await.iter().all(|row| row.action == "device.pair"));
    }
}

db_test! {
    async fn a_password_change_a_reset_and_disabling_revoke_every_device(pool: PgPool) {
        let server = Server::new(pool);
        let (_, admin) = server.admin().await;
        let (alice, cookie) = server.logged_in("alice@example.com", "alice").await;

        // The user's own password change: the current web session stays, every device goes.
        let tokens = server.pair(&cookie, None).await;
        let reply = server
            .post("/api/v1/me/password", json!({ "current_password": PASSWORD, "new_password": "another long password" }))
            .session(&cookie)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.json);
        assert!(!server.bearer_works(&tokens.access).await);
        assert!(server.device_revoked(tokens.device).await);
        server.refresh(&tokens.refresh).await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");
        assert_eq!(server.get("/api/v1/me").session(&cookie).send().await.status, StatusCode::OK);

        // An admin's reset.
        let tokens = server.pair(&cookie, None).await;
        let reply = server
            .post(&format!("/api/v1/admin/users/{alice}/password-reset"), json!({ "temporary_password": "temporary password 1" }))
            .session(&admin)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.json);
        assert!(server.device_revoked(tokens.device).await);
        assert!(!server.bearer_works(&tokens.access).await);
        let reset = server.audit().await.into_iter().rfind(|row| row.action == "user.password_reset").unwrap();
        assert_eq!(reset.details(), json!({ "revoked_sessions": 2, "revoked_devices": 1 }));

        // Disabling the user.
        sqlx::query("UPDATE users SET must_change_password = false WHERE id = $1").bind(alice).execute(server.pool()).await.unwrap();
        let cookie = server.login("alice@example.com", "temporary password 1").await;
        let tokens = server.pair(&cookie, None).await;
        let reply = server.patch(&format!("/api/v1/admin/users/{alice}"), json!({ "is_active": false })).session(&admin).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert!(server.device_revoked(tokens.device).await);
        let disable = server.audit().await.into_iter().rfind(|row| row.action == "user.disable").unwrap();
        assert_eq!(disable.details()["revoked_devices"], 1);
    }
}

db_test! {
    async fn device_succession_moves_the_old_devices_rows_for_the_same_user_only(pool: PgPool) {
        let server = Server::new(pool);
        let (alice, alice_cookie) = server.logged_in("alice@example.com", "alice").await;
        let (bob, bob_cookie) = server.logged_in("bob@example.com", "bob").await;
        let old = server.pair(&alice_cookie, None).await;
        let bobs = server.pair(&bob_cookie, None).await;

        // A mapping, a session and an imported offset on each device.
        async fn seed(server: &Server, user: Uuid, device: Uuid) {
            let user_game = Uuid::now_v7();
            sqlx::query("INSERT INTO user_games (id, user_id, display_name, created_at) VALUES ($1, $2, 'Game', now())")
                .bind(user_game).bind(user).execute(server.pool()).await.unwrap();
            sqlx::query(
                "INSERT INTO device_game_mappings (id, device_id, local_game_id, user_game_id, created_at)
                 VALUES (gen_random_uuid(), $1, gen_random_uuid(), $2, now())",
            )
            .bind(device).bind(user_game).execute(server.pool()).await.unwrap();
            sqlx::query(
                "INSERT INTO game_sessions (id, user_id, user_game_id, device_id, local_session_id, started_at, ended_at, created_at)
                 VALUES (gen_random_uuid(), $1, $2, $3, gen_random_uuid(), now() - interval '2 hours', now() - interval '1 hour', now())",
            )
            .bind(user).bind(user_game).bind(device).execute(server.pool()).await.unwrap();
            sqlx::query(
                "INSERT INTO imported_offsets (user_id, legacy_key, user_game_id, device_id, seconds, created_at)
                 VALUES ($1, gen_random_uuid(), $2, $3, 3600, now())",
            )
            .bind(user).bind(user_game).bind(device).execute(server.pool()).await.unwrap();
        }
        seed(&server, alice, old.device).await;
        seed(&server, bob, bobs.device).await;
        let rows_of = |device: Uuid| {
            let pool = server.pool().clone();
            async move {
                let mut counts = Vec::new();
                for sql in [
                    "SELECT count(*) FROM device_game_mappings WHERE device_id = $1",
                    "SELECT count(*) FROM game_sessions WHERE device_id = $1",
                    "SELECT count(*) FROM imported_offsets WHERE device_id = $1",
                ] {
                    counts.push(sqlx::query_scalar::<_, i64>(sql).bind(device).fetch_one(&pool).await.unwrap());
                }
                counts
            }
        };

        // Another user's device: ignored, nothing moves, nothing is revoked.
        let stranger = server.pair(&alice_cookie, Some(bobs.device)).await;
        assert!(!server.device_revoked(bobs.device).await);
        assert!(server.bearer_works(&bobs.access).await);
        assert_eq!(rows_of(bobs.device).await, [1, 1, 1]);
        assert_eq!(rows_of(stranger.device).await, [0, 0, 0]);
        // An unknown ID: ignored too.
        let unknown = server.pair(&alice_cookie, Some(Uuid::now_v7())).await;
        assert_eq!(rows_of(unknown.device).await, [0, 0, 0]);

        // The same user's earlier device: revoked, and its rows move.
        let new = server.pair(&alice_cookie, Some(old.device)).await;
        assert!(server.device_revoked(old.device).await);
        assert!(!server.bearer_works(&old.access).await);
        server.refresh(&old.refresh).await.assert_error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");
        assert_eq!(rows_of(old.device).await, [0, 0, 0]);
        assert_eq!(rows_of(new.device).await, [1, 1, 1]);
        assert!(server.bearer_works(&new.access).await);
        assert_eq!(rows_of(bobs.device).await, [1, 1, 1]);

        let pairs: Vec<_> = server.audit().await.into_iter().filter(|row| row.action == "device.pair").collect();
        let last = pairs.last().unwrap();
        assert_eq!(last.target_id, Some(new.device));
        assert_eq!(last.details()["previous_device_id"], json!(old.device));
        // The ignored ones do not name a previous device.
        assert!(pairs.iter().filter(|row| row.target_id == Some(stranger.device)).all(|row| row.details().get("previous_device_id").is_none()));

        // A repeated succession from the already moved device changes nothing more.
        let again: Tokens = server.pair(&alice_cookie, Some(old.device)).await;
        assert_eq!(rows_of(again.device).await, [0, 0, 0]);
        assert_eq!(rows_of(new.device).await, [1, 1, 1]);
    }
}
