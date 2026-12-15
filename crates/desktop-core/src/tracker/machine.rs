//! The session state machine (desktop.md § Session state machine, § Failure handling; ADR 0013).
//!
//! Pure and deterministic apart from session IDs: input is a clock reading and the set of games
//! seen in this poll, output is a list of [`Effect`]s. It never reads a clock or does I/O.
//!
//! Rules:
//!
//! - **Start.** On the first poll that sees a game, a session starts in memory: `started_at` is
//!   the wall clock now, and the start point is taken on the awake clock.
//! - **Persist.** Once the session has lasted `min_session` (on the awake clock, up to the last
//!   poll that saw it), [`Effect::Start`] is emitted with the original `started_at`. A session
//!   that ends earlier is dropped: no effect at all.
//! - **Heartbeat.** At most every `heartbeat_interval`, [`Effect::Heartbeat`] with
//!   `last_activity_at = started_at + awake time until last seen`.
//! - **End.** When a game has not been seen for `grace_period` (awake clock), [`Effect::End`] with
//!   `ended_at = started_at + awake time until last seen`. Several processes of one game are one
//!   session; several games are one session each.
//! - **Sleep.** If, since the previous poll, the boot clock moved more than the awake clock plus
//!   [`SUSPEND_THRESHOLD_MS`], the system slept: every running session ends at its last-seen
//!   point (before the gap), and a game still running after resume starts a new session. A late
//!   poll on a busy system moves both clocks equally and splits nothing.
//! - **Clock changes.** The wall clock is used only to stamp a start. Every duration comes from
//!   the awake clock, so a wall-clock jump cannot change a duration or make it negative.

use std::collections::{BTreeMap, HashSet};

use crate::ids::{GameId, SessionId};
use crate::model::Timestamp;

use super::clock::ClockReading;

/// The boot clock must move this much more than the awake clock between two polls for the
/// tracker to decide that the system slept.
pub const SUSPEND_THRESHOLD_MS: i64 = 5_000;

/// The timing rules of the state machine, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MachineConfig {
    pub heartbeat_interval_ms: i64,
    pub grace_period_ms: i64,
    pub min_session_ms: i64,
}

/// A session reached the minimum length: insert the row and announce it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionStart {
    pub session_id: SessionId,
    pub game_id: GameId,
    pub started_at: Timestamp,
    /// `started_at` plus the awake time until the poll that made the session reach the minimum.
    pub last_activity_at: Timestamp,
}

/// A persisted session is still running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionHeartbeat {
    pub session_id: SessionId,
    pub game_id: GameId,
    pub last_activity_at: Timestamp,
}

/// A persisted session ended. `ended_at` is also its last activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionEnd {
    pub session_id: SessionId,
    pub game_id: GameId,
    pub started_at: Timestamp,
    pub ended_at: Timestamp,
}

/// What the state machine asks the outside world to do, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Start(SessionStart),
    Heartbeat(SessionHeartbeat),
    End(SessionEnd),
}

impl Effect {
    #[must_use]
    pub fn session_id(&self) -> SessionId {
        match self {
            Self::Start(s) => s.session_id,
            Self::Heartbeat(h) => h.session_id,
            Self::End(e) => e.session_id,
        }
    }

    #[must_use]
    pub fn game_id(&self) -> GameId {
        match self {
            Self::Start(s) => s.game_id,
            Self::Heartbeat(h) => h.game_id,
            Self::End(e) => e.game_id,
        }
    }
}

/// A running session, seen from outside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunningSession {
    pub session_id: SessionId,
    pub game_id: GameId,
    pub started_at: Timestamp,
    /// Whether [`Effect::Start`] was emitted.
    pub persisted: bool,
}

#[derive(Debug, Clone)]
struct Running {
    session_id: SessionId,
    started_at: Timestamp,
    /// Awake clock when first seen.
    start_awake: i64,
    /// Awake clock when last seen.
    last_seen: i64,
    persisted: bool,
    /// Awake clock of the last written activity (Start or Heartbeat).
    last_written: i64,
}

impl Running {
    /// Awake time from the first to the last sighting. Never negative.
    fn elapsed(&self) -> i64 {
        (self.last_seen - self.start_awake).max(0)
    }

    /// The wall time of the last sighting, as `started_at` plus awake time.
    fn last_seen_at(&self) -> Timestamp {
        self.started_at.saturating_add(self.elapsed())
    }
}

/// The per-game session state machine.
#[derive(Debug)]
pub struct SessionMachine {
    config: MachineConfig,
    /// Ordered by game, so effects come out in a deterministic order.
    running: BTreeMap<GameId, Running>,
    previous: Option<ClockReading>,
}

impl SessionMachine {
    #[must_use]
    pub fn new(config: MachineConfig) -> Self {
        Self {
            config,
            running: BTreeMap::new(),
            previous: None,
        }
    }

    #[must_use]
    pub fn config(&self) -> MachineConfig {
        self.config
    }

    /// Changes the timing rules. They apply from the next poll, to running sessions too: a
    /// session not yet persisted is persisted once it reaches the new minimum.
    pub fn set_config(&mut self, config: MachineConfig) {
        self.config = config;
    }

    /// The sessions in memory now.
    pub fn running(&self) -> impl Iterator<Item = RunningSession> + '_ {
        self.running.iter().map(|(game_id, r)| RunningSession {
            session_id: r.session_id,
            game_id: *game_id,
            started_at: r.started_at,
            persisted: r.persisted,
        })
    }

    /// One poll: `now` was read right after the snapshot in which `seen` games were running.
    pub fn poll(&mut self, now: ClockReading, seen: &HashSet<GameId>) -> Vec<Effect> {
        let mut effects = Vec::new();

        if let Some(previous) = self.previous {
            let boot = now.boot - previous.boot;
            let awake = now.awake - previous.awake;
            if boot - awake > SUSPEND_THRESHOLD_MS {
                tracing::info!(
                    asleep_ms = boot - awake,
                    sessions = self.running.len(),
                    "the system slept; ending running sessions at their last sighting"
                );
                self.end_where(|_| true, &mut effects);
            }
        }
        self.previous = Some(now);

        // Seen games: refresh or start.
        for game in seen {
            self.running
                .entry(*game)
                .and_modify(|r| r.last_seen = now.awake.max(r.last_seen))
                .or_insert_with(|| {
                    let session_id = SessionId::generate();
                    tracing::debug!(%game, %session_id, "session started in memory");
                    Running {
                        session_id,
                        started_at: now.wall,
                        start_awake: now.awake,
                        last_seen: now.awake,
                        persisted: false,
                        last_written: now.awake,
                    }
                });
        }

        // Games not seen for the grace period end.
        let grace = self.config.grace_period_ms;
        self.end_where(
            |(game, r)| !seen.contains(game) && now.awake - r.last_seen >= grace,
            &mut effects,
        );

        // Persist and heartbeat the games seen now.
        let config = self.config;
        for (game_id, r) in &mut self.running {
            if !seen.contains(game_id) {
                continue;
            }
            if !r.persisted {
                if r.elapsed() >= config.min_session_ms {
                    r.persisted = true;
                    r.last_written = r.last_seen;
                    effects.push(Effect::Start(SessionStart {
                        session_id: r.session_id,
                        game_id: *game_id,
                        started_at: r.started_at,
                        last_activity_at: r.last_seen_at(),
                    }));
                }
            } else if r.last_seen - r.last_written >= config.heartbeat_interval_ms {
                r.last_written = r.last_seen;
                effects.push(Effect::Heartbeat(SessionHeartbeat {
                    session_id: r.session_id,
                    game_id: *game_id,
                    last_activity_at: r.last_seen_at(),
                }));
            }
        }

        effects
    }

    /// Ends the sessions of games that are not in `games` (their matchers were removed, for
    /// example because the game was deleted), at their last sighting.
    pub fn retain_games(&mut self, games: &HashSet<GameId>) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.end_where(|(game, _)| !games.contains(game), &mut effects);
        effects
    }

    /// Ends every running session at its last sighting (the tracker stops).
    pub fn shutdown(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.end_where(|_| true, &mut effects);
        effects
    }

    fn end_where(
        &mut self,
        mut predicate: impl FnMut((&GameId, &Running)) -> bool,
        effects: &mut Vec<Effect>,
    ) {
        let ending: Vec<GameId> = self
            .running
            .iter()
            .filter(|(game, r)| predicate((game, r)))
            .map(|(game, _)| *game)
            .collect();
        for game_id in ending {
            if let Some(r) = self.running.remove(&game_id) {
                self.finish(game_id, &r, effects);
            }
        }
    }

    fn finish(&self, game_id: GameId, r: &Running, effects: &mut Vec<Effect>) {
        let ended_at = r.last_seen_at();
        if !r.persisted {
            // Without a config change in between, an unpersisted session is shorter than the
            // minimum here. If the minimum was lowered since, it is a real session: write it.
            if r.elapsed() < self.config.min_session_ms {
                tracing::debug!(%game_id, session_id = %r.session_id, elapsed_ms = r.elapsed(),
                    "session shorter than the minimum; dropped");
                return;
            }
            effects.push(Effect::Start(SessionStart {
                session_id: r.session_id,
                game_id,
                started_at: r.started_at,
                last_activity_at: ended_at,
            }));
        }
        effects.push(Effect::End(SessionEnd {
            session_id: r.session_id,
            game_id,
            started_at: r.started_at,
            ended_at,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WALL: Timestamp = 1_750_000_000_000;

    fn config() -> MachineConfig {
        MachineConfig {
            heartbeat_interval_ms: 30_000,
            grace_period_ms: 4_000,
            min_session_ms: 10_000,
        }
    }

    /// Drives the machine with a 2 s poll and keeps its own clocks.
    struct Script {
        machine: SessionMachine,
        now: ClockReading,
        effects: Vec<Effect>,
    }

    impl Script {
        fn new() -> Self {
            Self {
                machine: SessionMachine::new(config()),
                now: ClockReading {
                    wall: WALL,
                    awake: 1_000_000,
                    boot: 2_000_000,
                },
                effects: Vec::new(),
            }
        }

        fn poll(&mut self, seen: &[GameId]) {
            let seen: HashSet<GameId> = seen.iter().copied().collect();
            let fx = self.machine.poll(self.now, &seen);
            self.effects.extend(fx);
        }

        /// Awake time passes, then a poll.
        fn step(&mut self, ms: i64, seen: &[GameId]) {
            self.now.wall += ms;
            self.now.awake += ms;
            self.now.boot += ms;
            self.poll(seen);
        }
    }

    fn ends(effects: &[Effect]) -> Vec<SessionEnd> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::End(e) => Some(*e),
                _ => None,
            })
            .collect()
    }

    fn starts(effects: &[Effect]) -> Vec<SessionStart> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Start(s) => Some(*s),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn suspend_threshold_is_more_than_five_seconds() {
        let g = GameId::generate();
        let mut s = Script::new();
        s.poll(&[g]);
        for _ in 0..10 {
            s.step(2_000, &[g]);
        }
        // Exactly 5 s more on the boot clock: not a sleep.
        s.now.boot += SUSPEND_THRESHOLD_MS;
        s.step(2_000, &[g]);
        assert!(ends(&s.effects).is_empty());
        // 5 s + 1 ms: a sleep.
        s.now.boot += SUSPEND_THRESHOLD_MS + 1;
        s.now.wall += SUSPEND_THRESHOLD_MS + 1;
        s.step(2_000, &[g]);
        let e = ends(&s.effects);
        assert_eq!(e.len(), 1);
        // Ended at the previous poll: 11 polls of 2 s after the start.
        assert_eq!(e[0].ended_at - e[0].started_at, 22_000);
        // A new session started after resume.
        assert_eq!(s.machine.running().count(), 1);
        let new = s.machine.running().next().map(|r| r.session_id);
        assert_ne!(new, Some(e[0].session_id));
    }

    #[test]
    fn a_session_ended_after_lowering_the_minimum_is_written() {
        let g = GameId::generate();
        let mut s = Script::new();
        s.machine.set_config(MachineConfig {
            min_session_ms: 60_000,
            ..config()
        });
        s.poll(&[g]);
        for _ in 0..10 {
            s.step(2_000, &[g]);
        }
        assert!(s.effects.is_empty());
        // Lowered while the game runs; the game ends before the next poll that sees it.
        s.machine.set_config(config());
        s.step(2_000, &[]);
        s.step(2_000, &[]);
        let st = starts(&s.effects);
        let en = ends(&s.effects);
        assert_eq!(st.len(), 1);
        assert_eq!(en.len(), 1);
        assert_eq!(en[0].ended_at - en[0].started_at, 20_000);
        assert_eq!(st[0].last_activity_at, en[0].ended_at);
    }

    #[test]
    fn durations_never_depend_on_the_wall_clock() {
        let g = GameId::generate();
        let mut s = Script::new();
        s.poll(&[g]);
        s.step(2_000, &[g]);
        s.now.wall -= 3_600_000;
        s.step(2_000, &[g]);
        s.now.wall += 7_200_000;
        for _ in 0..10 {
            s.step(2_000, &[g]);
        }
        s.now.wall -= 10 * 86_400_000;
        let fx = s.machine.shutdown();
        let e = ends(&fx);
        assert_eq!(e[0].started_at, WALL);
        assert_eq!(e[0].ended_at, WALL + 24_000);
    }

    #[test]
    fn effects_come_out_in_game_order() {
        let mut games: Vec<GameId> = (0..5).map(|_| GameId::generate()).collect();
        let mut s = Script::new();
        s.poll(&games);
        for _ in 0..5 {
            s.step(2_000, &games);
        }
        games.sort();
        let order: Vec<GameId> = s.effects.iter().map(Effect::game_id).collect();
        assert_eq!(order, games);
    }
}
