//! The tracker task: polls, matches, runs the state machine and applies the effects.

use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, Interval, MissedTickBehavior};

use crate::ids::GameId;

use super::clock::Clocks;
use super::index::{CaseRule, Matcher, MatcherIndex};
use super::machine::{
    Effect, MachineConfig, SessionEnd, SessionHeartbeat, SessionMachine, SessionStart,
};
use super::source::{ProcessSource, SourceError};
use super::unwritten::{self, UnwrittenSessions};

/// The smallest poll interval the tracker accepts. A zero interval would make tokio panic.
pub const MIN_POLL_INTERVAL_MS: u64 = 100;

/// The tracker's settings (`tracking.*`), as plain values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackerConfig {
    pub poll_interval_ms: u64,
    pub heartbeat_interval_s: u64,
    pub grace_period_ms: u64,
    pub min_session_s: u64,
}

impl Default for TrackerConfig {
    /// The defaults of desktop.md: poll 2 s, heartbeat 30 s, grace 2 polls, minimum 10 s.
    fn default() -> Self {
        Self {
            poll_interval_ms: 2_000,
            heartbeat_interval_s: 30,
            grace_period_ms: 4_000,
            min_session_s: 10,
        }
    }
}

impl TrackerConfig {
    fn poll_interval(&self) -> Duration {
        Duration::from_millis(self.poll_interval_ms.max(MIN_POLL_INTERVAL_MS))
    }

    fn machine(&self) -> MachineConfig {
        let ms = |v: u64| i64::try_from(v).unwrap_or(i64::MAX);
        MachineConfig {
            heartbeat_interval_ms: ms(self.heartbeat_interval_s.saturating_mul(1000)),
            grace_period_ms: ms(self.grace_period_ms),
            min_session_ms: ms(self.min_session_s.saturating_mul(1000)),
        }
    }
}

/// The error a [`SessionSink`] returns.
pub type SinkError = Box<dyn std::error::Error + Send + Sync>;

/// Where the tracker's effects go: the session store and the event bus, glued by the core.
///
/// The calls come one at a time, in order, from the tracker task. An error is logged and never
/// stops the tracker. The retry rule:
///
/// - The failed effect stays queued and is tried again on every later poll (also polls whose
///   snapshot failed), and once more at shutdown. Its values do not change: a retried `start`
///   carries the original `started_at` and `last_activity_at`.
/// - Later effects of the same game wait behind it, so `end` never comes before `start`,
///   `heartbeat` never before `start`, and the `start` of a game's next session never before the
///   `end` of its previous one (the store allows one running session per game, and would refuse
///   the new `start` as a conflict). Other games are not held up.
/// - A newer heartbeat replaces a queued one; an `end` drops the queued heartbeats of its session.
///   The queue therefore holds at most three effects per session however long the sink fails.
/// - What is still queued after the attempt at shutdown is logged as lost. A session whose
///   `start` was applied is then closed by crash recovery at its last heartbeat.
///
/// So each call must be safe to repeat for its session ID (for example `INSERT ... ON CONFLICT
/// DO NOTHING` for `start`), because an error may be reported after the write took effect.
pub trait SessionSink: Send + Sync + 'static {
    /// Insert the session row (`ended_at = NULL`) and emit `session-started`.
    fn start(&self, start: SessionStart) -> impl Future<Output = Result<(), SinkError>> + Send;
    /// Write `last_activity_at`.
    fn heartbeat(
        &self,
        heartbeat: SessionHeartbeat,
    ) -> impl Future<Output = Result<(), SinkError>> + Send;
    /// Set `ended_at` (also the last activity) and emit `session-ended`.
    fn end(&self, end: SessionEnd) -> impl Future<Output = Result<(), SinkError>> + Send;
}

/// Effects not yet applied, in order. Implements the retry rule of [`SessionSink`].
#[derive(Debug, Default)]
struct Outbox {
    queue: VecDeque<Pending>,
}

#[derive(Debug)]
struct Pending {
    effect: Effect,
    failures: u32,
}

impl Outbox {
    fn push(&mut self, effect: Effect) {
        match effect {
            Effect::Heartbeat(h) => {
                if let Some(queued) = self.queue.iter_mut().find(
                    |p| matches!(p.effect, Effect::Heartbeat(q) if q.session_id == h.session_id),
                ) {
                    queued.effect = effect;
                    return;
                }
            }
            Effect::End(e) => self.queue.retain(
                |p| !matches!(p.effect, Effect::Heartbeat(q) if q.session_id == e.session_id),
            ),
            Effect::Start(_) => {}
        }
        self.queue.push_back(Pending {
            effect,
            failures: 0,
        });
    }

    fn extend(&mut self, effects: impl IntoIterator<Item = Effect>) {
        for effect in effects {
            self.push(effect);
        }
    }

    fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// The sessions that still have an effect queued.
    fn pending_sessions(&self) -> impl Iterator<Item = crate::ids::SessionId> + Clone + '_ {
        self.queue.iter().map(|p| p.effect.session_id())
    }

    /// Applies every queued effect it can, in order. A failed effect blocks the later effects of
    /// its game until a later flush applies it.
    async fn flush<K: SessionSink>(&mut self, sink: &K) {
        let mut blocked: HashSet<GameId> = HashSet::new();
        let mut kept = VecDeque::new();
        while let Some(mut pending) = self.queue.pop_front() {
            let game_id = pending.effect.game_id();
            if blocked.contains(&game_id) {
                kept.push_back(pending);
                continue;
            }
            let result = match pending.effect {
                Effect::Start(s) => sink.start(s).await,
                Effect::Heartbeat(h) => sink.heartbeat(h).await,
                Effect::End(e) => sink.end(e).await,
            };
            match result {
                Ok(()) => {
                    if pending.failures > 0 {
                        tracing::info!(effect = ?pending.effect, failures = pending.failures,
                            "session effect applied after retrying");
                    }
                }
                Err(error) => {
                    pending.failures += 1;
                    if pending.failures == 1 {
                        tracing::warn!(effect = ?pending.effect, %error,
                            "cannot apply session effect; retrying on the next poll");
                    } else {
                        tracing::debug!(effect = ?pending.effect, %error,
                            failures = pending.failures, "session effect still failing");
                    }
                    blocked.insert(game_id);
                    kept.push_back(pending);
                }
            }
        }
        self.queue = kept;
    }
}

struct Runner<P, C, K> {
    source: Arc<Mutex<P>>,
    clocks: C,
    sink: K,
    config: TrackerConfig,
    index: Arc<MatcherIndex>,
    machine: SessionMachine,
    outbox: Outbox,
    /// The sessions the database does not fully hold yet, shared with the core.
    unwritten: UnwrittenSessions,
    source_failures: u32,
    /// Counts the finished polls, for [`TrackerHandle::polls`].
    polls: watch::Sender<u64>,
}

fn interval_starting_at(start: Instant, period: Duration) -> Interval {
    let mut interval = tokio::time::interval_at(start, period);
    // After a stall, poll once and then keep the period: no burst of catch-up polls.
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    interval
}

impl<P, C, K> Runner<P, C, K>
where
    P: ProcessSource,
    C: Clocks,
    K: SessionSink,
{
    async fn run(
        mut self,
        mut stop: oneshot::Receiver<()>,
        mut config_rx: watch::Receiver<TrackerConfig>,
        mut matchers_rx: watch::Receiver<Arc<[Matcher]>>,
    ) {
        let mut interval = interval_starting_at(Instant::now(), self.config.poll_interval());
        loop {
            tokio::select! {
                biased;
                // A dropped handle stops the tracker too.
                _ = &mut stop => break,
                changed = config_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let config = *config_rx.borrow_and_update();
                    if config.poll_interval() != self.config.poll_interval() {
                        let period = config.poll_interval();
                        interval = interval_starting_at(Instant::now() + period, period);
                    }
                    tracing::debug!(?config, "tracker config changed");
                    self.config = config;
                    self.machine.set_config(config.machine());
                }
                changed = matchers_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let matchers = Arc::clone(&matchers_rx.borrow_and_update());
                    self.set_matchers(&matchers).await;
                }
                _ = interval.tick() => self.poll().await,
            }
        }
        self.shutdown().await;
    }

    async fn set_matchers(&mut self, matchers: &[Matcher]) {
        let index = MatcherIndex::new(matchers, self.index.case_rule());
        tracing::debug!(
            matchers = matchers.len(),
            games = index.games().len(),
            cmdline = index.needs_cmdline(),
            paths = index.needs_paths(),
            "tracker matchers changed"
        );
        let effects = {
            let mut list = self.unwritten.lock();
            let effects = self.machine.retain_games(index.games());
            unwritten::record_step(&mut list, &self.machine, &effects);
            effects
        };
        self.index = Arc::new(index);
        if !effects.is_empty() {
            self.outbox.extend(effects);
            self.flush().await;
        }
    }

    /// Applies the queued effects, then takes the sessions whose end is written off the
    /// unwritten list.
    async fn flush(&mut self) {
        self.outbox.flush(&self.sink).await;
        let mut list = self.unwritten.lock();
        unwritten::prune_written(&mut list, self.outbox.pending_sessions());
    }

    /// The games running now, or `None` when the snapshot failed.
    async fn seen_games(&mut self) -> Option<HashSet<GameId>> {
        if self.index.is_empty() {
            return Some(HashSet::new());
        }
        let source = Arc::clone(&self.source);
        let index = Arc::clone(&self.index);
        let result = tokio::task::spawn_blocking(move || {
            let mut source = source.lock().unwrap_or_else(PoisonError::into_inner);
            let processes = source.snapshot(index.needs())?;
            Ok::<_, SourceError>(index.match_all(&processes))
        })
        .await;
        let error = match result {
            Ok(Ok(seen)) => {
                if self.source_failures > 0 {
                    tracing::info!(
                        failures = self.source_failures,
                        "process snapshots work again"
                    );
                    self.source_failures = 0;
                }
                return Some(seen);
            }
            Ok(Err(error)) => error.to_string(),
            Err(join_error) => format!("the snapshot task failed: {join_error}"),
        };
        self.source_failures += 1;
        if self.source_failures == 1 {
            tracing::warn!(%error, "cannot take a process snapshot; skipping this poll");
        } else {
            tracing::debug!(%error, failures = self.source_failures, "process snapshot still failing");
        }
        None
    }

    async fn poll(&mut self) {
        // A failed snapshot skips the state machine: not seeing anything must not end sessions.
        // If a game exits meanwhile, the next good poll ends it at its last sighting.
        if let Some(seen) = self.seen_games().await {
            // One critical section: the clock reading, the step and the list update (ADR 0025).
            // A manual session that reads its `now` before it cannot overlap a session started
            // here, and one that reads it after finds the session in the list.
            let effects = {
                let mut list = self.unwritten.lock();
                let now = self.clocks.read();
                let effects = self.machine.poll(now, &seen);
                unwritten::record_step(&mut list, &self.machine, &effects);
                effects
            };
            self.outbox.extend(effects);
        }
        if !self.outbox.is_empty() {
            self.flush().await;
        }
        self.polls.send_modify(|n| *n += 1);
    }

    async fn shutdown(mut self) {
        let effects = {
            let mut list = self.unwritten.lock();
            let effects = self.machine.shutdown();
            unwritten::record_step(&mut list, &self.machine, &effects);
            effects
        };
        self.outbox.extend(effects);
        self.flush().await;
        for pending in &self.outbox.queue {
            tracing::error!(effect = ?pending.effect,
                "session effect lost at shutdown; crash recovery closes the session at its last heartbeat");
        }
    }
}

/// Controls a running tracker.
#[derive(Debug)]
pub struct TrackerHandle {
    config: watch::Sender<TrackerConfig>,
    matchers: watch::Sender<Arc<[Matcher]>>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
    polls: watch::Receiver<u64>,
}

impl TrackerHandle {
    /// The number of polls finished so far: snapshot, state machine, and the attempt to write
    /// the effects. Tests wait on it to know that the tracker is done with a poll.
    #[must_use]
    pub fn polls(&self) -> watch::Receiver<u64> {
        self.polls.clone()
    }

    /// Applies new settings from the next poll on. A new poll interval restarts the timer.
    pub fn set_config(&self, config: TrackerConfig) {
        self.config.send_replace(config);
    }

    /// Replaces the matcher list (on `games-changed`). Sessions of games that no longer have a
    /// matcher end at once, at their last sighting.
    pub fn set_matchers(&self, matchers: Vec<Matcher>) {
        self.matchers.send_replace(matchers.into());
    }

    /// Stops the tracker. Returns once every running session was ended and the final effects
    /// were applied (or failed, and were logged). Dropping the handle also stops the tracker,
    /// without waiting.
    pub async fn stop(self) {
        let _ = self.stop.send(());
        if let Err(error) = self.task.await {
            tracing::error!(%error, "the tracker task failed");
        }
    }
}

/// Starts the tracker on the current tokio runtime.
///
/// It polls every `config.poll_interval_ms` (the first poll is immediate; a late tick is not
/// followed by a burst), takes the snapshot on the blocking pool, matches it through the index
/// built from `matchers` (with the platform's case rule), runs the [`SessionMachine`] and applies
/// its effects through `sink`. A sink error is logged and the effect retried on later polls (see
/// [`SessionSink`]); a snapshot error skips the poll.
///
/// It publishes its sessions that the database does not fully hold yet in `unwritten` (see
/// [`UnwrittenSessions`] for the lock protocol).
pub fn spawn<P, C, K>(
    source: P,
    clocks: C,
    sink: K,
    config: TrackerConfig,
    matchers: Vec<Matcher>,
    unwritten: UnwrittenSessions,
) -> TrackerHandle
where
    P: ProcessSource,
    C: Clocks,
    K: SessionSink,
{
    let index = MatcherIndex::new(&matchers, CaseRule::native());
    let (config_tx, config_rx) = watch::channel(config);
    let (matchers_tx, matchers_rx) = watch::channel::<Arc<[Matcher]>>(matchers.into());
    let (stop_tx, stop_rx) = oneshot::channel();
    let (polls_tx, polls_rx) = watch::channel(0);
    let runner = Runner {
        source: Arc::new(Mutex::new(source)),
        clocks,
        sink,
        config,
        index: Arc::new(index),
        machine: SessionMachine::new(config.machine()),
        outbox: Outbox::default(),
        unwritten,
        source_failures: 0,
        polls: polls_tx,
    };
    let task = tokio::spawn(runner.run(stop_rx, config_rx, matchers_rx));
    TrackerHandle {
        config: config_tx,
        matchers: matchers_tx,
        stop: stop_tx,
        task,
        polls: polls_rx,
    }
}
