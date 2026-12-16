//! Scripted-process tests of the whole tracker: [`FakeSource`], [`FakeClocks`] following tokio's
//! paused clock, the real runner, and a recording sink.
//!
//! Timeline convention: the tracker polls at t = 0, 2000, 4000, … ms (tokio time). Tests change
//! the process list and the clocks at odd thousands (between polls), so every change is seen by
//! exactly the next poll. With the default config: minimum 10 s, heartbeat 30 s, grace 4 s.

use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use super::*;
use crate::ids::{GameId, SessionId};
use crate::model::{MatcherKind, Timestamp};

const W: Timestamp = 1_750_000_000_000;
const HOUR: i64 = 3_600_000;

#[derive(Debug, Default)]
struct SinkState {
    applied: Vec<Effect>,
    attempts: Vec<Effect>,
    fail_starts: usize,
    fail_heartbeats: usize,
    fail_ends: usize,
    fail_all: bool,
}

/// Records applied effects; can be told to fail.
#[derive(Debug, Clone, Default)]
struct RecordingSink {
    state: Arc<Mutex<SinkState>>,
}

impl RecordingSink {
    fn with<R>(&self, f: impl FnOnce(&mut SinkState) -> R) -> R {
        f(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn apply(&self, effect: Effect) -> Result<(), SinkError> {
        self.with(|s| {
            s.attempts.push(effect);
            let counter = match effect {
                Effect::Start(_) => &mut s.fail_starts,
                Effect::Heartbeat(_) => &mut s.fail_heartbeats,
                Effect::End(_) => &mut s.fail_ends,
            };
            if s.fail_all {
                return Err("database is locked".into());
            }
            if *counter > 0 {
                *counter -= 1;
                return Err("database is locked".into());
            }
            s.applied.push(effect);
            Ok(())
        })
    }

    fn applied(&self) -> Vec<Effect> {
        self.with(|s| s.applied.clone())
    }
}

impl SessionSink for RecordingSink {
    fn start(&self, start: SessionStart) -> impl Future<Output = Result<(), SinkError>> + Send {
        std::future::ready(self.apply(Effect::Start(start)))
    }

    fn heartbeat(
        &self,
        heartbeat: SessionHeartbeat,
    ) -> impl Future<Output = Result<(), SinkError>> + Send {
        std::future::ready(self.apply(Effect::Heartbeat(heartbeat)))
    }

    fn end(&self, end: SessionEnd) -> impl Future<Output = Result<(), SinkError>> + Send {
        std::future::ready(self.apply(Effect::End(end)))
    }
}

struct Harness {
    src: FakeSource,
    clocks: FakeClocks,
    sink: RecordingSink,
    unwritten: UnwrittenSessions,
    handle: Option<TrackerHandle>,
    t0: Instant,
}

impl Harness {
    fn start(matchers: Vec<Matcher>) -> Self {
        Self::start_with(TrackerConfig::default(), matchers, Vec::new())
    }

    fn start_with(config: TrackerConfig, matchers: Vec<Matcher>, procs: Vec<ProcessInfo>) -> Self {
        let src = FakeSource::new();
        src.set(procs);
        let clocks = FakeClocks::following_tokio(W);
        let sink = RecordingSink::default();
        let t0 = Instant::now();
        let unwritten = UnwrittenSessions::default();
        let handle = spawn(
            src.clone(),
            clocks.clone(),
            sink.clone(),
            config,
            matchers,
            unwritten.clone(),
        );
        Self {
            src,
            clocks,
            sink,
            unwritten,
            handle: Some(handle),
            t0,
        }
    }

    /// Lets the tracker run until `ms` after the start.
    async fn at(&self, ms: u64) {
        tokio::time::sleep_until(self.t0 + Duration::from_millis(ms)).await;
    }

    fn handle(&self) -> &TrackerHandle {
        match &self.handle {
            Some(h) => h,
            None => panic!("the tracker was stopped"),
        }
    }

    async fn stop(&mut self) {
        if let Some(h) = self.handle.take() {
            h.stop().await;
        }
    }

    fn effects(&self) -> Vec<Effect> {
        self.sink.applied()
    }
}

fn exe_name(game: GameId, value: &str) -> Matcher {
    Matcher {
        game_id: game,
        kind: MatcherKind::ExeName,
        value: value.into(),
    }
}

fn cmdline(game: GameId, value: &str) -> Matcher {
    Matcher {
        game_id: game,
        kind: MatcherKind::CmdlineContains,
        value: value.into(),
    }
}

fn exe(pid: u32, path: &str) -> ProcessInfo {
    ProcessInfo::new(pid, 1_000 + u64::from(pid)).with_exe(path)
}

fn start(effect: &Effect) -> SessionStart {
    match effect {
        Effect::Start(s) => *s,
        other => panic!("expected a Start, got {other:?}"),
    }
}

fn heartbeat(effect: &Effect) -> SessionHeartbeat {
    match effect {
        Effect::Heartbeat(h) => *h,
        other => panic!("expected a Heartbeat, got {other:?}"),
    }
}

fn end(effect: &Effect) -> SessionEnd {
    match effect {
        Effect::End(e) => *e,
        other => panic!("expected an End, got {other:?}"),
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

#[tokio::test(start_paused = true)]
async fn start_heartbeats_end_and_duration() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(10, "/opt/game/game")],
    );
    h.at(9_000).await;
    assert!(h.effects().is_empty(), "not written before the minimum");
    // Last seen at 80 000; not seen at 82 000 (2 s) and 84 000 (4 s = grace): ends.
    h.at(81_000).await;
    h.src.kill(10);
    h.at(83_000).await;
    assert!(
        ends(&h.effects()).is_empty(),
        "still within the grace period"
    );
    h.at(85_000).await;

    let fx = h.effects();
    assert_eq!(fx.len(), 4, "{fx:#?}");
    let s = start(&fx[0]);
    assert_eq!(s.game_id, g);
    assert_eq!(s.started_at, W);
    assert_eq!(s.last_activity_at, W + 10_000);
    assert_eq!(heartbeat(&fx[1]).last_activity_at, W + 40_000);
    assert_eq!(heartbeat(&fx[2]).last_activity_at, W + 70_000);
    let e = end(&fx[3]);
    assert_eq!(e.session_id, s.session_id);
    assert_eq!(e.started_at, W);
    assert_eq!(e.ended_at, W + 80_000);
    assert!(fx.iter().all(|f| f.session_id() == s.session_id));
}

#[tokio::test(start_paused = true)]
async fn a_session_shorter_than_the_minimum_leaves_no_trace() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(10, "/opt/game/game")],
    );
    // Seen at 0..8 000: 8 s.
    h.at(9_000).await;
    h.src.clear();
    h.at(60_000).await;
    assert!(h.effects().is_empty());
    assert!(h.sink.with(|s| s.attempts.is_empty()));
}

#[tokio::test(start_paused = true)]
async fn a_session_of_exactly_the_minimum_is_kept() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(10, "/opt/game/game")],
    );
    h.at(11_000).await;
    h.src.clear();
    h.at(20_000).await;
    let fx = h.effects();
    assert_eq!(fx.len(), 2);
    assert_eq!(start(&fx[0]).last_activity_at, W + 10_000);
    assert_eq!(end(&fx[1]).ended_at, W + 10_000);
}

#[tokio::test(start_paused = true)]
async fn a_late_persist_keeps_the_original_start() {
    let g = GameId::generate();
    let h = Harness::start(vec![exe_name(g, "game")]);
    h.at(5_000).await;
    h.src.add(exe(10, "/opt/game/game")); // first seen at 6 000
    h.at(15_000).await;
    assert!(h.effects().is_empty());
    h.at(17_000).await;
    let fx = h.effects();
    assert_eq!(fx.len(), 1);
    let s = start(&fx[0]);
    assert_eq!(s.started_at, W + 6_000);
    assert_eq!(s.last_activity_at, W + 16_000);
}

#[tokio::test(start_paused = true)]
async fn heartbeat_cadence_follows_the_interval_rounded_up_to_a_poll() {
    let g = GameId::generate();
    let config = TrackerConfig {
        heartbeat_interval_s: 7,
        ..TrackerConfig::default()
    };
    let h = Harness::start_with(config, vec![exe_name(g, "game")], vec![exe(1, "/g/game")]);
    h.at(45_000).await;
    let beats: Vec<Timestamp> = h
        .effects()
        .iter()
        .filter_map(|e| match e {
            Effect::Heartbeat(b) => Some(b.last_activity_at - W),
            _ => None,
        })
        .collect();
    // Persisted at 10 000; then every 8 000 (the first poll at least 7 s later).
    assert_eq!(beats, vec![18_000, 26_000, 34_000, 42_000]);
}

#[tokio::test(start_paused = true)]
async fn a_launcher_restarting_the_game_within_grace_keeps_one_session() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.at(21_000).await;
    h.src.kill(1); // last seen 20 000; 22 000 misses it
    h.at(23_000).await;
    h.src.add(exe(2, "/g/game")); // a new process, seen at 24 000
    h.at(31_000).await;
    h.src.clear(); // last seen 30 000
    h.at(40_000).await;
    let fx = h.effects();
    assert_eq!(starts(&fx).len(), 1, "{fx:#?}");
    let e = ends(&fx);
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].ended_at - e[0].started_at, 30_000);
}

#[tokio::test(start_paused = true)]
async fn a_gap_longer_than_grace_makes_two_sessions() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.at(21_000).await;
    h.src.kill(1); // last seen 20 000; missed at 22 000 and 24 000: ends
    h.at(25_000).await;
    h.src.add(exe(2, "/g/game")); // seen at 26 000: a new session
    h.at(41_000).await;
    let fx = h.effects();
    let s = starts(&fx);
    let e = ends(&fx);
    assert_eq!(s.len(), 2, "{fx:#?}");
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].session_id, s[0].session_id);
    assert_eq!(e[0].ended_at, W + 20_000);
    assert_ne!(s[1].session_id, s[0].session_id);
    assert_eq!(s[1].started_at, W + 26_000);
}

#[tokio::test(start_paused = true)]
async fn several_processes_of_one_game_are_one_session() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game"), exe_name(g, "game-helper")],
        vec![
            exe(1, "/g/game"),
            exe(2, "/g/game-helper"),
            exe(3, "/g/game"),
        ],
    );
    h.at(15_000).await;
    h.src.kill(1);
    h.at(25_000).await;
    h.src.kill(3);
    h.at(31_000).await;
    h.src.kill(2); // last seen 30 000
    h.at(40_000).await;
    let fx = h.effects();
    assert_eq!(starts(&fx).len(), 1);
    let e = ends(&fx);
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].ended_at, W + 30_000);
}

#[tokio::test(start_paused = true)]
async fn several_games_at_once_each_get_a_session() {
    let a = GameId::generate();
    let b = GameId::generate();
    let mut h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(a, "a"), exe_name(b, "b")],
        vec![exe(1, "/g/a")],
    );
    h.at(5_000).await;
    h.src.add(exe(2, "/g/b")); // seen at 6 000
    h.at(21_000).await;
    h.src.kill(1); // a: last seen 20 000
    h.at(41_000).await;
    h.stop().await; // b: last seen 40 000
    let fx = h.effects();
    let s = starts(&fx);
    let e = ends(&fx);
    assert_eq!(s.len(), 2);
    assert_eq!(e.len(), 2);
    let ea = e.iter().find(|e| e.game_id == a).copied();
    let eb = e.iter().find(|e| e.game_id == b).copied();
    assert_eq!(
        ea.map(|e| (e.started_at, e.ended_at)),
        Some((W, W + 20_000))
    );
    assert_eq!(
        eb.map(|e| (e.started_at, e.ended_at)),
        Some((W + 6_000, W + 40_000))
    );
    assert_ne!(ea.map(|e| e.session_id), eb.map(|e| e.session_id));
}

#[tokio::test(start_paused = true)]
async fn sleep_ends_the_session_before_the_gap_and_resume_starts_a_new_one() {
    let g = GameId::generate();
    let mut h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.at(21_000).await;
    // One hour asleep between the polls at 20 000 and 22 000. The game is still running after.
    h.clocks.suspend(HOUR);
    h.at(23_000).await;
    let fx = h.effects();
    let e = ends(&fx);
    assert_eq!(e.len(), 1, "{fx:#?}");
    assert_eq!((e[0].started_at, e[0].ended_at), (W, W + 20_000));

    h.at(41_000).await;
    h.stop().await; // last seen 40 000
    let fx = h.effects();
    let s = starts(&fx);
    let e = ends(&fx);
    assert_eq!(s.len(), 2);
    assert_eq!(e.len(), 2);
    // The new session starts on the wall clock after resume, and counts only awake time.
    assert_eq!(s[1].started_at, W + 22_000 + HOUR);
    assert_eq!(e[1].session_id, s[1].session_id);
    assert_eq!(e[1].ended_at - e[1].started_at, 18_000);
    let total: i64 = e.iter().map(|e| e.ended_at - e.started_at).sum();
    assert_eq!(total, 38_000, "the hour asleep is not counted");
}

#[tokio::test(start_paused = true)]
async fn sleep_while_unpersisted_drops_the_short_part() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.at(5_000).await;
    h.clocks.suspend(HOUR); // 4 s before the sleep: dropped
    h.at(17_000).await; // resumed at 6 000: persisted at 16 000
    let fx = h.effects();
    assert_eq!(fx.len(), 1, "{fx:#?}");
    assert_eq!(start(&fx[0]).started_at, W + 6_000 + HOUR);
}

#[tokio::test(start_paused = true)]
async fn a_ten_second_stall_does_not_split_the_session() {
    let g = GameId::generate();
    let mut h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.at(21_000).await;
    // The poll after 20 000 comes 10 s late: every clock moves 10 s more (busy system).
    h.clocks.advance(10_000);
    h.at(41_000).await;
    h.stop().await;
    let fx = h.effects();
    assert_eq!(starts(&fx).len(), 1, "{fx:#?}");
    let e = ends(&fx);
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].ended_at - e[0].started_at, 50_000);
}

#[tokio::test(start_paused = true)]
async fn wall_clock_jumps_change_nothing() {
    let g = GameId::generate();
    let mut h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.at(15_000).await;
    h.clocks.jump_wall(-HOUR);
    h.at(25_000).await;
    h.clocks.jump_wall(HOUR);
    h.at(33_000).await;
    h.clocks.jump_wall(HOUR);
    h.at(41_000).await;
    h.stop().await;
    let fx = h.effects();
    assert_eq!(starts(&fx).len(), 1);
    assert_eq!(heartbeat(&fx[1]).last_activity_at, W + 40_000);
    let e = ends(&fx);
    assert_eq!((e[0].started_at, e[0].ended_at), (W, W + 40_000));
}

#[tokio::test(start_paused = true)]
async fn cmdline_is_requested_only_while_a_cmdline_matcher_exists() {
    let a = GameId::generate();
    let mc = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(a, "a")],
        vec![exe(1, "/usr/bin/java").with_cmdline("/usr/bin/java -jar /home/me/minecraft.jar")],
    );
    h.at(5_000).await;
    assert_eq!(h.src.cmdline_requests(), vec![false; 3]);

    h.handle()
        .set_matchers(vec![exe_name(a, "a"), cmdline(mc, "minecraft.jar")]);
    h.at(17_000).await; // seen at 6 000 .. 16 000: persisted at 16 000
    assert!(h.src.cmdline_requests()[3..].iter().all(|r| *r));
    let fx = h.effects();
    assert_eq!(fx.len(), 1);
    assert_eq!(start(&fx[0]).game_id, mc);
    assert_eq!(start(&fx[0]).started_at, W + 6_000);

    // Removing it ends the session at once, at its last sighting, and stops cmdline reads.
    h.handle().set_matchers(vec![exe_name(a, "a")]);
    h.at(19_000).await;
    let fx = h.effects();
    assert_eq!(end(&fx[1]).ended_at, W + 16_000);
    assert_eq!(h.src.cmdline_requests().last(), Some(&false));
}

#[tokio::test(start_paused = true)]
async fn no_matchers_means_no_snapshot() {
    let h = Harness::start(Vec::new());
    h.src.add(exe(1, "/g/game"));
    h.at(11_000).await;
    assert_eq!(h.src.snapshots_taken(), 0);
}

#[tokio::test(start_paused = true)]
async fn removing_a_matcher_ends_its_session_at_the_last_sighting() {
    let a = GameId::generate();
    let b = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(a, "a"), exe_name(b, "b")],
        vec![exe(1, "/g/a"), exe(2, "/g/b")],
    );
    h.at(5_000).await;
    // b is deleted before reaching the minimum: dropped silently.
    h.handle().set_matchers(vec![exe_name(a, "a")]);
    h.at(21_000).await;
    // a is deleted: ends now, at 20 000, not after a grace period.
    h.handle().set_matchers(Vec::new());
    h.at(21_500).await;
    let fx = h.effects();
    assert_eq!(fx.len(), 2, "{fx:#?}");
    assert_eq!(start(&fx[0]).game_id, a);
    assert_eq!(end(&fx[1]).ended_at, W + 20_000);
}

#[tokio::test(start_paused = true)]
async fn shutdown_ends_persisted_sessions_and_drops_short_ones() {
    let a = GameId::generate();
    let b = GameId::generate();
    let mut h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(a, "a"), exe_name(b, "b")],
        vec![exe(1, "/g/a")],
    );
    h.at(5_000).await;
    h.src.add(exe(2, "/g/b")); // seen at 6 000 .. 12 000: 6 s
    h.at(13_000).await;
    h.stop().await;
    // `stop` returned: the final effects are applied.
    let fx = h.effects();
    assert_eq!(fx.len(), 2, "{fx:#?}");
    assert_eq!(start(&fx[0]).game_id, a);
    let e = end(&fx[1]);
    assert_eq!((e.game_id, e.ended_at), (a, W + 12_000));
}

#[tokio::test(start_paused = true)]
async fn a_failed_start_is_retried_with_its_original_values() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.sink.with(|s| s.fail_starts = 2);
    h.at(11_000).await;
    assert!(h.effects().is_empty());
    h.at(15_000).await; // failed at 10 000 and 12 000, applied at 14 000
    let fx = h.effects();
    assert_eq!(fx.len(), 1);
    let s = start(&fx[0]);
    assert_eq!((s.started_at, s.last_activity_at), (W, W + 10_000));
    assert_eq!(h.sink.with(|s| s.attempts.len()), 3);
    // Heartbeats follow the persisted session as usual.
    h.at(41_000).await;
    assert_eq!(heartbeat(&h.effects()[1]).last_activity_at, W + 40_000);
}

#[tokio::test(start_paused = true)]
async fn an_end_waits_for_its_start_while_the_sink_fails() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.sink.with(|s| s.fail_all = true);
    h.at(21_000).await;
    h.src.clear(); // ends at 24 000, last seen 20 000
    h.at(31_000).await;
    assert!(h.effects().is_empty());
    // Only the Start was attempted: the End waits behind it.
    assert!(
        h.sink
            .with(|s| s.attempts.iter().all(|a| matches!(a, Effect::Start(_))))
    );
    h.sink.with(|s| s.fail_all = false);
    h.at(33_000).await;
    let fx = h.effects();
    assert_eq!(fx.len(), 2, "{fx:#?}");
    assert_eq!(start(&fx[0]).started_at, W);
    assert_eq!(end(&fx[1]).ended_at, W + 20_000);
}

#[tokio::test(start_paused = true)]
async fn a_failed_end_blocks_the_next_session_of_its_game_but_not_other_games() {
    let g = GameId::generate();
    let other = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game"), exe_name(other, "other")],
        vec![exe(1, "/g/game"), exe(2, "/o/other")],
    );
    // A's End is due at 24 000 and fails on every poll up to 40 000. B reaches the minimum at
    // 36 000, while it still fails.
    h.sink.with(|s| s.fail_ends = 9);
    h.at(21_000).await;
    h.src.kill(1); // A: last seen 20 000, ends at 24 000
    h.at(25_000).await;
    h.src.add(exe(3, "/g/game")); // B: first seen 26 000, persisted at 36 000
    h.at(41_000).await;
    let fx = h.effects();
    let a = starts(&fx)
        .into_iter()
        .find(|s| s.game_id == g)
        .expect("A started");
    // Only A's Start is applied for the game: B's Start waits behind A's End.
    assert_eq!(fx.iter().filter(|e| e.game_id() == g).count(), 1, "{fx:#?}");
    // The other game is not held up: its heartbeat of 40 000 went through.
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::Heartbeat(hb) if hb.game_id == other)),
        "{fx:#?}"
    );

    h.at(43_000).await; // A's End applied at 42 000, then B's Start
    let fx: Vec<Effect> = h
        .effects()
        .into_iter()
        .filter(|e| e.game_id() == g)
        .collect();
    assert_eq!(fx.len(), 3, "{fx:#?}");
    assert_eq!(start(&fx[0]).session_id, a.session_id);
    assert_eq!(
        (end(&fx[1]).session_id, end(&fx[1]).ended_at),
        (a.session_id, W + 20_000)
    );
    let b = start(&fx[2]);
    assert_ne!(b.session_id, a.session_id);
    assert_eq!(b.started_at, W + 26_000);
    // Never attempted out of order.
    let attempts: Vec<Effect> = h
        .sink
        .with(|s| s.attempts.clone())
        .into_iter()
        .filter(|e| e.game_id() == g)
        .collect();
    let first_b = attempts
        .iter()
        .position(|e| e.session_id() == b.session_id)
        .expect("B attempted");
    assert!(
        attempts[..first_b]
            .iter()
            .any(|e| matches!(e, Effect::End(end) if end.session_id == a.session_id)),
        "{attempts:#?}"
    );
    assert!(
        attempts[first_b..]
            .iter()
            .all(|e| e.session_id() == b.session_id),
        "{attempts:#?}"
    );
}

#[tokio::test(start_paused = true)]
async fn failed_heartbeats_and_ends_are_retried() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.sink.with(|s| {
        s.fail_heartbeats = 1;
        s.fail_ends = 1;
    });
    h.at(41_000).await; // the heartbeat of 40 000 failed
    assert_eq!(h.effects().len(), 1);
    h.at(43_000).await; // retried at 42 000 with its value
    assert_eq!(heartbeat(&h.effects()[1]).last_activity_at, W + 40_000);
    h.at(45_000).await;
    h.src.clear(); // last seen 44 000; ends at 48 000, fails, retried at 50 000
    h.at(49_000).await;
    assert_eq!(h.effects().len(), 2);
    h.at(51_000).await;
    assert_eq!(end(&h.effects()[2]).ended_at, W + 44_000);
}

#[tokio::test(start_paused = true)]
async fn a_failing_sink_does_not_stop_the_tracker_or_its_shutdown() {
    let g = GameId::generate();
    let mut h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.sink.with(|s| s.fail_all = true);
    h.at(31_000).await;
    h.stop().await;
    // Start was tried every poll from 10 000 to 30 000, then Start once more at shutdown.
    assert_eq!(h.sink.with(|s| s.attempts.len()), 12);
    assert!(h.effects().is_empty());
}

#[tokio::test(start_paused = true)]
async fn raising_the_minimum_at_runtime_delays_the_persist() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.at(5_000).await;
    h.handle().set_config(TrackerConfig {
        min_session_s: 30,
        ..TrackerConfig::default()
    });
    h.at(29_000).await;
    assert!(h.effects().is_empty());
    h.at(31_000).await;
    let fx = h.effects();
    assert_eq!(fx.len(), 1);
    assert_eq!(start(&fx[0]).started_at, W);
    assert_eq!(start(&fx[0]).last_activity_at, W + 30_000);
}

#[tokio::test(start_paused = true)]
async fn lowering_the_minimum_at_runtime_persists_a_running_session() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig {
            min_session_s: 60,
            ..TrackerConfig::default()
        },
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.at(21_000).await;
    assert!(h.effects().is_empty());
    h.handle().set_config(TrackerConfig::default());
    h.at(23_000).await;
    let fx = h.effects();
    assert_eq!(fx.len(), 1);
    assert_eq!(start(&fx[0]).started_at, W);
    assert_eq!(start(&fx[0]).last_activity_at, W + 22_000);
}

#[tokio::test(start_paused = true)]
async fn a_new_poll_interval_applies_at_runtime() {
    let g = GameId::generate();
    let h = Harness::start(vec![exe_name(g, "game")]);
    h.at(11_000).await;
    assert_eq!(h.src.snapshots_taken(), 6); // 0, 2, 4, 6, 8, 10 s
    h.handle().set_config(TrackerConfig {
        poll_interval_ms: 5_000,
        ..TrackerConfig::default()
    });
    h.at(27_000).await;
    assert_eq!(h.src.snapshots_taken(), 9); // 16, 21, 26 s
}

#[tokio::test(start_paused = true)]
async fn a_failed_snapshot_skips_the_poll_and_never_ends_a_session() {
    let g = GameId::generate();
    let mut h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.at(21_000).await;
    h.src.fail_next(5); // 22 000 .. 30 000
    h.at(41_000).await;
    h.stop().await;
    let fx = h.effects();
    assert_eq!(starts(&fx).len(), 1, "{fx:#?}");
    let e = ends(&fx);
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].ended_at - e[0].started_at, 40_000);
}

#[tokio::test(start_paused = true)]
async fn a_game_that_exits_while_snapshots_fail_ends_at_its_last_sighting() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.at(21_000).await;
    h.src.clear();
    h.src.fail_next(3); // 22 000 .. 26 000; 28 000 works and ends it
    h.at(29_000).await;
    let e = ends(&h.effects());
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].ended_at, W + 20_000);
}

#[tokio::test(start_paused = true)]
async fn a_proton_game_is_tracked_by_its_argv0() {
    let g = GameId::generate();
    let proton = ProcessInfo::new(4242, 99)
        .with_exe("/home/me/.steam/steam/steamapps/common/Proton 9.0/files/bin/wine64-preloader")
        .with_argv0(r"Z:\home\me\.steam\steam\steamapps\common\Foo\Game.exe");
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "Game.exe")],
        vec![proton],
    );
    h.at(11_000).await;
    assert_eq!(start(&h.effects()[0]).game_id, g);
}

#[tokio::test(start_paused = true)]
async fn dropping_the_handle_stops_the_tracker() {
    let g = GameId::generate();
    let mut h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.at(11_000).await;
    drop(h.handle.take());
    h.at(13_000).await;
    let fx = h.effects();
    assert_eq!(fx.len(), 2);
    assert_eq!(end(&fx[1]).ended_at, W + 10_000);
    let taken = h.src.snapshots_taken();
    h.at(30_000).await;
    assert_eq!(h.src.snapshots_taken(), taken);
}

fn exe_folder(game: GameId, value: &str) -> Matcher {
    Matcher {
        game_id: game,
        kind: MatcherKind::ExeFolder,
        value: value.into(),
    }
}

/// A Wine process as the production source reports it on Linux: the loader as its exe, a
/// drive-letter argv[0], and the Linux path converted from it (ADR 0015).
#[cfg(not(windows))]
fn wine(pid: u32, argv0: &str, linux: &str) -> ProcessInfo {
    ProcessInfo::new(pid, 1_000 + u64::from(pid))
        .with_exe("/usr/lib/wine/x86_64-unix/wine-preloader")
        .with_argv0(argv0)
        .with_argv0_path(linux)
}

// Wine processes with Linux folder matchers exist only off Windows.
#[cfg(not(windows))]
#[tokio::test(start_paused = true)]
async fn a_stub_that_hands_over_to_a_game_in_a_subfolder_is_tracked_by_the_folder() {
    // Cyberpunk 2077 through Heroic (case 3): the picked exe is a stub that runs for a few
    // seconds, a launcher outside the game folder runs next, and then the game in bin\x64.
    let g = GameId::generate();
    let defaults = vec![
        exe_name(g, "REDprelauncher.exe"),
        exe_folder(g, "/mnt/data/Games/Cyberpunk 2077"),
    ];
    let stub = wine(
        1,
        r"S:\Games\Cyberpunk 2077\REDprelauncher.exe",
        "/mnt/data/Games/Cyberpunk 2077/REDprelauncher.exe",
    );
    let launcher = wine(
        2,
        r"C:\users\steamuser\AppData\Local\Programs\CD Projekt Red\REDlauncher\REDlauncher.exe",
        "/pfx/drive_c/users/steamuser/AppData/Local/Programs/CD Projekt Red/REDlauncher/REDlauncher.exe",
    );
    let game = wine(
        3,
        r"S:\Games\Cyberpunk 2077\bin\x64\Cyberpunk2077.exe",
        "/mnt/data/Games/Cyberpunk 2077/bin/x64/Cyberpunk2077.exe",
    );
    let mut h = Harness::start_with(TrackerConfig::default(), defaults, vec![stub]);
    h.at(7_000).await;
    h.src.set(vec![launcher.clone()]); // the stub is gone after 7 s: shorter than the minimum
    h.at(51_000).await;
    h.src.set(vec![launcher, game]); // the user clicks Play
    h.at(81_000).await;
    h.src.clear();
    h.at(91_000).await;
    h.stop().await;

    assert!(
        h.src.paths_requests().iter().all(|p| *p),
        "paths were asked for"
    );
    let s = starts(&h.effects());
    let e = ends(&h.effects());
    assert_eq!(
        s.len(),
        1,
        "the stub alone is too short; the launcher is not the game"
    );
    assert_eq!((s[0].game_id, s[0].started_at), (g, W + 52_000));
    assert_eq!(e[0].ended_at, W + 80_000);
}

// Wine processes with Linux folder matchers exist only off Windows.
#[cfg(not(windows))]
#[tokio::test(start_paused = true)]
async fn a_stub_with_only_a_name_matcher_records_nothing() {
    // AC Revelations before ADR 0015: the stub runs for 2 s, Ubisoft Connect starts ACRSP.exe
    // from the same folder, and an exe_name matcher on the stub never sees the game.
    let g = GameId::generate();
    let stub = wine(
        1,
        r"C:\Ubisoft\games\ACR\AssassinsCreedRevelations.exe",
        "/pfx/drive_c/Ubisoft/games/ACR/AssassinsCreedRevelations.exe",
    );
    let game = wine(
        2,
        "C:/Ubisoft/games/ACR/ACRSP.exe",
        "/pfx/drive_c/Ubisoft/games/ACR/ACRSP.exe",
    );
    for (matchers, sessions) in [
        (vec![exe_name(g, "AssassinsCreedRevelations.exe")], 0),
        (
            vec![
                exe_name(g, "AssassinsCreedRevelations.exe"),
                exe_folder(g, "/pfx/drive_c/Ubisoft/games/ACR"),
            ],
            1,
        ),
    ] {
        let mut h = Harness::start_with(TrackerConfig::default(), matchers, vec![stub.clone()]);
        h.at(3_000).await;
        h.src.set(vec![game.clone()]);
        h.at(41_000).await;
        h.src.clear();
        h.at(51_000).await;
        h.stop().await;
        assert_eq!(starts(&h.effects()).len(), sessions);
    }
}

#[tokio::test(start_paused = true)]
async fn a_wine_process_that_becomes_the_game_starts_the_session_then() {
    // The AC Revelations GTT test: the game's PID first shows the Wine loader's own argv[0], then
    // the game's. The source reports the new argv[0] once the process is read again.
    let g = GameId::generate();
    let loader = ProcessInfo::new(7, 1_007)
        .with_exe("/usr/lib/wine/x86_64-unix/wine-preloader")
        .with_argv0("/usr/lib/wine/x86_64-unix/wine");
    let mut h = Harness::start_with(
        TrackerConfig::default(),
        vec![
            exe_name(g, "ACRSP.exe"),
            exe_folder(g, "/pfx/drive_c/Ubisoft/games/ACR"),
        ],
        vec![loader],
    );
    h.at(5_000).await;
    h.src.set(vec![
        ProcessInfo::new(7, 1_007)
            .with_exe("/usr/lib/wine/x86_64-unix/wine-preloader")
            .with_argv0("C:/Ubisoft/games/ACR/ACRSP.exe")
            .with_argv0_path("/pfx/drive_c/Ubisoft/games/ACR/ACRSP.exe"),
    ]);
    h.at(17_000).await;
    h.stop().await;
    let s = starts(&h.effects());
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].started_at, W + 6_000);
}

#[tokio::test(start_paused = true)]
async fn paths_are_requested_only_while_a_path_or_folder_matcher_exists() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "a")],
        vec![exe(1, "/g/a")],
    );
    h.at(3_000).await;
    assert_eq!(h.src.paths_requests(), vec![false; 2]);
    h.handle()
        .set_matchers(vec![exe_name(g, "a"), exe_folder(g, "/g")]);
    h.at(7_000).await;
    assert_eq!(h.src.paths_requests().last(), Some(&true));
    h.handle().set_matchers(vec![exe_name(g, "a")]);
    h.at(9_000).await;
    assert_eq!(h.src.paths_requests().last(), Some(&false));
}

/// The unwritten list (ADR 0025): `(session, started_at, ended_at)` of each entry, by start.
fn unwritten(h: &Harness) -> Vec<(SessionId, Timestamp, Option<Timestamp>)> {
    let mut list: Vec<_> = h
        .unwritten
        .snapshot()
        .into_iter()
        .map(|u| (u.session_id, u.started_at, u.ended_at))
        .collect();
    list.sort_by_key(|u| u.1);
    list
}

#[tokio::test(start_paused = true)]
async fn the_unwritten_list_holds_a_session_from_its_first_poll_until_its_end_is_written() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    // In the list from the poll that starts it, long before its row is written.
    h.at(1_000).await;
    let list = unwritten(&h);
    assert_eq!(list.len(), 1);
    let id = list[0].0;
    assert_eq!(list[0].1, W);
    assert_eq!(list[0].2, None);
    assert_eq!(h.unwritten.snapshot()[0].game_id, g);
    // Written at 10 000 as a running row: still in the list, without an end.
    h.at(11_000).await;
    assert_eq!(start(&h.effects()[0]).session_id, id);
    assert_eq!(unwritten(&h), vec![(id, W, None)]);
    // Last seen at 20 000, within the grace period at 23 000.
    h.at(21_000).await;
    h.src.clear();
    h.at(23_000).await;
    assert_eq!(unwritten(&h), vec![(id, W, None)]);
    // Ended and written at 24 000: gone.
    h.at(25_000).await;
    assert_eq!(end(&h.effects()[1]).ended_at, W + 20_000);
    assert!(unwritten(&h).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_session_dropped_as_too_short_leaves_the_unwritten_list() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.at(7_000).await;
    assert_eq!(unwritten(&h).len(), 1);
    h.src.clear(); // last seen 6 000; dropped at 10 000
    h.at(9_000).await;
    assert_eq!(unwritten(&h).len(), 1);
    h.at(11_000).await;
    assert!(unwritten(&h).is_empty());
    assert!(h.effects().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_session_whose_end_waits_in_the_retry_queue_stays_in_the_unwritten_list() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.sink.with(|s| s.fail_ends = 2);
    h.at(21_000).await;
    h.src.clear(); // last seen 20 000; the End fails at 24 000 and 26 000
    h.at(27_000).await;
    let list = unwritten(&h);
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].1, list[0].2), (W, Some(W + 20_000)));
    h.at(29_000).await; // applied at 28 000
    assert_eq!(ends(&h.effects()).len(), 1);
    assert!(unwritten(&h).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_session_whose_start_waits_in_the_retry_queue_stays_in_the_unwritten_list() {
    let g = GameId::generate();
    let h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "game")],
        vec![exe(1, "/g/game")],
    );
    h.sink.with(|s| s.fail_all = true);
    h.at(21_000).await;
    h.src.clear(); // ends at 24 000, behind its failing Start
    h.at(31_000).await;
    assert!(h.effects().is_empty());
    assert_eq!(unwritten(&h)[0].2, Some(W + 20_000));
    h.sink.with(|s| s.fail_all = false);
    h.at(33_000).await;
    assert_eq!(h.effects().len(), 2);
    assert!(unwritten(&h).is_empty());
}

#[tokio::test(start_paused = true)]
async fn removed_matchers_and_shutdown_update_the_unwritten_list() {
    let a = GameId::generate();
    let b = GameId::generate();
    let mut h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(a, "a"), exe_name(b, "b")],
        vec![exe(1, "/g/a"), exe(2, "/g/b")],
    );
    h.at(5_000).await;
    assert_eq!(unwritten(&h).len(), 2);
    // b is removed before its minimum: dropped, and off the list.
    h.handle().set_matchers(vec![exe_name(a, "a")]);
    h.at(5_500).await;
    let list = h.unwritten.snapshot();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].game_id, a);
    // Shutdown ends and writes a: off the list.
    h.at(13_000).await;
    h.stop().await;
    assert!(unwritten(&h).is_empty());

    // An end lost at shutdown keeps its session in the list.
    let g = GameId::generate();
    let mut h = Harness::start_with(
        TrackerConfig::default(),
        vec![exe_name(g, "g")],
        vec![exe(1, "/g/g")],
    );
    h.sink.with(|s| s.fail_ends = 99);
    h.at(13_000).await;
    h.stop().await;
    assert_eq!(unwritten(&h)[0].2, Some(W + 12_000));
}
