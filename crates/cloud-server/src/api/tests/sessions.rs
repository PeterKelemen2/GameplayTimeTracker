//! Session sync and the read APIs ([ADR 0047], [ADR 0048]).
//!
//! [ADR 0047]: ../../../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
//! [ADR 0048]: ../../../../../docs/decisions/0048-the-m6-web-ui-games-sessions-stats-devices-consent.md

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::{Reply, Server, pairing::Tokens};
use crate::{hardening::BODY_LIMIT, testing::db_test};

const BATCH: &str = "/api/v1/sessions:batch";

fn session(
    local_session: Uuid,
    local_game: Uuid,
    start: &str,
    end: &str,
    source: &str,
    visibility: &str,
) -> Value {
    json!({
        "local_session_id": local_session,
        "local_game_id": local_game,
        "started_at": start,
        "ended_at": end,
        "source": source,
        "visibility": visibility,
    })
}

fn tracked(local_game: Uuid, start: &str, end: &str) -> Value {
    session(Uuid::now_v7(), local_game, start, end, "tracked", "public")
}

impl Server {
    async fn batch(&self, access: &str, sessions: Value) -> Reply {
        self.post(BATCH, json!({ "sessions": sessions }))
            .bearer(access)
            .send()
            .await
    }

    async fn batch_ok(&self, access: &str, sessions: Value) -> Vec<Value> {
        let reply = self.batch(access, sessions).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        reply.json["results"].as_array().unwrap().clone()
    }

    /// Maps a new local game of this device to an unidentified user game. Returns the local game and the user game.
    async fn local_game(&self, access: &str, name: &str) -> (Uuid, Uuid) {
        let local = Uuid::now_v7();
        let reply = self
            .post(
                &format!("/api/v1/devices/me/games/{local}:map"),
                json!({ "unidentified": true, "name": name }),
            )
            .bearer(access)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        (
            local,
            reply.json["user_game"]["id"]
                .as_str()
                .unwrap()
                .parse()
                .unwrap(),
        )
    }

    /// Maps a local game of this device to an existing user game.
    async fn map_to(&self, access: &str, user_game: Uuid) -> Uuid {
        let local = Uuid::now_v7();
        let reply = self
            .post(
                &format!("/api/v1/devices/me/games/{local}:map"),
                json!({ "user_game_id": user_game, "name": "x" }),
            )
            .bearer(access)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        local
    }

    async fn user_with_device(&self, email: &str, username: &str) -> (Uuid, String, Tokens) {
        let (id, cookie) = self.logged_in(email, username).await;
        let tokens = self.pair(&cookie, None).await;
        (id, cookie, tokens)
    }
}

fn statuses(results: &[Value]) -> Vec<String> {
    results
        .iter()
        .map(|r| match r["code"].as_str() {
            Some(code) => format!("{}:{code}", r["status"].as_str().unwrap()),
            None => r["status"].as_str().unwrap().to_owned(),
        })
        .collect()
}

db_test! {
    async fn a_batch_answers_each_session_in_order(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie, tokens) = server.user_with_device("alice@example.com", "alice").await;
        let (game, _) = server.local_game(&tokens.access, "Hades").await;
        let repeated = Uuid::now_v7();
        let mut bad_source = tracked(game, "2026-01-01T10:00:00Z", "2026-01-01T11:00:00Z");
        bad_source["source"] = json!("guessed");
        let mut bad_time = tracked(game, "2026-01-01T10:00:00Z", "2026-01-01T11:00:00Z");
        bad_time["ended_at"] = json!("yesterday");
        let sessions = json!([
            session(repeated, game, "2026-01-01T10:00:00Z", "2026-01-01T11:00:00Z", "tracked", "public"),
            session(repeated, game, "2026-01-02T10:00:00Z", "2026-01-02T11:00:00Z", "tracked", "public"),
            tracked(game, "2026-01-01T10:00:00Z", "2026-01-01T10:00:00Z"),
            tracked(game, "2099-01-01T10:00:00Z", "2099-01-01T11:00:00Z"),
            tracked(game, "1999-12-31T10:00:00Z", "1999-12-31T11:00:00Z"),
            tracked(game, "2026-01-01T10:00:00Z", "2026-01-08T10:00:01Z"),
            bad_source,
            bad_time,
            tracked(Uuid::now_v7(), "2026-01-01T10:00:00Z", "2026-01-01T11:00:00Z"),
            tracked(game, "2026-01-01T12:00:00Z", "2026-01-08T12:00:00Z"),
        ]);
        let results = server.batch_ok(&tokens.access, sessions.clone()).await;
        assert_eq!(statuses(&results), [
            "stored",
            "duplicate",
            "rejected:sessions.invalid_range",
            "rejected:sessions.in_future",
            "rejected:sessions.too_old",
            "rejected:sessions.too_long",
            "rejected:validation.invalid_body",
            "rejected:validation.invalid_body",
            "not_mapped",
            "stored",
        ]);
        for (result, sent) in results.iter().zip(sessions.as_array().unwrap()) {
            assert_eq!(result["local_session_id"], sent["local_session_id"]);
        }
        assert_eq!(server.count("SELECT count(*) FROM game_sessions").await, 2);
        // The first of the repeated pair won.
        let started: String = sqlx::query_scalar("SELECT to_char(started_at AT TIME ZONE 'UTC', 'YYYY-MM-DD') FROM game_sessions WHERE local_session_id = $1")
            .bind(repeated)
            .fetch_one(server.pool())
            .await
            .unwrap();
        assert_eq!(started, "2026-01-01");

        // A retry: every stored one is now a duplicate, the rest answer the same.
        let again = server.batch_ok(&tokens.access, sessions).await;
        let expected: Vec<String> = statuses(&results).into_iter().map(|s| if s == "stored" { "duplicate".to_owned() } else { s }).collect();
        assert_eq!(statuses(&again), expected);

        // Request errors: an item without an ID, too many items, a cookie instead of a bearer token.
        server.batch(&tokens.access, json!([{ "local_game_id": game }])).await
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        let many: Vec<Value> = (0..501).map(|_| tracked(game, "2026-01-01T10:00:00Z", "2026-01-01T11:00:00Z")).collect();
        server.batch(&tokens.access, Value::Array(many)).await
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        server.post(BATCH, json!({ "sessions": [] })).session(&cookie).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        server.post("/api/v1/sessions:delete", json!({ "local_session_ids": [] })).session(&cookie).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
    }
}

db_test! {
    async fn a_batch_of_500_sessions_fits_the_256_kib_limit(pool: PgPool) {
        let server = Server::new(pool);
        let (_, _, tokens) = server.user_with_device("alice@example.com", "alice").await;
        let (game, _) = server.local_game(&tokens.access, "Hades").await;
        let sessions: Vec<Value> = (0..500)
            .map(|n| {
                let day = 1 + n % 28;
                let hour = n / 28;
                tracked(game, &format!("2026-02-{day:02}T{hour:02}:00:00Z"), &format!("2026-02-{day:02}T{hour:02}:30:00Z"))
            })
            .collect();
        let body = json!({ "sessions": sessions }).to_string();
        assert!(body.len() > BODY_LIMIT, "{}", body.len());
        let reply = server.call(Method::POST, BATCH).bearer(&tokens.access).raw_body(axum::body::Body::from(body)).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert!(reply.json["results"].as_array().unwrap().iter().all(|r| r["status"] == "stored"));
        assert_eq!(server.count("SELECT count(*) FROM game_sessions").await, 500);
    }
}

db_test! {
    async fn an_imported_session_counts_once_per_user_across_devices(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie, first) = server.user_with_device("alice@example.com", "alice").await;
        let second = server.pair(&cookie, None).await;
        let (game_a, user_game) = server.local_game(&first.access, "Hades").await;
        let game_b = server.map_to(&second.access, user_game).await;
        let imported = Uuid::now_v7();
        let at = ("2024-05-01T10:00:00Z", "2024-05-01T12:00:00Z");

        let results = server.batch_ok(&first.access, json!([session(imported, game_a, at.0, at.1, "imported", "private")])).await;
        assert_eq!(statuses(&results), ["stored"]);
        let results = server.batch_ok(&second.access, json!([
            session(imported, game_b, at.0, at.1, "imported", "private"),
            // The same key as a tracked session of another device is another session.
            session(imported, game_b, at.0, at.1, "tracked", "private"),
        ])).await;
        assert_eq!(statuses(&results), ["duplicate", "duplicate"]);
        let results = server.batch_ok(&second.access, json!([session(imported, game_b, at.0, at.1, "tracked", "private")])).await;
        assert_eq!(statuses(&results), ["stored"]);
        assert_eq!(server.count("SELECT count(*) FROM game_sessions").await, 2);
    }
}

db_test! {
    async fn public_is_stored_only_when_the_user_allows_it_now(pool: PgPool) {
        let server = Server::new(pool);
        let (alice, _, tokens) = server.user_with_device("alice@example.com", "alice").await;
        let (game, _) = server.local_game(&tokens.access, "Hades").await;
        let stored = |id: Uuid| {
            let pool = server.pool().clone();
            async move {
                sqlx::query_scalar::<_, String>("SELECT visibility FROM game_sessions WHERE local_session_id = $1")
                    .bind(id)
                    .fetch_one(&pool)
                    .await
                    .unwrap()
            }
        };
        let send = |visibility: &'static str| {
            let id = Uuid::now_v7();
            (id, session(id, game, "2026-01-01T10:00:00Z", "2026-01-01T11:00:00Z", "tracked", visibility))
        };

        let (public, item) = send("public");
        let (private, other) = send("private");
        server.batch_ok(&tokens.access, json!([item, other])).await;
        assert_eq!((stored(public).await.as_str(), stored(private).await.as_str()), ("public", "private"));

        for (setting, expected) in [
            ("UPDATE users SET default_visibility = 'private' WHERE id = $1", "private"),
            (
                "UPDATE users SET default_visibility = 'public', private_mode_until = now() + interval '1 hour' WHERE id = $1",
                "private",
            ),
            ("UPDATE users SET private_mode_until = 'infinity' WHERE id = $1", "private"),
            ("UPDATE users SET private_mode_until = now() - interval '1 hour' WHERE id = $1", "public"),
        ] {
            sqlx::query(setting).bind(alice).execute(server.pool()).await.unwrap();
            let (id, item) = send("public");
            server.batch_ok(&tokens.access, json!([item])).await;
            assert_eq!(stored(id).await, expected, "{setting}");
        }
    }
}

db_test! {
    async fn a_deleted_or_unmapped_game_is_not_mapped(pool: PgPool) {
        let server = Server::new(pool);
        let (_, _, tokens) = server.user_with_device("alice@example.com", "alice").await;
        let (_, bob_cookie) = server.logged_in("bob@example.com", "bob").await;
        let bob = server.pair(&bob_cookie, None).await;
        let (game, user_game) = server.local_game(&tokens.access, "Hades").await;
        let (bobs_game, _) = server.local_game(&bob.access, "Bob's").await;
        sqlx::query("UPDATE user_games SET deleted_at = now() WHERE id = $1").bind(user_game).execute(server.pool()).await.unwrap();
        // Bob's local game ID means nothing on Alice's device.
        let results = server.batch_ok(&tokens.access, json!([
            tracked(game, "2026-01-01T10:00:00Z", "2026-01-01T11:00:00Z"),
            tracked(bobs_game, "2026-01-01T10:00:00Z", "2026-01-01T11:00:00Z"),
        ])).await;
        assert_eq!(statuses(&results), ["not_mapped", "not_mapped"]);
        assert_eq!(server.count("SELECT count(*) FROM game_sessions").await, 0);
    }
}

db_test! {
    async fn a_tombstone_deletes_only_this_devices_sessions(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie, first) = server.user_with_device("alice@example.com", "alice").await;
        let second = server.pair(&cookie, None).await;
        let (game_a, user_game) = server.local_game(&first.access, "Hades").await;
        let game_b = server.map_to(&second.access, user_game).await;
        let shared = Uuid::now_v7();
        let only_mine = Uuid::now_v7();
        server.batch_ok(&first.access, json!([
            session(shared, game_a, "2026-01-01T10:00:00Z", "2026-01-01T11:00:00Z", "tracked", "private"),
            session(only_mine, game_a, "2026-01-02T10:00:00Z", "2026-01-02T11:00:00Z", "tracked", "private"),
        ])).await;
        server.batch_ok(&second.access, json!([session(shared, game_b, "2026-01-03T10:00:00Z", "2026-01-03T11:00:00Z", "tracked", "private")])).await;

        let reply = server.post("/api/v1/sessions:delete", json!({ "local_session_ids": [shared, only_mine, Uuid::now_v7()] }))
            .bearer(&first.access).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(reply.json, json!({ "deleted": 2 }));
        assert_eq!(server.count("SELECT count(*) FROM game_sessions").await, 1);
        let reply = server.post("/api/v1/sessions:delete", json!({ "local_session_ids": [shared] })).bearer(&first.access).send().await;
        assert_eq!(reply.json, json!({ "deleted": 0 }));
        let many: Vec<Uuid> = (0..501).map(|_| Uuid::now_v7()).collect();
        server.post("/api/v1/sessions:delete", json!({ "local_session_ids": many })).bearer(&first.access).send().await
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
    }
}

db_test! {
    async fn the_session_list_pages_newest_first_and_is_scoped_by_user(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie, tokens) = server.user_with_device("alice@example.com", "alice").await;
        let (_, bob_cookie, bob) = server.user_with_device("bob@example.com", "bob").await;
        let (hades, hades_ug) = server.local_game(&tokens.access, "Hades").await;
        let (celeste, _) = server.local_game(&tokens.access, "Celeste").await;
        let (_, bobs_ug) = server.local_game(&bob.access, "Bob's").await;
        let mut sent = Vec::new();
        for day in 1..=5 {
            sent.push(tracked(hades, &format!("2026-01-0{day}T10:00:00Z"), &format!("2026-01-0{day}T11:00:00Z")));
        }
        sent.push(tracked(celeste, "2026-01-03T12:00:00Z", "2026-01-03T13:00:00Z"));
        server.batch_ok(&tokens.access, Value::Array(sent)).await;

        let mut seen = Vec::new();
        let mut uri = "/api/v1/sessions?limit=2".to_owned();
        loop {
            let page = server.get(&uri).session(&cookie).send().await;
            assert_eq!(page.status, StatusCode::OK, "{}", page.json);
            for s in page.json["sessions"].as_array().unwrap() {
                seen.push(s["started_at"].as_str().unwrap().to_owned());
                assert_eq!(s["device_id"], json!(tokens.device));
            }
            match page.json["next_before"].as_str() {
                Some(cursor) => uri = format!("/api/v1/sessions?limit=2&before={cursor}"),
                None => break,
            }
        }
        assert_eq!(seen, [
            "2026-01-05T10:00:00.000Z", "2026-01-04T10:00:00.000Z", "2026-01-03T12:00:00.000Z",
            "2026-01-03T10:00:00.000Z", "2026-01-02T10:00:00.000Z", "2026-01-01T10:00:00.000Z",
        ]);
        let page = server.get(&format!("/api/v1/sessions?user_game_id={hades_ug}")).session(&cookie).send().await;
        assert_eq!(page.json["sessions"].as_array().unwrap().len(), 5);
        assert_eq!(page.json["next_before"], Value::Null);
        assert_eq!(page.json["sessions"][0]["source"], "tracked");

        // Bob sees none of it, and Alice's game ID is not found for him.
        let page = server.get("/api/v1/sessions").session(&bob_cookie).send().await;
        assert_eq!(page.json["sessions"], json!([]));
        server.get(&format!("/api/v1/sessions?user_game_id={hades_ug}")).session(&bob_cookie).send().await
            .assert_error(StatusCode::NOT_FOUND, "not_found");
        server.get(&format!("/api/v1/sessions?user_game_id={bobs_ug}")).session(&cookie).send().await
            .assert_error(StatusCode::NOT_FOUND, "not_found");
        for bad in ["limit=0", "limit=201", "before=junk", "user_game_id=x", "other=1"] {
            server.get(&format!("/api/v1/sessions?{bad}")).session(&cookie).send().await
                .assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        }
        // Cookie only.
        server.get("/api/v1/sessions").bearer(&tokens.access).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
    }
}

db_test! {
    async fn totals_merge_overlaps_across_devices_and_add_the_offsets(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie, first) = server.user_with_device("alice@example.com", "alice").await;
        let second = server.pair(&cookie, None).await;
        let (_, bob_cookie, _) = server.user_with_device("bob@example.com", "bob").await;
        let local = Uuid::now_v7();
        let reply = server.post(&format!("/api/v1/devices/me/games/{local}:map"), json!({
            "unidentified": true, "name": "Hades", "imported": { "legacy_key": Uuid::now_v7(), "seconds": 1000 },
        })).bearer(&first.access).send().await;
        let user_game: Uuid = reply.json["user_game"]["id"].as_str().unwrap().parse().unwrap();
        let other = server.map_to(&second.access, user_game).await;
        let (unplayed, unplayed_ug) = server.local_game(&first.access, "Unplayed").await;
        let _ = unplayed;

        // Device 1: tracked 10:00–11:00, private. Device 2: manual 10:30–11:30, imported 11:15–12:00 and 13:00–13:10.
        server.batch_ok(&first.access, json!([session(Uuid::now_v7(), local, "2026-01-01T10:00:00Z", "2026-01-01T11:00:00Z", "tracked", "private")])).await;
        server.batch_ok(&second.access, json!([
            session(Uuid::now_v7(), other, "2026-01-01T10:30:00Z", "2026-01-01T11:30:00Z", "manual", "public"),
            session(Uuid::now_v7(), other, "2026-01-01T11:15:00Z", "2026-01-01T12:00:00Z", "imported", "public"),
            session(Uuid::now_v7(), other, "2026-01-01T13:00:00Z", "2026-01-01T13:10:00Z", "imported", "public"),
        ])).await;

        let reply = server.get(&format!("/api/v1/user-games/{user_game}")).session(&cookie).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(reply.json["user_game"]["display_name"], "Hades");
        assert_eq!(reply.json["totals"], json!({
            "total_seconds": 3600 + 1800 + 2400 + 1000,
            "sources": { "tracked": 3600, "manual": 1800, "imported": 2400, "offset": 1000 },
            "session_count": 4,
            "last_played": "2026-01-01T13:10:00.000Z",
        }));
        let empty = server.get(&format!("/api/v1/user-games/{unplayed_ug}")).session(&cookie).send().await;
        assert_eq!(empty.json["totals"], json!({
            "total_seconds": 0, "sources": { "tracked": 0, "manual": 0, "imported": 0, "offset": 0 },
            "session_count": 0, "last_played": null,
        }));

        let list = server.get("/api/v1/stats/games?tz=Europe/Budapest").session(&cookie).send().await;
        assert_eq!(list.status, StatusCode::OK, "{}", list.json);
        assert_eq!(list.json.as_array().unwrap().len(), 2);
        assert_eq!(list.json[0]["user_game_id"], json!(user_game));
        assert_eq!(list.json[0]["totals"]["total_seconds"], 8800);
        assert_eq!(list.json[1]["totals"]["total_seconds"], 0);

        // ID guessing, a bad ID, bad zones, cookie only.
        server.get(&format!("/api/v1/user-games/{user_game}")).session(&bob_cookie).send().await
            .assert_error(StatusCode::NOT_FOUND, "not_found");
        server.get("/api/v1/user-games/nope").session(&cookie).send().await.assert_error(StatusCode::NOT_FOUND, "not_found");
        assert_eq!(server.get("/api/v1/stats/games?tz=UTC").session(&bob_cookie).send().await.json, json!([]));
        let reply = server.get("/api/v1/stats/games?tz=Mars/Olympus").session(&cookie).send().await;
        reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        assert_eq!(reply.json["details"], json!({ "tz": "validation.time_zone_unknown" }));
        server.get("/api/v1/stats/games").session(&cookie).send().await
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        server.get(&format!("/api/v1/user-games/{user_game}")).bearer(&first.access).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
    }
}

db_test! {
    async fn daily_stats_follow_the_local_days_of_the_zone(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie, first) = server.user_with_device("alice@example.com", "alice").await;
        let second = server.pair(&cookie, None).await;
        let (_, bob_cookie, _) = server.user_with_device("bob@example.com", "bob").await;
        let local = Uuid::now_v7();
        let reply = server.post(&format!("/api/v1/devices/me/games/{local}:map"), json!({
            "unidentified": true, "name": "Hades", "imported": { "legacy_key": Uuid::now_v7(), "seconds": 99999 },
        })).bearer(&first.access).send().await;
        let hades: Uuid = reply.json["user_game"]["id"].as_str().unwrap().parse().unwrap();
        let other = server.map_to(&second.access, hades).await;
        let (celeste_local, celeste) = server.local_game(&first.access, "Celeste").await;

        server.batch_ok(&first.access, json!([
            // Budapest, 2026-03-29 (23 h): local 01:00–04:00 is 00:00Z–02:00Z, two real hours.
            tracked(local, "2026-03-29T00:00:00Z", "2026-03-29T02:00:00Z"),
            // Across midnight: local 22:00 on the 30th to 03:00 on the 31st (CEST): 2 h and 3 h.
            tracked(local, "2026-03-30T20:00:00Z", "2026-03-31T01:00:00Z"),
            // Another game on the 31st.
            tracked(celeste_local, "2026-03-31T08:00:00Z", "2026-03-31T08:30:00Z"),
            // Before the range: local 22:00 on the 27th to 01:00 on the 28th: 1 h on the 28th.
            tracked(local, "2026-03-27T21:00:00Z", "2026-03-28T00:00:00Z"),
        ])).await;
        // The other device overlaps the across-midnight session: it counts once.
        server.batch_ok(&second.access, json!([tracked(other, "2026-03-30T21:00:00Z", "2026-03-30T23:00:00Z")])).await;

        let reply = server.get("/api/v1/stats/daily?from=2026-03-28&to=2026-04-01&tz=Europe/Budapest").session(&cookie).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        let entry = |id: Uuid, seconds: u32| json!({ "user_game_id": id, "seconds": seconds });
        let mut day31 = vec![entry(hades, 3 * 3600), entry(celeste, 1800)];
        day31.sort_by_key(|e| e["user_game_id"].as_str().unwrap().to_owned());
        assert_eq!(reply.json["days"], json!([
            { "date": "2026-03-28", "games": [entry(hades, 3600)] },
            { "date": "2026-03-29", "games": [entry(hades, 7200)] },
            { "date": "2026-03-30", "games": [entry(hades, 7200)] },
            { "date": "2026-03-31", "games": day31 },
            { "date": "2026-04-01", "games": [] },
        ]));

        // The October change: a session over the whole local 25 h day.
        server.batch_ok(&first.access, json!([tracked(local, "2026-10-24T22:00:00Z", "2026-10-25T23:00:00Z")])).await;
        let reply = server.get("/api/v1/stats/daily?from=2026-10-25&to=2026-10-25&tz=Europe/Budapest").session(&cookie).send().await;
        assert_eq!(reply.json["days"], json!([{ "date": "2026-10-25", "games": [entry(hades, 25 * 3600)] }]));
        // In UTC the same session splits differently.
        let reply = server.get("/api/v1/stats/daily?from=2026-10-24&to=2026-10-25&tz=UTC").session(&cookie).send().await;
        assert_eq!(reply.json["days"][0]["games"], json!([entry(hades, 2 * 3600)]));
        assert_eq!(reply.json["days"][1]["games"], json!([entry(hades, 23 * 3600)]));

        // Bob sees empty days.
        let reply = server.get("/api/v1/stats/daily?from=2026-03-28&to=2026-03-29&tz=UTC").session(&bob_cookie).send().await;
        assert_eq!(reply.json["days"], json!([{ "date": "2026-03-28", "games": [] }, { "date": "2026-03-29", "games": [] }]));

        // Input checks.
        for (query, details) in [
            ("from=2024-01-01&to=2025-01-01&tz=UTC", json!({ "to": "validation.out_of_range" })),
            ("from=2024-01-02&to=2024-01-01&tz=UTC", json!({ "from": "validation.out_of_range" })),
            ("from=2024-1-1&to=2024-02-30&tz=Nowhere/Land", json!({
                "from": "validation.invalid_body", "to": "validation.invalid_body", "tz": "validation.time_zone_unknown",
            })),
            ("from=2024-01-01&to=2024-01-02&tz=..%2Fetc", json!({ "tz": "validation.time_zone_unknown" })),
        ] {
            let reply = server.get(&format!("/api/v1/stats/daily?{query}")).session(&cookie).send().await;
            reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
            assert_eq!(reply.json["details"], details, "{query}");
        }
        let reply = server.get("/api/v1/stats/daily?from=2024-01-01&to=2024-12-31&tz=UTC").session(&cookie).send().await;
        assert_eq!(reply.json["days"].as_array().unwrap().len(), 366);
        server.get("/api/v1/stats/daily?from=2024-01-01&tz=UTC").session(&cookie).send().await
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
        server.get("/api/v1/stats/daily?from=2024-01-01&to=2024-01-01&tz=UTC").bearer(&first.access).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
    }
}
