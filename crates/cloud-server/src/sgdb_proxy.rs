//! The SteamGridDB proxy ([ADR 0046], [cloud.md § SteamGridDB proxy]): search and game lookup for users without a
//! key of their own, and the catalog's check of an SGDB ID.
//!
//! - **On** when `GTT_SGDB_API_KEY` is set: `main` builds an [`SgdbClient`] with [`client`] and gives it to the state.
//!   The upstream is any [`SgdbSource`], so the tests use a fake.
//! - **Cache** in `sgdb_cache`: `search:<term>` (trimmed, NFKC, lower-cased) and `game:<id>`, for [`CACHE_TTL`]. "SGDB
//!   does not know this ID" is cached as a not-found entry for [`NOT_FOUND_TTL`]. Upstream errors are not cached. The
//!   cached JSON is already the answer's shape ([`SgdbGame`]). [`cleanup`] deletes old rows; the housekeeping runs it
//!   daily.
//! - **Single-flight.** Concurrent misses of one key share one upstream request: the first one runs it, the others
//!   wait for its result ([`Flights`]). The one that runs it reads the cache once more first, so a request that missed
//!   just before another one stored the row costs no upstream request either.
//! - **Global upstream limit**: one request every [`UPSTREAM_INTERVAL`] (2 a second), for the whole replica. A request
//!   that would wait longer than [`MAX_UPSTREAM_WAIT`] for its turn gets `503 sgdb.busy` with `Retry-After`
//!   ([`UpstreamGate`]).
//! - **Errors**: a failed upstream request is `502 sgdb.upstream_failed`; SGDB's own `429` is `503 sgdb.busy`.
//!
//! The per-user limit (30 a minute, burst 10) is in [`crate::auth::limits`]; the routes are in [`crate::api::sgdb`].
//! [`SgdbProxy::lookup_game`] is the entry point for the catalog.
//!
//! [ADR 0046]: ../../../docs/decisions/0046-sgdb-proxy-search-and-game-lookup-in-m6.md
//! [cloud.md § SteamGridDB proxy]: ../../../docs/architecture/cloud.md#steamgriddb-proxy

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use protocol::{MAX_SGDB_ID, SgdbGame};
use serde::{Deserialize, Serialize};
use sgdb::{ApiKey, Game, SgdbClient, SgdbError, SgdbSource};
use sqlx::PgPool;
use time::OffsetDateTime;
use tokio::{sync::OnceCell, time::Instant};
use unicode_normalization::UnicodeNormalization;

use crate::error::ApiError;

/// How long a cached answer is served.
pub const CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How long "SGDB does not know this ID" is served.
pub const NOT_FOUND_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// The global upstream limit: one request each interval, 2 a second.
pub const UPSTREAM_INTERVAL: Duration = Duration::from_millis(500);
/// The longest a request waits for its upstream turn before it gets `503 sgdb.busy`.
pub const MAX_UPSTREAM_WAIT: Duration = Duration::from_secs(5);
/// How often the housekeeping deletes old cache rows.
pub const CLEANUP_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// The upstream client of the proxy: HTTPS only, no redirects, a 10 s timeout and a 10 MiB cap on a JSON answer
/// (cloud.md § SteamGridDB proxy). The key's format was checked with the config.
pub fn client(key: &str) -> Result<SgdbClient, SgdbError> {
    let limits = sgdb::Limits {
        connect_timeout: Duration::from_secs(10),
        api_timeout: Duration::from_secs(10),
        download_timeout: Duration::from_secs(10),
        max_api_bytes: 10 * 1024 * 1024,
        max_image_bytes: 10 * 1024 * 1024,
        max_redirects: 0,
    };
    SgdbClient::new(&ApiKey::new(key)?, limits)
}

/// Why a proxy call failed.
#[derive(Debug, Clone)]
pub enum ProxyError {
    /// SGDB does not know the game (cached for a day).
    NotFound,
    /// The upstream limit is full; try again after this long.
    Busy { retry_after: Duration },
    /// SGDB failed or did not answer.
    Upstream,
    /// The input cannot be sent to SGDB (a term with control characters, say).
    InvalidInput,
    /// The cache could not be read or written. The text is for the log.
    Database(Arc<sqlx::Error>),
}

impl From<sqlx::Error> for ProxyError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(Arc::new(error))
    }
}

impl From<ProxyError> for ApiError {
    fn from(error: ProxyError) -> Self {
        match error {
            ProxyError::NotFound => ApiError::NotFound,
            ProxyError::Busy { retry_after } => ApiError::SgdbBusy {
                retry_after_secs: whole_secs_up(retry_after),
            },
            ProxyError::Upstream => ApiError::SgdbUpstreamFailed,
            ProxyError::InvalidInput => {
                ApiError::field("term", crate::error::FieldError::InvalidBody)
            }
            ProxyError::Database(error) => {
                ApiError::internal(anyhow::anyhow!("the SGDB cache failed: {error}"))
            }
        }
    }
}

fn whole_secs_up(duration: Duration) -> u64 {
    (duration.as_secs() + u64::from(duration.subsec_nanos() > 0)).max(1)
}

/// The answer of [`SgdbProxy::lookup_game`], for the catalog.
#[derive(Debug, Clone)]
pub enum GameLookup {
    Found(SgdbGame),
    /// SGDB does not know the ID.
    NotFound,
    /// The proxy cannot tell now: busy, an upstream failure or a database error. Try again later.
    Unavailable,
}

/// What `sgdb_cache.response` holds: `{"search": […]}`, `{"game": {…}}` or the string `"not_found"`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Cached {
    Search(Vec<SgdbGame>),
    Game(SgdbGame),
    NotFound,
}

/// The global upstream limit: a reservation clock. Each upstream request takes the next free slot; slots are
/// `interval` apart. A request whose slot is more than `max_wait` away takes none and is told how long until it would
/// fit.
#[derive(Debug)]
pub struct UpstreamGate {
    interval: Duration,
    max_wait: Duration,
    next_free: Mutex<Option<Instant>>,
}

impl UpstreamGate {
    pub fn new(interval: Duration, max_wait: Duration) -> Self {
        Self {
            interval,
            max_wait,
            next_free: Mutex::new(None),
        }
    }

    /// Waits for a slot, or refuses with how long until a retry would fit.
    async fn acquire(&self) -> Result<(), ProxyError> {
        let wait = {
            let now = Instant::now();
            let mut next_free = lock(&self.next_free);
            let slot = next_free.map_or(now, |next| next.max(now));
            let wait = slot - now;
            if wait > self.max_wait {
                return Err(ProxyError::Busy {
                    retry_after: wait - self.max_wait,
                });
            }
            *next_free = Some(slot + self.interval);
            wait
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        Ok(())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

type Flight = Arc<OnceCell<Result<Cached, ProxyError>>>;

/// The upstream requests in flight, by cache key.
#[derive(Debug, Default)]
struct Flights(Mutex<HashMap<String, Flight>>);

impl Flights {
    /// Runs `fetch` once for every concurrent caller with the same key; all of them get its result. If the caller
    /// that runs it is dropped, the next waiter runs it.
    async fn run<F>(&self, key: &str, fetch: impl FnOnce() -> F) -> Result<Cached, ProxyError>
    where
        F: Future<Output = Result<Cached, ProxyError>>,
    {
        let flight = lock(&self.0)
            .entry(key.to_owned())
            .or_insert_with(|| Arc::new(OnceCell::new()))
            .clone();
        let result = flight.get_or_init(fetch).await.clone();
        // The first caller back removes the finished flight, so the next miss asks again (an error is never kept).
        let mut flights = lock(&self.0);
        if flights
            .get(key)
            .is_some_and(|current| Arc::ptr_eq(current, &flight))
        {
            flights.remove(key);
        }
        result
    }
}

/// The proxy: the upstream, the cache, the flights and the upstream limit. One per replica.
pub struct SgdbProxy {
    upstream: Arc<dyn SgdbSource>,
    db: PgPool,
    flights: Flights,
    gate: UpstreamGate,
}

impl std::fmt::Debug for SgdbProxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SgdbProxy")
            .field("gate", &self.gate)
            .finish_non_exhaustive()
    }
}

impl SgdbProxy {
    pub fn new(db: PgPool, upstream: Arc<dyn SgdbSource>) -> Self {
        Self::with_gate(
            db,
            upstream,
            UpstreamGate::new(UPSTREAM_INTERVAL, MAX_UPSTREAM_WAIT),
        )
    }

    /// The proxy with another upstream limit, for tests.
    pub fn with_gate(db: PgPool, upstream: Arc<dyn SgdbSource>, gate: UpstreamGate) -> Self {
        Self {
            upstream,
            db,
            flights: Flights::default(),
            gate,
        }
    }

    /// Searches SGDB by name. `term` is already 1 to 100 characters after trim.
    pub async fn search(&self, term: &str) -> Result<Vec<SgdbGame>, ProxyError> {
        let term = normalize_term(term);
        let key = format!("search:{term}");
        match self
            .cached_or_fetch(&key, || async {
                Ok(Cached::Search(
                    self.upstream
                        .search(&term)
                        .await
                        .map_err(upstream_error)?
                        .into_iter()
                        .filter_map(to_protocol)
                        .collect(),
                ))
            })
            .await?
        {
            Cached::Search(games) => Ok(games),
            other => Err(unexpected(&key, &other)),
        }
    }

    /// One SGDB game. An ID of 0 or above [`MAX_SGDB_ID`] is [`ProxyError::NotFound`] without a request.
    pub async fn game(&self, id: u64) -> Result<SgdbGame, ProxyError> {
        if id == 0 || id > MAX_SGDB_ID {
            return Err(ProxyError::NotFound);
        }
        let key = format!("game:{id}");
        let found = self
            .cached_or_fetch(&key, || async {
                match self.upstream.game(id).await {
                    Ok(game) => Ok(to_protocol(game).map_or(Cached::NotFound, Cached::Game)),
                    Err(SgdbError::NotFound) => Ok(Cached::NotFound),
                    Err(error) => Err(upstream_error(error)),
                }
            })
            .await?;
        match found {
            Cached::Game(game) => Ok(game),
            Cached::NotFound => Err(ProxyError::NotFound),
            other => Err(unexpected(&key, &other)),
        }
    }

    /// The catalog's check of an SGDB ID ([ADR 0045]): found, not found, or no answer now.
    ///
    /// [ADR 0045]: ../../../docs/decisions/0045-game-identity-and-mapping.md
    pub async fn lookup_game(&self, id: u64) -> GameLookup {
        match self.game(id).await {
            Ok(game) => GameLookup::Found(game),
            Err(ProxyError::NotFound) => GameLookup::NotFound,
            Err(error) => {
                tracing::warn!(id, ?error, "cannot look an SGDB game up");
                GameLookup::Unavailable
            }
        }
    }

    async fn cached_or_fetch<F>(
        &self,
        key: &str,
        fetch: impl FnOnce() -> F,
    ) -> Result<Cached, ProxyError>
    where
        F: Future<Output = Result<Cached, ProxyError>>,
    {
        if let Some(cached) = self.read_cache(key).await? {
            return Ok(cached);
        }
        self.flights
            .run(key, || async {
                if let Some(cached) = self.read_cache(key).await? {
                    return Ok(cached);
                }
                self.gate.acquire().await?;
                let fresh = fetch().await?;
                self.write_cache(key, &fresh).await?;
                Ok(fresh)
            })
            .await
    }

    async fn read_cache(&self, key: &str) -> Result<Option<Cached>, ProxyError> {
        let value: Option<serde_json::Value> = sqlx::query_scalar(
            "SELECT response FROM sgdb_cache
             WHERE cache_key = $1
               AND fetched_at > now() - make_interval(secs => CASE WHEN response = to_jsonb('not_found'::text) THEN $3 ELSE $2 END)",
        )
        .bind(key)
        .bind(CACHE_TTL.as_secs_f64())
        .bind(NOT_FOUND_TTL.as_secs_f64())
        .fetch_optional(&self.db)
        .await?;
        // A row that does not parse (an older format) counts as a miss and is replaced.
        Ok(value.and_then(|value| serde_json::from_value(value).ok()))
    }

    async fn write_cache(&self, key: &str, value: &Cached) -> Result<(), ProxyError> {
        let json = serde_json::to_value(value).map_err(|error| {
            ProxyError::Database(Arc::new(sqlx::Error::Encode(Box::new(error))))
        })?;
        sqlx::query(
            "INSERT INTO sgdb_cache (cache_key, response, fetched_at) VALUES ($1, $2, now())
             ON CONFLICT (cache_key) DO UPDATE SET response = EXCLUDED.response, fetched_at = EXCLUDED.fetched_at",
        )
        .bind(key)
        .bind(json)
        .execute(&self.db)
        .await?;
        Ok(())
    }
}

/// The cache key form of a term: trimmed, NFKC, lower-cased.
pub fn normalize_term(term: &str) -> String {
    term.trim().nfkc().collect::<String>().to_lowercase()
}

fn upstream_error(error: SgdbError) -> ProxyError {
    match error {
        SgdbError::RateLimited { retry_after } => {
            tracing::warn!("SteamGridDB rate-limited the proxy");
            ProxyError::Busy {
                retry_after: retry_after.unwrap_or(Duration::from_secs(60)),
            }
        }
        SgdbError::InvalidInput { .. } => ProxyError::InvalidInput,
        error => {
            tracing::warn!(code = error.code(), "a SteamGridDB request failed");
            ProxyError::Upstream
        }
    }
}

fn unexpected(key: &str, value: &Cached) -> ProxyError {
    tracing::error!(key, ?value, "the SGDB cache holds the wrong kind of answer");
    ProxyError::Upstream
}

/// SGDB's game in the answer's shape. An ID above [`MAX_SGDB_ID`] cannot be sent to the web UI and is left out.
fn to_protocol(game: Game) -> Option<SgdbGame> {
    if game.id == 0 || game.id > MAX_SGDB_ID {
        return None;
    }
    Some(SgdbGame {
        id: game.id,
        name: game.name,
        release_year: game
            .release_date
            .and_then(|secs| OffsetDateTime::from_unix_timestamp(secs).ok())
            .map(OffsetDateTime::year),
        verified: game.verified,
    })
}

/// Deletes the cache rows past their TTL. Returns how many.
pub async fn cleanup(pool: &PgPool) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(
        "DELETE FROM sgdb_cache
         WHERE fetched_at <= now() - make_interval(secs => $1)
            OR (response = to_jsonb('not_found'::text) AND fetched_at <= now() - make_interval(secs => $2))",
    )
    .bind(CACHE_TTL.as_secs_f64())
    .bind(NOT_FOUND_TTL.as_secs_f64())
    .execute(pool)
    .await?
    .rows_affected())
}

/// Runs [`cleanup`] every [`CLEANUP_INTERVAL`], the first time at once. `main` aborts it at shutdown.
pub fn spawn_cleanup(pool: PgPool) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(CLEANUP_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            match cleanup(&pool).await {
                Ok(rows) => tracing::debug!(rows, "deleted old SGDB cache rows"),
                Err(error) => {
                    tracing::warn!(
                        error = format!("{error:#}"),
                        "cannot delete old SGDB cache rows"
                    );
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terms_are_trimmed_nfkc_and_lower_cased() {
        assert_eq!(normalize_term("  Hades II "), "hades ii");
        assert_eq!(normalize_term("ＨＡＤＥＳ"), "hades");
        assert_eq!(normalize_term("ﬁnal"), "final");
    }

    #[test]
    fn games_map_to_the_answer_shape() {
        let game = Game {
            id: 5,
            name: "Hades".to_owned(),
            verified: true,
            release_date: Some(1_600_387_200),
        };
        assert_eq!(
            to_protocol(game.clone()),
            Some(SgdbGame {
                id: 5,
                name: "Hades".to_owned(),
                release_year: Some(2020),
                verified: true
            })
        );
        assert_eq!(
            to_protocol(Game {
                id: MAX_SGDB_ID + 1,
                ..game.clone()
            }),
            None
        );
        assert_eq!(
            to_protocol(Game {
                release_date: None,
                ..game
            })
            .unwrap()
            .release_year,
            None
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_gate_spaces_requests_and_refuses_a_long_wait() {
        let gate = UpstreamGate::new(Duration::from_secs(2), Duration::from_secs(5));
        let start = Instant::now();
        // Slots at 0, 2 and 4 s; the fourth would wait 6 s, 1 s more than allowed.
        let (a, b, c, d) = tokio::join!(
            gate.acquire(),
            gate.acquire(),
            gate.acquire(),
            gate.acquire()
        );
        a.unwrap();
        b.unwrap();
        c.unwrap();
        match d {
            Err(ProxyError::Busy { retry_after }) => {
                assert_eq!(retry_after, Duration::from_secs(1))
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(start.elapsed(), Duration::from_secs(4));
        // At 4 s the next slot is 6 s: 2 s away.
        gate.acquire().await.unwrap();
        assert_eq!(start.elapsed(), Duration::from_secs(6));
    }
}
