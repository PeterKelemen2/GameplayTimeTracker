//! Game identity and mapping ([ADR 0045]): `games:resolve`, `:map`, `GET /api/v1/user-games`, imported offsets and
//! the verification job.
//!
//! [ADR 0045]: ../../../../../docs/decisions/0045-game-identity-and-mapping.md

use std::sync::Arc;

use axum::http::{Method, StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    Reply, Server,
    pairing::Tokens,
    sgdb::{FakeSgdb, Mode, UNKNOWN_ID, server_with},
};
use crate::{
    auth::limits::{NEW_GAMES_PER_USER_BURST, NEW_GAMES_PER_USER_PERIOD, SGDB_PER_USER_BURST},
    games::{self, CatalogGame, Lookup, VerifyReport},
    hardening::{BODY_LIMIT, LARGE_BODY_LIMIT},
    testing::db_test,
};

const RESOLVE: &str = "/api/v1/devices/me/games:resolve";

impl Server {
    async fn resolve(&self, access: &str, games: Value) -> Reply {
        self.post(RESOLVE, json!({ "games": games }))
            .bearer(access)
            .send()
            .await
    }

    /// Resolves and returns the results, checking the status.
    async fn resolve_ok(&self, access: &str, games: Value) -> Vec<Value> {
        let reply = self.resolve(access, games).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        reply.json["results"].as_array().unwrap().clone()
    }

    async fn map(&self, access: &str, local: Uuid, body: Value) -> Reply {
        self.post(&format!("/api/v1/devices/me/games/{local}:map"), body)
            .bearer(access)
            .send()
            .await
    }

    /// Alice, logged in, with one paired device.
    async fn alice_device(&self) -> (Uuid, String, Tokens) {
        let (alice, cookie) = self.logged_in("alice@example.com", "alice").await;
        let tokens = self.pair(&cookie, None).await;
        (alice, cookie, tokens)
    }

    /// A finished session of a device for a user game.
    async fn add_session(&self, user: Uuid, user_game: Uuid, device: Uuid) {
        sqlx::query(
            "INSERT INTO game_sessions (id, user_id, user_game_id, device_id, local_session_id, started_at, ended_at, created_at)
             VALUES (gen_random_uuid(), $1, $2, $3, gen_random_uuid(), now() - interval '2 hours', now() - interval '1 hour', now())",
        )
        .bind(user)
        .bind(user_game)
        .bind(device)
        .execute(self.pool())
        .await
        .unwrap();
    }

    async fn sessions_of(&self, user_game: Uuid, device: Uuid) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM game_sessions WHERE user_game_id = $1 AND device_id = $2",
        )
        .bind(user_game)
        .bind(device)
        .fetch_one(self.pool())
        .await
        .unwrap()
    }
}

fn item(local: Uuid, name: &str, sgdb_id: Option<u64>) -> Value {
    let mut item = json!({ "local_game_id": local, "name": name });
    if let Some(id) = sgdb_id {
        item["sgdb_id"] = json!(id);
    }
    item
}

fn user_game_id(result: &Value) -> Uuid {
    assert_eq!(result["status"], "mapped", "{result}");
    result["user_game"]["id"].as_str().unwrap().parse().unwrap()
}

db_test! {
    async fn an_sgdb_id_maps_at_once_without_a_key_unverified_and_the_call_is_idempotent(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie, tokens) = server.alice_device().await;
        let local = Uuid::now_v7();

        let results = server.resolve_ok(&tokens.access, json!([item(local, " Hades ", Some(5254))])).await;
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["local_game_id"], json!(local));
        let user_game = &results[0]["user_game"];
        assert_eq!(user_game["display_name"], "Hades");
        assert_eq!(user_game["sgdb_id"], 5254);
        assert_eq!(user_game["verified"], false);
        let id = user_game_id(&results[0]);
        let (name, verified): (String, bool) = sqlx::query_as("SELECT name, verified_at IS NOT NULL FROM games")
            .fetch_one(server.pool())
            .await
            .unwrap();
        assert_eq!((name.as_str(), verified), ("Hades", false));

        // Again, with and without the SGDB ID: the same mapping, nothing new.
        for sgdb in [Some(5254), None] {
            let again = server.resolve_ok(&tokens.access, json!([item(local, "Renamed", sgdb)])).await;
            assert_eq!(user_game_id(&again[0]), id);
            assert_eq!(again[0]["user_game"]["display_name"], "Hades");
        }
        for (sql, n) in [
            ("SELECT count(*) FROM games", 1),
            ("SELECT count(*) FROM game_external_ids", 1),
            ("SELECT count(*) FROM user_games", 1),
            ("SELECT count(*) FROM device_game_mappings", 1),
        ] {
            assert_eq!(server.count(sql).await, n, "{sql}");
        }

        // The web UI and the desktop list the user game.
        let list = server.get("/api/v1/user-games").session(&cookie).send().await;
        assert_eq!(list.status, StatusCode::OK, "{}", list.json);
        assert_eq!(list.json, json!([user_game]));
        let list = server.get("/api/v1/user-games").bearer(&tokens.access).send().await;
        assert_eq!(list.json.as_array().unwrap().len(), 1);
        server.get("/api/v1/user-games").send().await.assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
    }
}

db_test! {
    async fn with_a_key_new_ids_are_checked_and_unknown_ones_rejected(pool: PgPool) {
        let fake = FakeSgdb::new();
        let server = server_with(pool, &fake, None);
        let (_, _, tokens) = server.alice_device().await;
        let (a, b, c, d) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let results = server.resolve_ok(&tokens.access, json!([
            item(a, "My Hades", Some(5254)),
            item(b, "Made up", Some(UNKNOWN_ID)),
            item(c, "Zero", Some(0)),
            item(d, "Too big", Some(protocol::MAX_SGDB_ID + 1)),
        ])).await;
        assert_eq!(results[0]["user_game"]["verified"], true);
        // The user game keeps the sent name; the catalog row has SGDB's.
        assert_eq!(results[0]["user_game"]["display_name"], "My Hades");
        let (name, year): (String, Option<i32>) = sqlx::query_as("SELECT name, release_year FROM games")
            .fetch_one(server.pool())
            .await
            .unwrap();
        assert_eq!((name.as_str(), year), ("Hades", Some(2020)));
        for (n, local) in [(1, b), (2, c), (3, d)] {
            assert_eq!(results[n], json!({ "status": "rejected", "local_game_id": local, "code": "games.sgdb_unknown" }));
        }
        assert_eq!(server.count("SELECT count(*) FROM games").await, 1);
        assert_eq!(fake.calls(), 2);

        // The proxy cannot answer: the row is made unverified from the sent name.
        fake.set(Mode::Fail);
        let e = Uuid::now_v7();
        let results = server.resolve_ok(&tokens.access, json!([item(e, "Celeste", Some(777))])).await;
        assert_eq!(results[0]["user_game"]["verified"], false);
        let name: String = sqlx::query_scalar("SELECT g.name FROM games g JOIN game_external_ids x ON x.game_id = g.id WHERE x.external_id = '777'")
            .fetch_one(server.pool())
            .await
            .unwrap();
        assert_eq!(name, "Celeste");
    }
}

db_test! {
    async fn a_new_sgdb_id_for_a_mapped_game_remaps_and_moves_this_devices_history(pool: PgPool) {
        let server = Server::new(pool);
        let (alice, cookie, tokens) = server.alice_device().await;
        let other = server.pair(&cookie, None).await;
        let local = Uuid::now_v7();
        let legacy = Uuid::now_v7();

        let mut first = item(local, "Hades", Some(1));
        first["imported"] = json!({ "legacy_key": legacy, "seconds": 3600 });
        let old = user_game_id(&server.resolve_ok(&tokens.access, json!([first])).await[0]);
        let other_local = Uuid::now_v7();
        assert_eq!(user_game_id(&server.resolve_ok(&other.access, json!([item(other_local, "Hades", Some(1))])).await[0]), old);
        server.add_session(alice, old, tokens.device).await;
        server.add_session(alice, old, tokens.device).await;
        server.add_session(alice, old, other.device).await;

        let new = user_game_id(&server.resolve_ok(&tokens.access, json!([item(local, "Hades II", Some(2))])).await[0]);
        assert_ne!(new, old);
        assert_eq!(server.sessions_of(new, tokens.device).await, 2);
        assert_eq!(server.sessions_of(old, tokens.device).await, 0);
        // The other device keeps its own mapping and history.
        assert_eq!(server.sessions_of(old, other.device).await, 1);
        let again = server.resolve_ok(&other.access, json!([item(other_local, "Hades", None)])).await;
        assert_eq!(user_game_id(&again[0]), old);
        let offset_game: Uuid = sqlx::query_scalar("SELECT user_game_id FROM imported_offsets WHERE legacy_key = $1")
            .bind(legacy)
            .fetch_one(server.pool())
            .await
            .unwrap();
        assert_eq!(offset_game, new);
    }
}

db_test! {
    async fn a_game_without_an_sgdb_id_gets_ranked_candidates_of_the_users_own_games(pool: PgPool) {
        let server = Server::new(pool);
        let (_, _, tokens) = server.alice_device().await;
        let (_, bob_cookie) = server.logged_in("bob@example.com", "bob").await;
        let bob = server.pair(&bob_cookie, None).await;
        server.resolve_ok(&bob.access, json!([item(Uuid::now_v7(), "Hollow Knight", Some(99))])).await;

        let mut items: Vec<Value> = (0..12).map(|n| item(Uuid::now_v7(), &format!("Unrelated {n}"), Some(1000 + n))).collect();
        items.push(item(Uuid::now_v7(), "Hollow Knight: Silksong", Some(2000)));
        let unidentified = server.map(&tokens.access, Uuid::now_v7(), json!({ "unidentified": true, "name": "holow knight" })).await;
        assert_eq!(unidentified.status, StatusCode::OK, "{}", unidentified.json);
        server.resolve_ok(&tokens.access, Value::Array(items)).await;

        let local = Uuid::now_v7();
        let mut asked = item(local, "Hollow Knight", None);
        asked["imported"] = json!({ "legacy_key": Uuid::now_v7(), "seconds": 60 });
        let results = server.resolve_ok(&tokens.access, json!([asked])).await;
        assert_eq!(results[0]["status"], "needs_decision");
        assert_eq!(results[0]["local_game_id"], json!(local));
        let candidates = results[0]["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), 10);
        let names: Vec<&str> = candidates.iter().take(2).map(|c| c["display_name"].as_str().unwrap()).collect();
        assert_eq!(names, ["holow knight", "Hollow Knight: Silksong"]);
        // Bob's game is never a candidate, and nothing was mapped or stored.
        assert!(candidates.iter().all(|c| c["sgdb_id"] != 99));
        assert_eq!(server.count("SELECT count(*) FROM imported_offsets").await, 0);
        assert_eq!(server.count("SELECT count(*) FROM device_game_mappings WHERE local_game_id IS NOT NULL").await, 15);
    }
}

db_test! {
    async fn map_takes_a_user_game_an_sgdb_id_or_unidentified_and_moves_history_on_replace(pool: PgPool) {
        let server = Server::new(pool);
        let (alice, _, tokens) = server.alice_device().await;
        let local = Uuid::now_v7();

        // Unidentified: a new user game without a catalog game.
        let reply = server.map(&tokens.access, local, json!({ "unidentified": true, "name": "Some Game" })).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(reply.json["local_game_id"], json!(local));
        assert_eq!(reply.json["user_game"]["game_id"], Value::Null);
        assert_eq!(reply.json["user_game"]["sgdb_id"], Value::Null);
        let first: Uuid = reply.json["user_game"]["id"].as_str().unwrap().parse().unwrap();
        server.add_session(alice, first, tokens.device).await;
        // A blind retry returns the same mapping and makes no second user game.
        let retry = server.map(&tokens.access, local, json!({ "unidentified": true, "name": "Other name" })).await;
        assert_eq!(retry.status, StatusCode::OK, "{}", retry.json);
        assert_eq!(retry.json, reply.json);
        assert_eq!(server.count("SELECT count(*) FROM user_games").await, 1);
        // Another local game still gets its own.
        let other = server.map(&tokens.access, Uuid::now_v7(), json!({ "unidentified": true, "name": "Some Game" })).await;
        assert_ne!(other.json["user_game"]["id"], json!(first));
        assert_eq!(server.count("SELECT count(*) FROM user_games").await, 2);

        // An SGDB ID: the catalog game and the user game are made; the session moves.
        let legacy = Uuid::now_v7();
        let reply = server.map(&tokens.access, local, json!({
            "sgdb_id": 5254, "name": "Hades", "imported": { "legacy_key": legacy, "seconds": 120 },
        })).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(reply.json["user_game"]["sgdb_id"], 5254);
        let second: Uuid = reply.json["user_game"]["id"].as_str().unwrap().parse().unwrap();
        assert_eq!(server.sessions_of(second, tokens.device).await, 1);
        assert_eq!(server.sessions_of(first, tokens.device).await, 0);
        assert_eq!(server.count("SELECT count(*) FROM imported_offsets").await, 1);

        // An existing user game: back to the first one, and the history follows.
        let reply = server.map(&tokens.access, local, json!({ "user_game_id": first, "name": "x" })).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(reply.json["user_game"]["id"], json!(first));
        assert_eq!(server.sessions_of(first, tokens.device).await, 1);
        let offset_game: Uuid = sqlx::query_scalar("SELECT user_game_id FROM imported_offsets")
            .fetch_one(server.pool())
            .await
            .unwrap();
        assert_eq!(offset_game, first);
        assert_eq!(server.count("SELECT count(*) FROM device_game_mappings").await, 2);

        // Request errors.
        for (body, status, code) in [
            (json!({ "name": "x" }), StatusCode::UNPROCESSABLE_ENTITY, "validation.failed"),
            (json!({ "unidentified": false, "name": "x" }), StatusCode::UNPROCESSABLE_ENTITY, "validation.failed"),
            (json!({ "unidentified": true, "sgdb_id": 5, "name": "x" }), StatusCode::UNPROCESSABLE_ENTITY, "validation.failed"),
            (json!({ "unidentified": true, "name": " " }), StatusCode::UNPROCESSABLE_ENTITY, "validation.failed"),
            (json!({ "sgdb_id": 0, "name": "x" }), StatusCode::UNPROCESSABLE_ENTITY, "games.sgdb_unknown"),
            (
                json!({ "unidentified": true, "name": "x", "imported": { "legacy_key": legacy, "seconds": 360_000_001 } }),
                StatusCode::UNPROCESSABLE_ENTITY,
                "games.offset_out_of_range",
            ),
            (json!({ "user_game_id": Uuid::now_v7(), "name": "x" }), StatusCode::NOT_FOUND, "not_found"),
        ] {
            server.map(&tokens.access, local, body.clone()).await.assert_error(status, code);
        }
        for path in ["not-a-uuid:map", &format!("{local}"), &format!("{local}:unmap")] {
            server.post(&format!("/api/v1/devices/me/games/{path}"), json!({ "unidentified": true, "name": "x" }))
                .bearer(&tokens.access).send().await
                .assert_error(StatusCode::NOT_FOUND, "not_found");
        }
        assert_eq!(server.count("SELECT count(*) FROM user_games").await, 3);
    }
}

db_test! {
    async fn another_users_or_a_deleted_user_game_is_not_found(pool: PgPool) {
        let server = Server::new(pool);
        let (_, _, tokens) = server.alice_device().await;
        let (_, bob_cookie) = server.logged_in("bob@example.com", "bob").await;
        let bob = server.pair(&bob_cookie, None).await;
        let bobs = server.map(&bob.access, Uuid::now_v7(), json!({ "unidentified": true, "name": "Bob's" })).await;
        let bobs_game = bobs.json["user_game"]["id"].clone();
        let mine = server.map(&tokens.access, Uuid::now_v7(), json!({ "unidentified": true, "name": "Mine" })).await;
        let my_game = mine.json["user_game"]["id"].clone();
        sqlx::query("UPDATE user_games SET deleted_at = now() WHERE id = $1::uuid")
            .bind(my_game.as_str().unwrap())
            .execute(server.pool())
            .await
            .unwrap();

        let local = Uuid::now_v7();
        for target in [bobs_game, my_game] {
            server.map(&tokens.access, local, json!({ "user_game_id": target, "name": "x" })).await
                .assert_error(StatusCode::NOT_FOUND, "not_found");
        }
        assert_eq!(server.count("SELECT count(*) FROM device_game_mappings").await, 2);
        // The deleted one is not listed either.
        let list = server.get("/api/v1/user-games").bearer(&tokens.access).send().await;
        assert_eq!(list.json, json!([]));
    }
}

db_test! {
    async fn two_devices_creating_the_same_new_sgdb_id_at_once_make_one_row(pool: PgPool) {
        let fake = FakeSgdb::held();
        let server = server_with(pool, &fake, None);
        let (alice, cookie, first) = server.alice_device().await;
        let second = server.pair(&cookie, None).await;
        let (_, bob_cookie) = server.logged_in("bob@example.com", "bob").await;
        let bob = server.pair(&bob_cookie, None).await;

        let tasks: Vec<_> = [&first, &second, &bob]
            .into_iter()
            .map(|tokens| {
                let call = server.post(RESOLVE, json!({ "games": [item(Uuid::now_v7(), "Hades", Some(5254))] }))
                    .bearer(&tokens.access);
                tokio::spawn(async move { call.send().await })
            })
            .collect();
        // All three wait for the one SGDB lookup, then insert at once.
        while fake.calls() == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        fake.release(3);
        let mut ids = Vec::new();
        for task in tasks {
            let reply = task.await.unwrap();
            assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
            ids.push(user_game_id(&reply.json["results"][0]));
        }
        assert_eq!(fake.calls(), 1);
        assert_eq!(ids[0], ids[1]);
        assert_ne!(ids[0], ids[2]);
        assert_eq!(server.count("SELECT count(*) FROM games").await, 1);
        assert_eq!(server.count("SELECT count(*) FROM game_external_ids").await, 1);
        let alice_games: i64 = sqlx::query_scalar("SELECT count(*) FROM user_games WHERE user_id = $1")
            .bind(alice)
            .fetch_one(server.pool())
            .await
            .unwrap();
        assert_eq!(alice_games, 1);

        // Without the proxy too, many at once.
        let pool = server.pool().clone();
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                let pool = pool.clone();
                tokio::spawn(async move { games::find_or_create_game(&pool, Lookup::Off, None, 31337, "X").await.unwrap() })
            })
            .collect();
        let mut made = Vec::new();
        for task in tasks {
            let CatalogGame::Game(game) = task.await.unwrap() else { panic!("unknown") };
            made.push(game);
        }
        assert!(made.windows(2).all(|pair| pair[0] == pair[1]));
        assert_eq!(server.count("SELECT count(*) FROM games").await, 2);
    }
}

db_test! {
    async fn the_first_imported_offset_per_legacy_key_wins_across_devices(pool: PgPool) {
        let server = Server::new(pool);
        let (alice, cookie, first) = server.alice_device().await;
        let second = server.pair(&cookie, None).await;
        let legacy = Uuid::now_v7();
        let with_offset = |local: Uuid, sgdb: Option<u64>, seconds: u64| {
            let mut value = item(local, "Hades", sgdb);
            value["imported"] = json!({ "legacy_key": legacy, "seconds": seconds });
            value
        };

        // Out of range: rejected, nothing mapped.
        let local = Uuid::now_v7();
        let results = server.resolve_ok(&first.access, json!([with_offset(local, Some(1), 360_000_001)])).await;
        assert_eq!(results[0]["code"], "games.offset_out_of_range");
        assert_eq!(server.count("SELECT count(*) FROM device_game_mappings").await, 0);
        // An offset over u32 is a body error for the whole request.
        server.resolve(&first.access, json!([with_offset(local, Some(1), 1 << 33)])).await
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");

        server.resolve_ok(&first.access, json!([with_offset(local, Some(1), 360_000_000)])).await;
        server.resolve_ok(&second.access, json!([with_offset(Uuid::now_v7(), Some(1), 5)])).await;
        let (seconds, device): (i64, Uuid) = sqlx::query_as("SELECT seconds, device_id FROM imported_offsets WHERE user_id = $1")
            .bind(alice)
            .fetch_one(server.pool())
            .await
            .unwrap();
        assert_eq!((seconds, device), (360_000_000, first.device));

        // An already mapped game stores a new key's offset too.
        let other = Uuid::now_v7();
        let mut again = item(local, "Hades", None);
        again["imported"] = json!({ "legacy_key": other, "seconds": 7 });
        server.resolve_ok(&first.access, json!([again])).await;
        assert_eq!(server.count("SELECT count(*) FROM imported_offsets").await, 2);
    }
}

db_test! {
    async fn bad_names_and_repeated_local_ids_are_rejected_item_by_item(pool: PgPool) {
        let server = Server::new(pool);
        let (_, _, tokens) = server.alice_device().await;
        let (a, b, c) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let results = server.resolve_ok(&tokens.access, json!([
            item(a, "Hades", Some(1)),
            item(a, "Hades again", Some(2)),
            item(b, "  ", Some(3)),
            item(c, "Bad\u{202e}name", None),
            item(Uuid::now_v7(), &"x".repeat(201), None),
        ])).await;
        let statuses: Vec<(&str, &str)> = results
            .iter()
            .map(|r| (r["status"].as_str().unwrap(), r["code"].as_str().unwrap_or("")))
            .collect();
        assert_eq!(statuses, [
            ("mapped", ""),
            ("rejected", "validation.invalid_body"),
            ("rejected", "validation.invalid_body"),
            ("rejected", "validation.invalid_body"),
            ("rejected", "validation.invalid_body"),
        ]);
        // The first one wins: the mapping is to SGDB ID 1.
        assert_eq!(results[0]["user_game"]["sgdb_id"], 1);
        assert_eq!(server.count("SELECT count(*) FROM games").await, 1);
        // An empty list is fine; more than 200 is not.
        assert_eq!(server.resolve_ok(&tokens.access, json!([])).await.len(), 0);
        let many: Vec<Value> = (0..201).map(|_| item(Uuid::now_v7(), "x", None)).collect();
        let reply = server.resolve(&tokens.access, Value::Array(many)).await;
        reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        assert_eq!(reply.json["details"], json!({ "games": "validation.out_of_range" }));
    }
}

db_test! {
    async fn resolve_takes_bodies_up_to_256_kib_and_only_a_bearer_token(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie, tokens) = server.alice_device().await;
        // 200 items with 200-character names of 4-byte characters: about 170 KiB.
        let items: Vec<Value> = (0..200).map(|_| item(Uuid::now_v7(), &"😀".repeat(200), None)).collect();
        let body = json!({ "games": items }).to_string();
        assert!(body.len() > BODY_LIMIT && body.len() < LARGE_BODY_LIMIT, "{}", body.len());
        let reply = server.call(Method::POST, RESOLVE).bearer(&tokens.access)
            .raw_body(axum::body::Body::from(body)).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(reply.json["results"].as_array().unwrap().len(), 200);

        let too_big = format!("{{\"games\": [], \"pad\": \"{}\"}}", " ".repeat(LARGE_BODY_LIMIT));
        let declared = server.call(Method::POST, RESOLVE).bearer(&tokens.access)
            .header("content-length", &too_big.len().to_string())
            .raw_body(axum::body::Body::from(too_big.clone())).send().await;
        declared.assert_error(StatusCode::PAYLOAD_TOO_LARGE, "request.too_large");
        let streamed = server.call(Method::POST, RESOLVE).bearer(&tokens.access)
            .raw_body(axum::body::Body::from_stream(axum::body::Body::from(too_big).into_data_stream())).send().await;
        streamed.assert_error(StatusCode::PAYLOAD_TOO_LARGE, "request.too_large");
        // Other routes keep 64 KiB.
        let padded = format!("{{\"name\": \"{}\"}}", "a".repeat(BODY_LIMIT));
        server.call(Method::PATCH, &format!("/api/v1/devices/{}", tokens.device)).session(&cookie)
            .raw_body(axum::body::Body::from(padded)).send().await
            .assert_error(StatusCode::PAYLOAD_TOO_LARGE, "request.too_large");

        // Bearer only: the cookie (with the CSRF header) is not a device.
        server.post(RESOLVE, json!({ "games": [] })).session(&cookie).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        server.post(&format!("/api/v1/devices/me/games/{}:map", Uuid::now_v7()), json!({ "unidentified": true, "name": "x" }))
            .session(&cookie).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
    }
}

db_test! {
    async fn the_verification_job_checks_unverified_rows_through_the_proxy(pool: PgPool) {
        let fake = FakeSgdb::new();
        let server = server_with(pool.clone(), &fake, None);
        // Rows made without a key: unverified, with the sent names.
        for (sgdb, name) in [(5254, "Sent name"), (UNKNOWN_ID, "Made up")] {
            assert!(matches!(games::find_or_create_game(&pool, Lookup::Off, None, sgdb, name).await.unwrap(), CatalogGame::Game(_)));
        }
        let proxy = Arc::clone(server.state.sgdb().unwrap());
        assert_eq!(
            games::verify_unverified(&pool, &proxy).await.unwrap(),
            VerifyReport { verified: 1, unknown: 1, stopped: false }
        );
        let rows: Vec<(String, Option<i32>, bool)> = sqlx::query_as(
            "SELECT g.name, g.release_year, g.verified_at IS NOT NULL FROM games g
             JOIN game_external_ids x ON x.game_id = g.id ORDER BY x.external_id::bigint",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        // The verified row carries SGDB's name now; the unknown one keeps the sent name.
        assert_eq!(rows, [("Hades".to_owned(), Some(2020), true), ("Made up".to_owned(), None, false)]);

        // The unknown one is checked again later (its not-found entry is cached a day, so it costs nothing).
        assert_eq!(games::verify_unverified(&pool, &proxy).await.unwrap(), VerifyReport { verified: 0, unknown: 1, stopped: false });
        // A proxy that cannot answer stops the run.
        games::find_or_create_game(&pool, Lookup::Off, None, 42, "New").await.unwrap();
        fake.set(Mode::Fail);
        let report = games::verify_unverified(&pool, &proxy).await.unwrap();
        assert!(report.stopped, "{report:?}");
        assert_eq!(fake.calls(), 3);
    }
}

db_test! {
    async fn a_squatted_row_becomes_verified_with_sgdbs_name_and_the_user_keeps_theirs(pool: PgPool) {
        let fake = FakeSgdb::new();
        let server = server_with(pool.clone(), &fake, None);
        let (alice, _, tokens) = server.alice_device().await;
        // SGDB cannot answer when the first device sends the ID: the row is made from a made-up name.
        fake.set(Mode::Fail);
        let local = Uuid::now_v7();
        let results = server.resolve_ok(&tokens.access, json!([item(local, "Totally Not Hades", Some(5254))])).await;
        assert_eq!(results[0]["user_game"]["verified"], false);
        let user_game = user_game_id(&results[0]);

        fake.set(Mode::Ok);
        let proxy = Arc::clone(server.state.sgdb().unwrap());
        assert_eq!(games::verify_unverified(&pool, &proxy).await.unwrap().verified, 1);
        let (name, year, verified): (String, Option<i32>, bool) =
            sqlx::query_as("SELECT name, release_year, verified_at IS NOT NULL FROM games")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!((name.as_str(), year, verified), ("Hades", Some(2020), true));
        // The user's own name stays on their user game.
        let display: String = sqlx::query_scalar("SELECT display_name FROM user_games WHERE id = $1 AND user_id = $2")
            .bind(user_game)
            .bind(alice)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(display, "Totally Not Hades");
        let again = server.resolve_ok(&tokens.access, json!([item(local, "x", None)])).await;
        assert_eq!(again[0]["user_game"]["verified"], true);
        assert_eq!(again[0]["user_game"]["display_name"], "Totally Not Hades");
    }
}

db_test! {
    async fn sgdb_checks_of_new_ids_count_against_the_users_sgdb_limit(pool: PgPool) {
        let fake = FakeSgdb::new();
        let server = server_with(pool, &fake, None);
        let (_, cookie, tokens) = server.alice_device().await;
        let burst = u64::from(SGDB_PER_USER_BURST);
        let items: Vec<Value> = (1..=burst + 2).map(|n| item(Uuid::now_v7(), &format!("Game {n}"), Some(1000 + n))).collect();
        let results = server.resolve_ok(&tokens.access, json!(items)).await;
        // The first ones are checked; once the budget is spent the rest are made unverified, never rejected.
        let verified: Vec<bool> = results.iter().map(|r| r["user_game"]["verified"].as_bool().unwrap()).collect();
        let mut expected = vec![true; usize::try_from(burst).unwrap()];
        expected.extend([false, false]);
        assert_eq!(verified, expected);
        assert_eq!(fake.calls(), usize::try_from(burst).unwrap());
        assert_eq!(server.count("SELECT count(*) FROM games").await, i64::try_from(burst).unwrap() + 2);

        // `:map` takes the same path.
        let reply = server.map(&tokens.access, Uuid::now_v7(), json!({ "sgdb_id": 2000, "name": "Mapped" })).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(reply.json["user_game"]["verified"], false);
        // The proxy routes share the budget.
        server.get("/api/v1/sgdb/games/5").session(&cookie).send().await
            .assert_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
        assert_eq!(fake.calls(), usize::try_from(burst).unwrap());
    }
}

db_test! {
    async fn new_catalog_rows_are_limited_per_user_and_a_retry_goes_on(pool: PgPool) {
        let server = Server::with_manual_clock(pool);
        let (alice, _, tokens) = server.alice_device().await;
        let burst = i64::from(NEW_GAMES_PER_USER_BURST);
        let new_items = |from: i64, n: i64| -> Vec<Value> {
            (from..from + n).map(|id| item(Uuid::now_v7(), &format!("Game {id}"), Some(u64::try_from(id).unwrap()))).collect()
        };
        // The burst, in requests of at most 200 items.
        let mut next = 1;
        while next <= burst {
            let n = (burst - next + 1).min(200);
            server.resolve_ok(&tokens.access, json!(new_items(next, n))).await;
            next += n;
        }
        assert_eq!(server.count("SELECT count(*) FROM games").await, burst);

        // An ID the catalog has needs no new row and is done; the next new one stops the request.
        let (known, first_new, second_new) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let batch = json!([
            item(known, "Known", Some(1)),
            item(first_new, "New", Some(90_001)),
            item(second_new, "Newer", Some(90_002)),
        ]);
        let reply = server.resolve(&tokens.access, batch.clone()).await;
        reply.assert_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
        assert_eq!(reply.headers.get(header::RETRY_AFTER).unwrap(), "18");
        assert_eq!(server.count("SELECT count(*) FROM games").await, burst);
        let mapped: Vec<Uuid> = sqlx::query_scalar(
            "SELECT m.local_game_id FROM device_game_mappings m JOIN user_games ug ON ug.id = m.user_game_id
             WHERE ug.user_id = $1 AND m.local_game_id = ANY($2)",
        )
        .bind(alice)
        .bind(vec![known, first_new, second_new])
        .fetch_all(server.pool())
        .await
        .unwrap();
        assert_eq!(mapped, [known]);
        // `:map` with a new ID is refused the same way.
        server.map(&tokens.access, Uuid::now_v7(), json!({ "sgdb_id": 90_003, "name": "Mapped" })).await
            .assert_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");

        // One period later there is room for one more row: the retry maps the known game again and adds one.
        server.clock().advance(NEW_GAMES_PER_USER_PERIOD);
        let reply = server.resolve(&tokens.access, batch.clone()).await;
        reply.assert_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
        assert_eq!(server.count("SELECT count(*) FROM games").await, burst + 1);
        server.clock().advance(NEW_GAMES_PER_USER_PERIOD);
        let results = server.resolve_ok(&tokens.access, batch).await;
        assert!(results.iter().all(|r| r["status"] == "mapped"), "{results:?}");
        assert_eq!(server.count("SELECT count(*) FROM games").await, burst + 2);
    }
}
