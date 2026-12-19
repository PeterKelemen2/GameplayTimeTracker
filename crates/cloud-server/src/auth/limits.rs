//! The rate limits of [ADR 0039], in process, one set per replica.
//!
//! | Limit                    | Key                    | Rule                                                              |
//! |--------------------------|------------------------|-------------------------------------------------------------------|
//! | General, every route     | client IP              | GCRA: 300 at once, then one more every 100 ms (600 a minute)      |
//! | General, session cookie  | `sha256` of the cookie | GCRA: 120 at once, then one more every 200 ms (300 a minute)      |
//! | Login                    | client IP              | GCRA: 20 at once, then one more every 15 s (20 in 5 minutes)      |
//! | Login failures           | (email, client IP)     | n ≥ 5 failures: `429` until 2^(n−5) s after the last one, ≤ 15 min |
//! | Login failures           | email, across IPs      | n ≥ 10 failures in 15 minutes: each attempt waits `min(n−9, 5)` s  |
//! | Setup, register          | client IP              | GCRA: 10 at once, then one more every 90 s (10 in 15 minutes)     |
//! | General, bearer token    | `sha256` of the session ID | The cookie limit's budget and map (ADR 0043)                  |
//! | `/oauth/token`           | client IP              | GCRA: 30 at once, then one more every 10 s (30 in 5 minutes)      |
//! | `POST /api/v1/oauth/authorize` | user ID          | GCRA: 10 at once, then one more every 6 s (10 a minute)           |
//! | SGDB proxy routes        | user ID                | GCRA: 10 at once, then one more every 2 s (30 a minute), ADR 0046 |
//! | SGDB checks of new IDs (`games:resolve`, `:map`) | user ID | The SGDB proxy limit's budget and map; spent → unverified (ADR 0046) |
//! | New catalog rows (`games:resolve`, `:map`) | user ID | GCRA: 400 at once, then one more every 18 s (200 an hour), ADR 0045 |
//!
//! The general limits run as a middleware on every route ([`general`]), keyed by the client IP that
//! [`crate::request_context`] resolved, so a forged `X-Forwarded-For` from an untrusted peer changes nothing. The
//! cookie limit keys the session cookie that the request presents (the name for its TLS status), valid or not; a
//! client that sends a new cookie value each time still meets the per-IP limit. A bearer request is keyed by the
//! `sha256` of the session ID in its token ([ADR 0043]): the access token changes at each refresh, the session ID does
//! not. The key is fixed-size, whatever the header holds; a malformed token is keyed by its text before the first `.`.
//!
//! The handlers call [`before_login`] and [`before_account_creation`] before any password hashing starts, and
//! [`after_login`] with the outcome. Keep the call sites where they are: the order "limit, then hash" is what makes a
//! flood cheap to refuse.
//!
//! - The per-IP limits are keyed [`governor`] limiters. An IPv6 client is keyed by its /64, the block one host
//!   usually gets, so a host cannot step around the limit by changing its address.
//! - The failure counters are two small maps behind one mutex. They key emails by `sha256` of the normalized email,
//!   so a key has a fixed size, whatever the request sent. Unknown emails count like known ones.
//! - Memory stays bounded: [`Limits::prune`] runs every minute from [`spawn_pruner`] and drops what no longer
//!   matters, and each failure map holds at most [`MAX_FAILURE_KEYS`] keys; a new key in a full map first drops the
//!   oldest tenth.
//! - Time comes from a [`Clock`], so the tests move time by hand and never sleep.
//!
//! [ADR 0039]: ../../../../docs/decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md
//! [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md

use std::{
    collections::{HashMap, VecDeque},
    net::{IpAddr, Ipv6Addr},
    num::NonZeroU32,
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::Duration,
};

use governor::{
    Quota, RateLimiter, clock::Clock as _, middleware::NoOpMiddleware,
    state::keyed::HashMapStateStore,
};
use sha2::{Digest, Sha256};

use axum::{
    extract::{Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};

use uuid::Uuid;

use crate::{
    AppState,
    auth::{bearer, session},
    error::ApiError,
    request_context::RequestContext,
};

/// Login attempts per client IP: a burst of this many …
pub const LOGIN_PER_IP_BURST: u32 = 20;
/// … then one more each period: 20 in 5 minutes.
pub const LOGIN_PER_IP_PERIOD: Duration = Duration::from_secs(15);
/// Setup and registration requests per client IP: a burst of this many …
pub const CREATION_PER_IP_BURST: u32 = 10;
/// … then one more each period: 10 in 15 minutes.
pub const CREATION_PER_IP_PERIOD: Duration = Duration::from_secs(90);

/// `/oauth/token` requests per client IP: a burst of this many …
pub const TOKEN_PER_IP_BURST: u32 = 30;
/// … then one more each period: 30 in 5 minutes.
pub const TOKEN_PER_IP_PERIOD: Duration = Duration::from_secs(10);
/// `POST /api/v1/oauth/authorize` requests per user: a burst of this many …
pub const AUTHORIZE_PER_USER_BURST: u32 = 10;
/// … then one more each period: 10 a minute.
pub const AUTHORIZE_PER_USER_PERIOD: Duration = Duration::from_secs(6);

/// SGDB proxy requests per user: a burst of this many …
pub const SGDB_PER_USER_BURST: u32 = 10;
/// … then one more each period: 30 a minute.
pub const SGDB_PER_USER_PERIOD: Duration = Duration::from_secs(2);

/// New catalog rows (`games`) per user: a burst of this many …
pub const NEW_GAMES_PER_USER_BURST: u32 = 400;
/// … then one more each period: 200 an hour.
pub const NEW_GAMES_PER_USER_PERIOD: Duration = Duration::from_secs(18);

/// Failures of one (email, IP) pair before the backoff starts.
pub const PAIR_FREE_FAILURES: u32 = 5;
/// The longest backoff of one (email, IP) pair.
pub const PAIR_MAX_BACKOFF: Duration = Duration::from_secs(15 * 60);
/// A pair's counter is forgotten this long after its last failure. Longer than [`PAIR_MAX_BACKOFF`], so the counter
/// outlives every backoff.
pub const PAIR_FORGET_AFTER: Duration = Duration::from_secs(30 * 60);

/// The window of the per-email failure count.
pub const EMAIL_WINDOW: Duration = Duration::from_secs(15 * 60);
/// Failures of one email in the window before attempts are delayed.
pub const EMAIL_FREE_FAILURES: usize = 9;
/// The longest delay of one attempt.
pub const EMAIL_MAX_DELAY: Duration = Duration::from_secs(5);
/// The failures kept per email. The delay is the same for any count from here up, so older ones are not needed.
const EMAIL_KEPT_FAILURES: usize = EMAIL_FREE_FAILURES + 5;

/// General requests per client IP: a burst of this many …
pub const GENERAL_PER_IP_BURST: u32 = 300;
/// … then one more each period: 600 a minute.
pub const GENERAL_PER_IP_PERIOD: Duration = Duration::from_millis(100);
/// General requests per presented session cookie: a burst of this many …
pub const GENERAL_PER_COOKIE_BURST: u32 = 120;
/// … then one more each period: 300 a minute.
pub const GENERAL_PER_COOKIE_PERIOD: Duration = Duration::from_millis(200);

/// The most keys of each failure map.
pub const MAX_FAILURE_KEYS: usize = 65_536;
/// How often [`spawn_pruner`] prunes.
pub const PRUNE_INTERVAL: Duration = Duration::from_secs(60);

/// The time source of the limits: the monotonic clock, or a clock that the tests move by hand.
#[derive(Debug, Clone)]
pub struct Clock(Arc<ClockKind>);

#[derive(Debug)]
enum ClockKind {
    Real(std::time::Instant),
    #[cfg(test)]
    Manual(Mutex<ManualTime>),
}

#[cfg(test)]
#[derive(Debug, Default)]
struct ManualTime {
    now: Duration,
    slept: Duration,
}

impl Clock {
    /// The monotonic clock.
    pub fn real() -> Self {
        Self(Arc::new(ClockKind::Real(std::time::Instant::now())))
    }

    /// A clock that stands still until [`Clock::advance`]. Sleeping moves it at once, and adds to
    /// [`Clock::slept`].
    #[cfg(test)]
    pub(crate) fn manual() -> Self {
        Self(Arc::new(ClockKind::Manual(Mutex::default())))
    }

    #[cfg(test)]
    pub(crate) fn advance(&self, by: Duration) {
        if let ClockKind::Manual(time) = &*self.0 {
            lock(time).now += by;
        }
    }

    /// The total time slept on a manual clock.
    #[cfg(test)]
    pub(crate) fn slept(&self) -> Duration {
        match &*self.0 {
            ClockKind::Manual(time) => lock(time).slept,
            ClockKind::Real(_) => Duration::ZERO,
        }
    }

    /// The time since the clock started.
    pub fn elapsed(&self) -> Duration {
        match &*self.0 {
            ClockKind::Real(start) => start.elapsed(),
            #[cfg(test)]
            ClockKind::Manual(time) => lock(time).now,
        }
    }

    async fn sleep(&self, duration: Duration) {
        match &*self.0 {
            ClockKind::Real(_) => tokio::time::sleep(duration).await,
            #[cfg(test)]
            ClockKind::Manual(time) => {
                let mut time = lock(time);
                time.now += duration;
                time.slept += duration;
            }
        }
    }
}

impl governor::clock::Clock for Clock {
    type Instant = Duration;

    fn now(&self) -> Duration {
        self.elapsed()
    }
}

/// A poisoned lock still holds consistent counters: every update is a single assignment.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

type Limiter<K> = RateLimiter<K, HashMapStateStore<K>, Clock, NoOpMiddleware<Duration>>;
type KeyedLimiter = Limiter<IpAddr>;
type EmailKey = [u8; 32];
/// `sha256` of a presented session cookie value, or of a bearer token's session ID.
type CookieKey = [u8; 32];

/// The failures of one (email, IP) pair.
#[derive(Debug, Clone, Copy)]
struct PairFailures {
    count: u32,
    last: Duration,
}

impl PairFailures {
    /// How long after the last failure the pair is refused.
    fn backoff(self) -> Duration {
        if self.count < PAIR_FREE_FAILURES {
            return Duration::ZERO;
        }
        // 2^10 s is already over the cap.
        let exponent = (self.count - PAIR_FREE_FAILURES).min(10);
        Duration::from_secs(1 << exponent).min(PAIR_MAX_BACKOFF)
    }
}

#[derive(Debug, Default)]
struct Failures {
    pairs: HashMap<(EmailKey, IpAddr), PairFailures>,
    /// The newest failure times of each email, oldest first, at most [`EMAIL_KEPT_FAILURES`].
    emails: HashMap<EmailKey, VecDeque<Duration>>,
}

/// The rate limit state of one replica. Shared through the app state.
pub struct Limits {
    clock: Clock,
    general_per_ip: KeyedLimiter,
    general_per_cookie: Limiter<CookieKey>,
    login_per_ip: KeyedLimiter,
    creation_per_ip: KeyedLimiter,
    token_per_ip: KeyedLimiter,
    authorize_per_user: Limiter<Uuid>,
    sgdb_per_user: Limiter<Uuid>,
    new_games_per_user: Limiter<Uuid>,
    failures: Mutex<Failures>,
}

impl std::fmt::Debug for Limits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Limits")
            .field("clock", &self.clock)
            .field("general_per_ip_keys", &self.general_per_ip.len())
            .field("general_per_cookie_keys", &self.general_per_cookie.len())
            .field("login_per_ip_keys", &self.login_per_ip.len())
            .field("creation_per_ip_keys", &self.creation_per_ip.len())
            .field("token_per_ip_keys", &self.token_per_ip.len())
            .field("authorize_per_user_keys", &self.authorize_per_user.len())
            .field("sgdb_per_user_keys", &self.sgdb_per_user.len())
            .field("new_games_per_user_keys", &self.new_games_per_user.len())
            .finish_non_exhaustive()
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(Clock::real())
    }
}

fn quota(burst: u32, period: Duration) -> Quota {
    Quota::with_period(period)
        .expect("the period is not zero")
        .allow_burst(NonZeroU32::new(burst).expect("the burst is not zero"))
}

impl Limits {
    pub fn new(clock: Clock) -> Self {
        Self {
            general_per_ip: RateLimiter::hashmap_with_clock(
                quota(GENERAL_PER_IP_BURST, GENERAL_PER_IP_PERIOD),
                clock.clone(),
            ),
            general_per_cookie: RateLimiter::hashmap_with_clock(
                quota(GENERAL_PER_COOKIE_BURST, GENERAL_PER_COOKIE_PERIOD),
                clock.clone(),
            ),
            login_per_ip: RateLimiter::hashmap_with_clock(
                quota(LOGIN_PER_IP_BURST, LOGIN_PER_IP_PERIOD),
                clock.clone(),
            ),
            creation_per_ip: RateLimiter::hashmap_with_clock(
                quota(CREATION_PER_IP_BURST, CREATION_PER_IP_PERIOD),
                clock.clone(),
            ),
            token_per_ip: RateLimiter::hashmap_with_clock(
                quota(TOKEN_PER_IP_BURST, TOKEN_PER_IP_PERIOD),
                clock.clone(),
            ),
            authorize_per_user: RateLimiter::hashmap_with_clock(
                quota(AUTHORIZE_PER_USER_BURST, AUTHORIZE_PER_USER_PERIOD),
                clock.clone(),
            ),
            sgdb_per_user: RateLimiter::hashmap_with_clock(
                quota(SGDB_PER_USER_BURST, SGDB_PER_USER_PERIOD),
                clock.clone(),
            ),
            new_games_per_user: RateLimiter::hashmap_with_clock(
                quota(NEW_GAMES_PER_USER_BURST, NEW_GAMES_PER_USER_PERIOD),
                clock.clone(),
            ),
            clock,
            failures: Mutex::default(),
        }
    }

    /// The limits with other general quotas, `(burst, period)` per IP and per cookie, so a test needs few requests.
    #[cfg(test)]
    pub(crate) fn with_general_quotas(
        mut self,
        per_ip: (u32, Duration),
        per_cookie: (u32, Duration),
    ) -> Self {
        self.general_per_ip =
            RateLimiter::hashmap_with_clock(quota(per_ip.0, per_ip.1), self.clock.clone());
        self.general_per_cookie =
            RateLimiter::hashmap_with_clock(quota(per_cookie.0, per_cookie.1), self.clock.clone());
        self
    }

    #[cfg(test)]
    pub(crate) fn clock(&self) -> &Clock {
        &self.clock
    }

    /// The general limits of one request: per client IP, then per presented session cookie, then per bearer
    /// session ID (`bearer_session` is the token's text before the first `.`).
    pub fn check_general(
        &self,
        ip: Option<IpAddr>,
        cookie: Option<&str>,
        bearer_session: Option<&str>,
    ) -> Result<(), ApiError> {
        check(&self.general_per_ip, &self.clock, ip_key(ip))?;
        for value in [cookie, bearer_session].into_iter().flatten() {
            if !value.is_empty() {
                let key: CookieKey = Sha256::digest(value.as_bytes()).into();
                check(&self.general_per_cookie, &self.clock, key)?;
            }
        }
        Ok(())
    }

    /// The per-IP limit of `/oauth/token`.
    pub fn check_token(&self, ip: Option<IpAddr>) -> Result<(), ApiError> {
        check(&self.token_per_ip, &self.clock, ip_key(ip))
    }

    /// The per-user limit of `POST /api/v1/oauth/authorize`.
    pub fn check_authorize(&self, user_id: Uuid) -> Result<(), ApiError> {
        check(&self.authorize_per_user, &self.clock, user_id)
    }

    /// The per-user limit of the SGDB proxy routes, which the catalog's SGDB checks of new IDs share.
    pub fn check_sgdb(&self, user_id: Uuid) -> Result<(), ApiError> {
        check(&self.sgdb_per_user, &self.clock, user_id)
    }

    /// The per-user limit on new catalog rows ([`crate::games::find_or_create_game`]).
    pub fn check_new_game(&self, user_id: Uuid) -> Result<(), ApiError> {
        check(&self.new_games_per_user, &self.clock, user_id)
    }

    /// The checks of a login attempt, without the delay: the per-IP limit, then the (email, IP) backoff. Returns the
    /// per-email delay to wait before the attempt goes on.
    pub fn check_login(&self, ip: Option<IpAddr>, email: &str) -> Result<Duration, ApiError> {
        let ip = ip_key(ip);
        check(&self.login_per_ip, &self.clock, ip)?;

        let email = email_key(email);
        let now = self.clock.elapsed();
        let failures = lock(&self.failures);
        if let Some(pair) = failures.pairs.get(&(email, ip)) {
            let until = pair.last + pair.backoff();
            if now < until {
                return Err(rate_limited(until - now));
            }
        }
        let recent = failures.emails.get(&email).map_or(0, |times| {
            times
                .iter()
                .filter(|&&time| now.saturating_sub(time) < EMAIL_WINDOW)
                .count()
        });
        Ok(email_delay(recent))
    }

    /// Records how a login attempt ended.
    pub fn record_login(&self, ip: Option<IpAddr>, email: &str, outcome: LoginOutcome) {
        let ip = ip_key(ip);
        let email = email_key(email);
        let now = self.clock.elapsed();
        let mut failures = lock(&self.failures);
        match outcome {
            LoginOutcome::NotChecked => {}
            LoginOutcome::Succeeded => {
                failures.pairs.remove(&(email, ip));
            }
            LoginOutcome::Failed => {
                let Failures { pairs, emails } = &mut *failures;
                make_room(pairs, &(email, ip), |pair| pair.last);
                let pair = pairs.entry((email, ip)).or_insert(PairFailures {
                    count: 0,
                    last: now,
                });
                pair.count = pair.count.saturating_add(1);
                pair.last = now;

                make_room(emails, &email, |times| {
                    times.back().copied().unwrap_or_default()
                });
                let times = emails.entry(email).or_default();
                if times.len() == EMAIL_KEPT_FAILURES {
                    times.pop_front();
                }
                times.push_back(now);
            }
        }
    }

    /// The per-IP limit of setup and registration.
    pub fn check_account_creation(&self, ip: Option<IpAddr>) -> Result<(), ApiError> {
        check(&self.creation_per_ip, &self.clock, ip_key(ip))
    }

    /// Drops what no longer counts: limiter keys back at a fresh state, pair counters [`PAIR_FORGET_AFTER`] after
    /// their last failure, and email failures older than [`EMAIL_WINDOW`].
    pub fn prune(&self) {
        for limiter in [
            &self.general_per_ip,
            &self.login_per_ip,
            &self.creation_per_ip,
            &self.token_per_ip,
        ] {
            limiter.retain_recent();
            limiter.shrink_to_fit();
        }
        for limiter in [
            &self.authorize_per_user,
            &self.sgdb_per_user,
            &self.new_games_per_user,
        ] {
            limiter.retain_recent();
            limiter.shrink_to_fit();
        }
        self.general_per_cookie.retain_recent();
        self.general_per_cookie.shrink_to_fit();
        let now = self.clock.elapsed();
        let mut failures = lock(&self.failures);
        failures
            .pairs
            .retain(|_, pair| now.saturating_sub(pair.last) < PAIR_FORGET_AFTER);
        failures.emails.retain(|_, times| {
            while times
                .front()
                .is_some_and(|&time| now.saturating_sub(time) >= EMAIL_WINDOW)
            {
                times.pop_front();
            }
            !times.is_empty()
        });
        failures.pairs.shrink_to_fit();
        failures.emails.shrink_to_fit();
    }

    /// The number of keys of the general limiters: per IP, per cookie.
    #[cfg(test)]
    pub(crate) fn general_sizes(&self) -> [usize; 2] {
        [self.general_per_ip.len(), self.general_per_cookie.len()]
    }

    /// The number of keys in each map: login per IP, creation per IP, pairs, emails.
    #[cfg(test)]
    pub(crate) fn sizes(&self) -> [usize; 4] {
        let failures = lock(&self.failures);
        [
            self.login_per_ip.len(),
            self.creation_per_ip.len(),
            failures.pairs.len(),
            failures.emails.len(),
        ]
    }
}

/// Runs [`Limits::prune`] every [`PRUNE_INTERVAL`] until the limits are dropped. `main` starts it once; tests that
/// need pruning call `prune` themselves.
pub fn spawn_pruner(limits: &Arc<Limits>) -> tokio::task::JoinHandle<()> {
    let limits: Weak<Limits> = Arc::downgrade(limits);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(PRUNE_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // The first tick completes at once.
        interval.tick().await;
        loop {
            interval.tick().await;
            let Some(limits) = limits.upgrade() else {
                return;
            };
            limits.prune();
        }
    })
}

/// When `key` is new and the map is full, drops the tenth of the keys with the oldest `time`.
fn make_room<K: std::hash::Hash + Eq + Clone, V>(
    map: &mut HashMap<K, V>,
    key: &K,
    time: impl Fn(&V) -> Duration,
) {
    if map.len() < MAX_FAILURE_KEYS || map.contains_key(key) {
        return;
    }
    let mut times: Vec<Duration> = map.values().map(&time).collect();
    let cut = MAX_FAILURE_KEYS / 10;
    let (_, &mut threshold, _) = times.select_nth_unstable(cut);
    let mut dropped = 0;
    map.retain(|_, value| {
        // Ties at the threshold: drop only as many as needed.
        let drop = time(value) < threshold || (time(value) == threshold && dropped < cut);
        if drop {
            dropped += 1;
        }
        !drop
    });
}

fn check<K: std::hash::Hash + Eq + Clone>(
    limiter: &Limiter<K>,
    clock: &Clock,
    key: K,
) -> Result<(), ApiError> {
    limiter
        .check_key(&key)
        .map_err(|not_until| rate_limited(not_until.wait_time_from(clock.now())))
}

fn rate_limited(wait: Duration) -> ApiError {
    // Whole seconds, rounded up, at least one.
    let secs = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
    ApiError::RateLimited {
        retry_after_secs: secs.max(1),
    }
}

/// The delay for an email with `recent` failures in the window: `min(n − 9, 5)` s from 10 failures on.
fn email_delay(recent: usize) -> Duration {
    if recent <= EMAIL_FREE_FAILURES {
        return Duration::ZERO;
    }
    let secs = u64::try_from(recent - EMAIL_FREE_FAILURES).unwrap_or(u64::MAX);
    Duration::from_secs(secs).min(EMAIL_MAX_DELAY)
}

/// The key of a client IP: an IPv4 address as it is (an IPv4-mapped IPv6 address as IPv4), an IPv6 address cut to
/// its /64. A request without a known IP (the server always has one) shares the unspecified key.
fn ip_key(ip: Option<IpAddr>) -> IpAddr {
    match ip.map(|ip| ip.to_canonical()) {
        Some(IpAddr::V6(v6)) => {
            let bits = u128::from(v6) & !((1u128 << 64) - 1);
            IpAddr::V6(Ipv6Addr::from(bits))
        }
        Some(v4) => v4,
        None => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    }
}

fn email_key(email: &str) -> EmailKey {
    Sha256::digest(email.as_bytes()).into()
}

/// The general rate limiter of [ADR 0039], a middleware on every route. It runs inside
/// [`crate::request_context::layer`], which it needs for the client IP and the cookie name.
///
/// [ADR 0039]: ../../../../docs/decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md
pub async fn general(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let Some(context) = request.extensions().get::<RequestContext>().copied() else {
        return ApiError::internal(anyhow::anyhow!("the request context layer is missing"))
            .into_response();
    };
    let cookie = session::read_cookie(request.headers(), context.tls);
    let bearer_session = bearer::read_bearer(request.headers())
        .map(|token| token.split_once('.').map_or(token, |(session, _)| session));
    match state
        .limits()
        .check_general(context.client_ip, cookie.as_deref(), bearer_session)
    {
        Ok(()) => next.run(request).await,
        Err(error) => error.into_response(),
    }
}

/// Called before a login attempt is processed, with the normalized email. Refuses with `429 rate_limited` and
/// `Retry-After` (the per-IP limit, the (email, IP) backoff), or waits the per-email delay. Before any hashing.
pub async fn before_login(
    state: &AppState,
    context: &RequestContext,
    email: &str,
) -> Result<(), ApiError> {
    let limits = state.limits();
    let delay = limits.check_login(context.client_ip, email)?;
    if !delay.is_zero() {
        limits.clock.sleep(delay).await;
    }
    Ok(())
}

/// How a login attempt ended, for the failure counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginOutcome {
    /// The credentials were right: clears the `(email, IP)` counter.
    Succeeded,
    /// Wrong credentials, an unknown email or a disabled account: counts as a failure.
    Failed,
    /// The attempt did not get to check the credentials (`auth.busy`, an internal error): counts as nothing.
    NotChecked,
}

/// Called after a login attempt, with its outcome.
pub fn after_login(state: &AppState, context: &RequestContext, email: &str, outcome: LoginOutcome) {
    state
        .limits()
        .record_login(context.client_ip, email, outcome);
}

/// Called before a setup or registration request is processed, before any validation or hashing.
pub async fn before_account_creation(
    state: &AppState,
    context: &RequestContext,
) -> Result<(), ApiError> {
    state.limits().check_account_creation(context.client_ip)
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    const IP: Option<IpAddr> = Some(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7)));

    fn ip(n: u8) -> Option<IpAddr> {
        Some(IpAddr::V4(Ipv4Addr::new(198, 51, 100, n)))
    }

    fn limits() -> Limits {
        Limits::new(Clock::manual())
    }

    fn retry_after(result: Result<Duration, ApiError>) -> u64 {
        match result {
            Err(ApiError::RateLimited { retry_after_secs }) => retry_after_secs,
            other => panic!("expected rate_limited, got {other:?}"),
        }
    }

    #[test]
    fn login_per_ip_allows_twenty_then_one_every_fifteen_seconds() {
        let limits = limits();
        for n in 0..LOGIN_PER_IP_BURST {
            // A different email each time: only the per-IP limit counts.
            assert!(limits.check_login(IP, &format!("{n}@example.com")).is_ok());
        }
        assert_eq!(retry_after(limits.check_login(IP, "x@example.com")), 15);
        // Another IP has its own budget.
        assert!(limits.check_login(ip(1), "x@example.com").is_ok());

        limits.clock().advance(Duration::from_secs(14));
        assert_eq!(retry_after(limits.check_login(IP, "x@example.com")), 1);
        limits.clock().advance(Duration::from_secs(1));
        assert!(limits.check_login(IP, "x@example.com").is_ok());
        assert!(limits.check_login(IP, "x@example.com").is_err());
    }

    #[test]
    fn the_general_limits_key_the_ip_and_the_cookie() {
        let limits = limits()
            .with_general_quotas((3, Duration::from_secs(10)), (2, Duration::from_secs(20)));
        // The cookie limit: two per cookie value, from any IP.
        limits.check_general(IP, Some("a"), None).unwrap();
        limits.check_general(ip(1), Some("a"), None).unwrap();
        match limits.check_general(ip(2), Some("a"), None) {
            Err(ApiError::RateLimited { retry_after_secs }) => assert_eq!(retry_after_secs, 20),
            other => panic!("{other:?}"),
        }
        // Another cookie value is another key; an empty value is no cookie.
        limits.check_general(ip(3), Some("b"), None).unwrap();
        limits.check_general(ip(3), Some(""), None).unwrap();
        // The IP limit: IP has used one; two more, then refused, cookie or not.
        limits.check_general(IP, None, None).unwrap();
        limits.check_general(IP, Some("c"), None).unwrap();
        match limits.check_general(IP, Some("d"), None) {
            Err(ApiError::RateLimited { retry_after_secs }) => assert_eq!(retry_after_secs, 10),
            other => panic!("{other:?}"),
        }
        // An IPv6 client is keyed by its /64.
        let a: IpAddr = "2001:db8::1".parse().unwrap();
        let b: IpAddr = "2001:db8::2".parse().unwrap();
        for _ in 0..3 {
            limits.check_general(Some(a), None, None).unwrap();
        }
        assert!(limits.check_general(Some(b), None, None).is_err());
        assert_eq!(limits.general_sizes(), [5, 3]);

        limits.clock().advance(Duration::from_secs(60));
        limits.prune();
        assert_eq!(limits.general_sizes(), [0, 0]);
    }

    #[test]
    fn a_bearer_session_shares_the_cookie_budget() {
        let limits = limits()
            .with_general_quotas((100, Duration::from_secs(1)), (2, Duration::from_secs(20)));
        limits.check_general(IP, None, Some("session-a")).unwrap();
        limits
            .check_general(ip(1), None, Some("session-a"))
            .unwrap();
        assert!(
            limits
                .check_general(ip(2), None, Some("session-a"))
                .is_err()
        );
        limits
            .check_general(ip(2), None, Some("session-b"))
            .unwrap();
        assert_eq!(limits.general_sizes(), [3, 2]);
    }

    #[test]
    fn the_token_limit_allows_thirty_per_ip_in_five_minutes() {
        let limits = limits();
        for _ in 0..TOKEN_PER_IP_BURST {
            limits.check_token(IP).unwrap();
        }
        match limits.check_token(IP) {
            Err(ApiError::RateLimited { retry_after_secs }) => assert_eq!(retry_after_secs, 10),
            other => panic!("{other:?}"),
        }
        limits.check_token(ip(1)).unwrap();
        limits.clock().advance(TOKEN_PER_IP_PERIOD);
        limits.check_token(IP).unwrap();
    }

    #[test]
    fn the_authorize_limit_allows_ten_per_user_a_minute() {
        let limits = limits();
        let (alice, bob) = (Uuid::now_v7(), Uuid::now_v7());
        for _ in 0..AUTHORIZE_PER_USER_BURST {
            limits.check_authorize(alice).unwrap();
        }
        assert!(limits.check_authorize(alice).is_err());
        limits.check_authorize(bob).unwrap();
        limits.clock().advance(AUTHORIZE_PER_USER_PERIOD);
        limits.check_authorize(alice).unwrap();
    }

    #[test]
    fn an_ipv6_client_is_keyed_by_its_64() {
        let a: IpAddr = "2001:db8:1:2:aaaa::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:bbbb::2".parse().unwrap();
        let c: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert_eq!(ip_key(Some(a)), ip_key(Some(b)));
        assert_ne!(ip_key(Some(a)), ip_key(Some(c)));
        let mapped: IpAddr = "::ffff:203.0.113.7".parse().unwrap();
        assert_eq!(ip_key(Some(mapped)), IP.unwrap());
    }

    #[test]
    fn account_creation_allows_ten_per_ip_then_one_every_ninety_seconds() {
        let limits = limits();
        for _ in 0..CREATION_PER_IP_BURST {
            limits.check_account_creation(IP).unwrap();
        }
        match limits.check_account_creation(IP) {
            Err(ApiError::RateLimited { retry_after_secs }) => assert_eq!(retry_after_secs, 90),
            other => panic!("{other:?}"),
        }
        limits.check_account_creation(ip(1)).unwrap();
        limits.clock().advance(CREATION_PER_IP_PERIOD);
        limits.check_account_creation(IP).unwrap();
    }

    #[test]
    fn the_pair_backoff_doubles_from_the_fifth_failure_and_is_capped() {
        let limits = limits();
        let email = "alice@example.com";
        for _ in 0..PAIR_FREE_FAILURES {
            assert_eq!(limits.check_login(IP, email).unwrap(), Duration::ZERO);
            limits.record_login(IP, email, LoginOutcome::Failed);
        }
        // n = 5: refused for 2^0 = 1 s.
        assert_eq!(retry_after(limits.check_login(IP, email)), 1);
        // Another IP, and another email from this IP, are not refused.
        assert!(limits.check_login(ip(1), email).is_ok());
        assert!(limits.check_login(IP, "bob@example.com").is_ok());

        limits.clock().advance(Duration::from_secs(1));
        assert!(limits.check_login(IP, email).is_ok());
        limits.record_login(IP, email, LoginOutcome::Failed);
        // n = 6: 2 s.
        assert_eq!(retry_after(limits.check_login(IP, email)), 2);

        let pair = PairFailures {
            count: 15,
            last: Duration::ZERO,
        };
        assert_eq!(pair.backoff(), PAIR_MAX_BACKOFF);
        let pair = PairFailures {
            count: u32::MAX,
            last: Duration::ZERO,
        };
        assert_eq!(pair.backoff(), PAIR_MAX_BACKOFF);
        let pair = PairFailures {
            count: 14,
            last: Duration::ZERO,
        };
        assert_eq!(pair.backoff(), Duration::from_secs(512));
    }

    #[test]
    fn a_success_clears_the_pair_counter_but_not_the_email_count() {
        let limits = limits();
        let email = "alice@example.com";
        for _ in 0..PAIR_FREE_FAILURES {
            limits.record_login(IP, email, LoginOutcome::Failed);
        }
        limits.clock().advance(Duration::from_secs(1));
        limits.record_login(IP, email, LoginOutcome::Succeeded);
        limits.record_login(IP, email, LoginOutcome::Failed);
        // The pair starts again at 1, so no backoff.
        assert!(limits.check_login(IP, email).is_ok());
        assert_eq!(limits.sizes()[3], 1);
        // `NotChecked` counts as nothing.
        limits.record_login(IP, "x@example.com", LoginOutcome::NotChecked);
        assert_eq!(limits.sizes()[2..], [1, 1]);
    }

    #[test]
    fn the_email_delay_grows_from_ten_failures_and_never_refuses() {
        let limits = limits();
        let email = "admin@example.com";
        // Each failure from another IP, so no pair backs off.
        for n in 0u8..20 {
            let delay = limits.check_login(ip(n), email).unwrap();
            let expected = u64::from(n.saturating_sub(9)).min(5);
            assert_eq!(delay, Duration::from_secs(expected), "after {n} failures");
            limits.record_login(ip(n), email, LoginOutcome::Failed);
        }
        // The window: 15 minutes after the newest failures, no delay.
        limits.clock().advance(EMAIL_WINDOW);
        assert_eq!(limits.check_login(ip(99), email).unwrap(), Duration::ZERO);
    }

    #[test]
    fn the_email_window_slides() {
        let limits = limits();
        let email = "admin@example.com";
        for n in 0u8..10 {
            limits.record_login(ip(n), email, LoginOutcome::Failed);
            limits.clock().advance(Duration::from_secs(60));
        }
        // 10 failures, the oldest 10 minutes ago: 1 s.
        assert_eq!(
            limits.check_login(ip(50), email).unwrap(),
            Duration::from_secs(1)
        );
        // Six minutes on, the oldest has left the window.
        limits.clock().advance(Duration::from_secs(6 * 60));
        assert_eq!(limits.check_login(ip(51), email).unwrap(), Duration::ZERO);
    }

    #[test]
    fn unknown_and_known_emails_are_the_same_string_keys() {
        // The limits never ask the database; any string is a key. Checked here as: two emails, same treatment.
        let limits = limits();
        for email in ["known@example.com", "nobody@example.com"] {
            for n in 0u8..10 {
                limits.record_login(ip(n), email, LoginOutcome::Failed);
            }
            assert_eq!(
                limits.check_login(ip(77), email).unwrap(),
                Duration::from_secs(1)
            );
        }
    }

    #[test]
    fn prune_drops_what_no_longer_counts() {
        let limits = limits();
        limits.check_login(IP, "a@example.com").unwrap();
        limits.check_account_creation(IP).unwrap();
        limits.record_login(IP, "a@example.com", LoginOutcome::Failed);
        assert_eq!(limits.sizes(), [1, 1, 1, 1]);

        limits.prune();
        assert_eq!(limits.sizes(), [1, 1, 1, 1]);

        limits.clock().advance(EMAIL_WINDOW);
        limits.prune();
        // The limiters are back at a fresh state, the email window is over; the pair is remembered longer.
        assert_eq!(limits.sizes(), [0, 0, 1, 0]);

        limits.clock().advance(PAIR_FORGET_AFTER - EMAIL_WINDOW);
        limits.prune();
        assert_eq!(limits.sizes(), [0, 0, 0, 0]);
    }

    #[test]
    fn a_flood_of_new_emails_cannot_grow_the_maps_past_the_cap() {
        let limits = limits();
        let first = "first@example.com";
        limits.record_login(IP, first, LoginOutcome::Failed);
        for n in 0..(MAX_FAILURE_KEYS + 1000) {
            limits.clock().advance(Duration::from_millis(1));
            limits.record_login(IP, &format!("{n}@example.com"), LoginOutcome::Failed);
        }
        let [_, _, pairs, emails] = limits.sizes();
        assert!(pairs <= MAX_FAILURE_KEYS, "{pairs}");
        assert!(emails <= MAX_FAILURE_KEYS, "{emails}");
        // The oldest went first.
        let failures = lock(&limits.failures);
        assert!(!failures.emails.contains_key(&email_key(first)));
        let newest = email_key(&format!("{}@example.com", MAX_FAILURE_KEYS + 999));
        assert!(failures.emails.contains_key(&newest));
    }

    #[tokio::test]
    async fn the_pruner_stops_when_the_limits_are_dropped() {
        tokio::time::pause();
        let limits = Arc::new(limits());
        let task = spawn_pruner(&limits);
        drop(limits);
        // Paused time moves on by itself while every task waits.
        tokio::time::timeout(PRUNE_INTERVAL * 3, task)
            .await
            .expect("the pruner ends")
            .unwrap();
    }
}
