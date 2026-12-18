//! The SGDB proxy ([ADR 0046]) through the router, with a fake upstream that counts its calls.
//!
//! [ADR 0046]: ../../../../../docs/decisions/0046-sgdb-proxy-search-and-game-lookup-in-m6.md

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::http::{StatusCode, header};
use protocol::MAX_SGDB_ID;
use serde_json::json;
use sgdb::{Asset, AssetKind, DownloadedImage, Game, SgdbError, SgdbFuture, SgdbSource};
use sqlx::PgPool;
use tokio::sync::Semaphore;

use super::{NoAssets, Server, router_for};
use crate::{
    auth::limits::{Clock, Limits, SGDB_PER_USER_BURST},
    sgdb_proxy::{self, GameLookup, SgdbProxy, UpstreamGate},
    testing::{config, db_test, hasher, state_with_config},
};

/// An SGDB ID that the fake does not know.
pub(super) const UNKNOWN_ID: u64 = 404_404;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Ok,
    Fail,
    RateLimited,
}

/// A fake SGDB: counts its calls, can fail, and can hold every call until the test lets it go.
pub(super) struct FakeSgdb {
    calls: AtomicUsize,
    mode: Mutex<Mode>,
    gate: Option<Semaphore>,
}

impl FakeSgdb {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            mode: Mutex::new(Mode::Ok),
            gate: None,
        })
    }

    /// A fake whose calls wait until [`FakeSgdb::release`].
    pub(super) fn held() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            mode: Mutex::new(Mode::Ok),
            gate: Some(Semaphore::new(0)),
        })
    }

    pub(super) fn release(&self, n: usize) {
        self.gate.as_ref().unwrap().add_permits(n);
    }

    pub(super) fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    pub(super) fn set(&self, mode: Mode) {
        *self.mode.lock().unwrap() = mode;
    }

    async fn enter(&self) -> Result<(), SgdbError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(gate) = &self.gate {
            gate.acquire().await.unwrap().forget();
        }
        let mode = *self.mode.lock().unwrap();
        match mode {
            Mode::Ok => Ok(()),
            Mode::Fail => Err(SgdbError::Server { status: 500 }),
            Mode::RateLimited => Err(SgdbError::RateLimited {
                retry_after: Some(Duration::from_secs(30)),
            }),
        }
    }
}

fn game(id: u64, name: &str) -> Game {
    Game {
        id,
        name: name.to_owned(),
        verified: true,
        release_date: Some(1_600_387_200),
    }
}

impl SgdbSource for FakeSgdb {
    fn search<'a>(&'a self, term: &'a str) -> SgdbFuture<'a, Vec<Game>> {
        Box::pin(async move {
            self.enter().await?;
            Ok(vec![
                game(5, &format!("Result for {term}")),
                game(6, "Other"),
            ])
        })
    }

    fn game(&self, id: u64) -> SgdbFuture<'_, Game> {
        Box::pin(async move {
            self.enter().await?;
            if id == UNKNOWN_ID {
                Err(SgdbError::NotFound)
            } else {
                Ok(game(id, "Hades"))
            }
        })
    }

    fn assets(&self, _game_id: u64, _kind: AssetKind) -> SgdbFuture<'_, Vec<Asset>> {
        Box::pin(async { Err(SgdbError::NotFound) })
    }

    fn download<'a>(&'a self, _asset: &'a Asset) -> SgdbFuture<'a, DownloadedImage> {
        Box::pin(async { Err(SgdbError::NotFound) })
    }
}

/// A server with the proxy on, the fake upstream, and the rate limits on a manual clock.
pub(super) fn server_with(
    pool: PgPool,
    fake: &Arc<FakeSgdb>,
    gate: Option<UpstreamGate>,
) -> Server {
    let state = state_with_config(pool.clone(), config(), hasher(4), NoAssets)
        .with_limits(Limits::new(Clock::manual()));
    let upstream: Arc<dyn SgdbSource> = fake.clone();
    let state = match gate {
        Some(gate) => state.with_sgdb_proxy(SgdbProxy::with_gate(pool, upstream, gate)),
        None => state.with_sgdb(upstream),
    };
    Server {
        router: router_for(state.clone()),
        state,
    }
}

db_test! {
    async fn without_a_key_the_proxy_is_disabled_and_server_info_says_so(pool: PgPool) {
        let server = Server::new(pool);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        server.get("/api/v1/sgdb/search?term=hades").session(&cookie).send().await
            .assert_error(StatusCode::NOT_FOUND, "sgdb.disabled");
        server.get("/api/v1/sgdb/games/5").session(&cookie).send().await
            .assert_error(StatusCode::NOT_FOUND, "sgdb.disabled");
        // Never unauthenticated, on or off.
        server.get("/api/v1/sgdb/search?term=hades").send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        assert_eq!(server.get("/api/v1/server-info").send().await.json["sgdb_proxy"], false);
    }
}

db_test! {
    async fn a_search_is_cached_and_shared_by_every_spelling_of_the_term(pool: PgPool) {
        let fake = FakeSgdb::new();
        let server = server_with(pool, &fake, None);
        assert_eq!(server.get("/api/v1/server-info").send().await.json["sgdb_proxy"], true);
        server.get("/api/v1/sgdb/search?term=hades").send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;

        let reply = server.get("/api/v1/sgdb/search?term=%20Hades%20").session(&cookie).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(reply.headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
        assert_eq!(
            reply.json,
            json!([
                { "id": 5, "name": "Result for hades", "release_year": 2020, "verified": true },
                { "id": 6, "name": "Other", "release_year": 2020, "verified": true },
            ])
        );
        // Another spelling, and a desktop's bearer token: the same cache row.
        let tokens = server.pair(&cookie, None).await;
        for (uri, bearer) in [("/api/v1/sgdb/search?term=HADES", false), ("/api/v1/sgdb/search?term=%EF%BC%A8ades", true)] {
            let call = server.get(uri);
            let call = if bearer { call.bearer(&tokens.access) } else { call.session(&cookie) };
            let again = call.send().await;
            assert_eq!(again.json, reply.json, "{uri}");
        }
        assert_eq!(fake.calls(), 1);
        let keys: Vec<String> = sqlx::query_scalar("SELECT cache_key FROM sgdb_cache")
            .fetch_all(server.pool())
            .await
            .unwrap();
        assert_eq!(keys, ["search:hades"]);

        // After 7 days the row is stale and SGDB is asked again.
        sqlx::query("UPDATE sgdb_cache SET fetched_at = now() - interval '7 days 1 minute'")
            .execute(server.pool())
            .await
            .unwrap();
        server.get("/api/v1/sgdb/search?term=hades").session(&cookie).send().await;
        assert_eq!(fake.calls(), 2);
    }
}

db_test! {
    async fn a_game_and_an_unknown_id_are_cached_for_their_ttls(pool: PgPool) {
        let fake = FakeSgdb::new();
        let server = server_with(pool, &fake, None);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;

        for _ in 0..2 {
            let reply = server.get("/api/v1/sgdb/games/5254").session(&cookie).send().await;
            assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
            assert_eq!(reply.json, json!({ "id": 5254, "name": "Hades", "release_year": 2020, "verified": true }));
        }
        assert_eq!(fake.calls(), 1);

        let unknown = format!("/api/v1/sgdb/games/{UNKNOWN_ID}");
        for _ in 0..2 {
            server.get(&unknown).session(&cookie).send().await.assert_error(StatusCode::NOT_FOUND, "not_found");
        }
        assert_eq!(fake.calls(), 2);
        let stored: serde_json::Value = sqlx::query_scalar("SELECT response FROM sgdb_cache WHERE cache_key = $1")
            .bind(format!("game:{UNKNOWN_ID}"))
            .fetch_one(server.pool())
            .await
            .unwrap();
        assert_eq!(stored, json!("not_found"));

        // Two days on: the not-found entry (1 day) is stale, the game (7 days) is not.
        sqlx::query("UPDATE sgdb_cache SET fetched_at = now() - interval '2 days'")
            .execute(server.pool())
            .await
            .unwrap();
        server.get("/api/v1/sgdb/games/5254").session(&cookie).send().await;
        assert_eq!(fake.calls(), 2);
        server.get(&unknown).session(&cookie).send().await.assert_error(StatusCode::NOT_FOUND, "not_found");
        assert_eq!(fake.calls(), 3);

        // The daily cleanup: the 2-day-old game stays, an 8-day-old row and a 2-day-old not-found entry go.
        sqlx::query(
            "INSERT INTO sgdb_cache (cache_key, response, fetched_at) VALUES
                ('game:1', '{\"game\": {\"id\": 1, \"name\": \"x\", \"release_year\": null, \"verified\": false}}', now() - interval '8 days'),
                ('game:2', '\"not_found\"', now() - interval '2 days')",
        )
        .execute(server.pool())
        .await
        .unwrap();
        assert_eq!(sgdb_proxy::cleanup(server.pool()).await.unwrap(), 2);
        let mut keys: Vec<String> = sqlx::query_scalar("SELECT cache_key FROM sgdb_cache")
            .fetch_all(server.pool())
            .await
            .unwrap();
        keys.sort();
        assert_eq!(keys, ["game:404404".to_owned(), "game:5254".to_owned()]);
    }
}

db_test! {
    async fn ids_and_terms_out_of_range_never_reach_sgdb(pool: PgPool) {
        let fake = FakeSgdb::new();
        let server = server_with(pool, &fake, None);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        for id in ["0".to_owned(), (MAX_SGDB_ID + 1).to_string(), "abc".to_owned(), "+5".to_owned(), "99999999999999999999999".to_owned()] {
            server.get(&format!("/api/v1/sgdb/games/{id}")).session(&cookie).send().await
                .assert_error(StatusCode::NOT_FOUND, "not_found");
        }
        server.clock().advance(Duration::from_secs(60));
        for (query, code) in [
            ("", "validation.required"),
            ("?term=", "validation.required"),
            ("?term=%20%20", "validation.required"),
            (&format!("?term={}", "a".repeat(101)), "validation.out_of_range"),
            ("?term=a%00b", "validation.invalid_body"),
        ] {
            let reply = server.get(&format!("/api/v1/sgdb/search{query}")).session(&cookie).send().await;
            reply.assert_error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed");
            assert_eq!(reply.json["details"], json!({ "term": code }), "{query}");
        }
        let reply = server.get(&format!("/api/v1/sgdb/search?term={}", "a".repeat(100))).session(&cookie).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(fake.calls(), 1);
    }
}

db_test! {
    async fn an_upstream_error_is_a_502_and_is_not_cached(pool: PgPool) {
        let fake = FakeSgdb::new();
        let server = server_with(pool, &fake, None);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        fake.set(Mode::Fail);
        server.get("/api/v1/sgdb/search?term=hades").session(&cookie).send().await
            .assert_error(StatusCode::BAD_GATEWAY, "sgdb.upstream_failed");
        server.get("/api/v1/sgdb/games/5").session(&cookie).send().await
            .assert_error(StatusCode::BAD_GATEWAY, "sgdb.upstream_failed");
        assert_eq!(server.count("SELECT count(*) FROM sgdb_cache").await, 0);

        // SGDB's own rate limit is the proxy's "busy".
        fake.set(Mode::RateLimited);
        let reply = server.get("/api/v1/sgdb/search?term=hades").session(&cookie).send().await;
        reply.assert_error(StatusCode::SERVICE_UNAVAILABLE, "sgdb.busy");
        assert_eq!(reply.headers.get(header::RETRY_AFTER).unwrap(), "30");
        assert_eq!(server.count("SELECT count(*) FROM sgdb_cache").await, 0);

        fake.set(Mode::Ok);
        let reply = server.get("/api/v1/sgdb/search?term=hades").session(&cookie).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(fake.calls(), 4);
    }
}

db_test! {
    async fn concurrent_misses_of_one_key_share_one_upstream_request(pool: PgPool) {
        let fake = FakeSgdb::held();
        let server = server_with(pool, &fake, None);
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;

        let tasks: Vec<_> = (0..8)
            .map(|n| {
                let term = if n % 2 == 0 { "Hades" } else { "hades%20" };
                let call = server.get(&format!("/api/v1/sgdb/search?term={term}")).session(&cookie);
                tokio::spawn(async move { call.send().await })
            })
            .collect();
        // The first one is upstream; give the others time to queue behind it.
        for _ in 0..200 {
            if fake.calls() >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        fake.release(8);
        let mut bodies = Vec::new();
        for task in tasks {
            let reply = task.await.unwrap();
            assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
            bodies.push(reply.json);
        }
        assert_eq!(fake.calls(), 1);
        assert!(bodies.windows(2).all(|pair| pair[0] == pair[1]));
    }
}

db_test! {
    async fn each_user_gets_thirty_requests_a_minute_with_a_burst_of_ten(pool: PgPool) {
        let fake = FakeSgdb::new();
        let server = server_with(pool, &fake, None);
        let (_, alice) = server.logged_in("alice@example.com", "alice").await;
        let (_, bob) = server.logged_in("bob@example.com", "bob").await;
        for _ in 0..SGDB_PER_USER_BURST {
            let reply = server.get("/api/v1/sgdb/games/5").session(&alice).send().await;
            assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        }
        // Cache hits count too.
        let reply = server.get("/api/v1/sgdb/games/5").session(&alice).send().await;
        reply.assert_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
        assert_eq!(reply.headers.get(header::RETRY_AFTER).unwrap(), "2");
        assert_eq!(server.get("/api/v1/sgdb/games/5").session(&bob).send().await.status, StatusCode::OK);
        server.clock().advance(Duration::from_secs(2));
        assert_eq!(server.get("/api/v1/sgdb/games/5").session(&alice).send().await.status, StatusCode::OK);
        assert_eq!(fake.calls(), 1);
    }
}

db_test! {
    async fn a_request_that_would_wait_too_long_upstream_is_busy(pool: PgPool) {
        let fake = FakeSgdb::new();
        // One upstream request an hour: the second miss would wait far over 5 s.
        let gate = UpstreamGate::new(Duration::from_secs(3600), sgdb_proxy::MAX_UPSTREAM_WAIT);
        let server = server_with(pool, &fake, Some(gate));
        let (_, cookie) = server.logged_in("alice@example.com", "alice").await;
        assert_eq!(server.get("/api/v1/sgdb/search?term=hades").session(&cookie).send().await.status, StatusCode::OK);

        let reply = server.get("/api/v1/sgdb/search?term=celeste").session(&cookie).send().await;
        reply.assert_error(StatusCode::SERVICE_UNAVAILABLE, "sgdb.busy");
        let retry: u64 = reply.headers.get(header::RETRY_AFTER).unwrap().to_str().unwrap().parse().unwrap();
        assert!((3590..=3595).contains(&retry), "{retry}");
        // A cache hit needs no upstream turn.
        assert_eq!(server.get("/api/v1/sgdb/search?term=hades").session(&cookie).send().await.status, StatusCode::OK);
        assert_eq!(fake.calls(), 1);
        assert_eq!(server.count("SELECT count(*) FROM sgdb_cache").await, 1);
    }
}

db_test! {
    async fn the_catalog_lookup_tells_found_not_found_and_unavailable_apart(pool: PgPool) {
        let fake = FakeSgdb::new();
        let server = server_with(pool, &fake, None);
        let proxy = server.state.sgdb().unwrap().clone();
        assert!(matches!(proxy.lookup_game(5).await, GameLookup::Found(game) if game.id == 5 && game.name == "Hades"));
        assert!(matches!(proxy.lookup_game(UNKNOWN_ID).await, GameLookup::NotFound));
        assert!(matches!(proxy.lookup_game(0).await, GameLookup::NotFound));
        fake.set(Mode::Fail);
        assert!(matches!(proxy.lookup_game(7).await, GameLookup::Unavailable));
        // Cached answers do not need SGDB.
        assert!(matches!(proxy.lookup_game(5).await, GameLookup::Found(_)));
        assert!(matches!(proxy.lookup_game(UNKNOWN_ID).await, GameLookup::NotFound));
        assert_eq!(fake.calls(), 3);
    }
}
