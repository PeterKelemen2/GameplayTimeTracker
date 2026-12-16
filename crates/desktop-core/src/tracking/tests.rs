//! The tracker wired to the core: a scripted [`FakeSource`], [`FakeClocks`] that follow tokio's
//! paused clock, and the real [`TrackingSink`] on real SQLite.
//!
//! # Time
//!
//! With paused time, tokio moves its clock to the next timer whenever every task waits. It cannot
//! see SQLite's worker threads: while a query runs, every task can look idle, and the clock can
//! jump past several timers before the write ends. A poll would then run late, and every time
//! after it would be off. So these tests never let the clock move on its own:
//!
//! - Every wait of the test runs inside [`held`]. tokio does not auto-advance while a
//!   `spawn_blocking` task runs, and `held` keeps one running.
//! - [`Rig::at`] moves the clock by hand, one poll at a time, and after each poll waits until the
//!   tracker has finished it, writes included ([`Probe::polls`]).
//!
//! Timeline, as in the tracker's own tests: the tracker polls at t = 0, 2000, 4000, … ms, and the
//! tests act at odd thousands, between polls. Defaults: minimum 10 s, heartbeat 30 s, grace 4 s.

use std::future::Future;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use serde_json::json;
use tempfile::TempDir;
use tokio::sync::broadcast::{self, error::TryRecvError};
use tokio::time::Instant;

use super::*;
use crate::Core;
use crate::CoreConfig;
use crate::events::{SessionEnded, SessionStarted};
use crate::games::GameDetail;
use crate::ids::{GameId, SessionId};
use crate::model::Timestamp;
use crate::sessions::Session;
use crate::tracker::{FakeClocks, FakeSource, ProcessInfo};

/// The fake wall clock at t = 0.
const W: Timestamp = 1_750_000_000_000;

/// The poll interval of the default settings, in ms.
const POLL_MS: u64 = 2_000;

/// How long a held wait may take in real time before the test fails.
const REAL_TIMEOUT: Duration = Duration::from_secs(20);

/// Runs `future` while tokio's paused clock stands still, and fails the test if it takes longer
/// than [`REAL_TIMEOUT`] of real time.
async fn held<F: Future>(future: F) -> F::Output {
    let (release, released) = mpsc::channel::<()>();
    let mut guard = tokio::task::spawn_blocking(move || {
        matches!(
            released.recv_timeout(REAL_TIMEOUT),
            Err(RecvTimeoutError::Timeout)
        )
    });
    tokio::select! {
        biased;
        output = future => {
            drop(release);
            let _ = (&mut guard).await;
            output
        }
        _ = &mut guard => panic!("a held wait took more than {REAL_TIMEOUT:?}"),
    }
}

/// A process of the game's executable `<name>.exe`.
fn game_process(pid: u32, name: &str) -> ProcessInfo {
    ProcessInfo::new(pid, 1_000 + u64::from(pid)).with_exe(&format!("/games/{name}.exe"))
}

struct Rig {
    core: Core,
    src: FakeSource,
    events: broadcast::Receiver<CoreEvent>,
    probe: Probe,
    dir: TempDir,
    t0: Instant,
}

impl Rig {
    /// A core on a new temporary database, tracking with a fake source and fake clocks.
    async fn new() -> Self {
        let core = held(Core::open_temporary()).await.expect("open core");
        Self::tracking(core).await
    }

    /// Starts tracking on `core`, and waits for the first poll (at t = 0).
    async fn tracking(core: Core) -> Self {
        let src = FakeSource::new();
        let clocks = FakeClocks::following_tokio(W);
        let events = core.events().subscribe();
        let t0 = Instant::now();
        let mut probe = held(async {
            core.start_tracking_with(src.clone(), clocks)
                .await
                .expect("start tracking");
            core.tracking_probe().await.expect("tracking runs")
        })
        .await;
        held(probe.polls.wait_for(|n| *n >= 1))
            .await
            .expect("first poll");
        Self {
            core,
            src,
            events,
            probe,
            dir: tempfile::tempdir().expect("tempdir"),
            t0,
        }
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.t0.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Moves the clock to `ms` after the start. At each poll on the way, waits until the tracker
    /// has finished that poll, writes included.
    async fn at(&mut self, ms: u64) {
        let polls = &mut self.probe.polls;
        let t0 = self.t0;
        held(async {
            loop {
                let now = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
                if now >= ms {
                    return;
                }
                let next_poll = (now / POLL_MS + 1) * POLL_MS;
                let step_to = next_poll.min(ms);
                tokio::time::advance(Duration::from_millis(step_to - now)).await;
                if step_to == next_poll {
                    // Poll k (from 0) runs at k × POLL_MS and is the (k + 1)th.
                    let done = next_poll / POLL_MS + 1;
                    polls
                        .wait_for(|n| *n >= done)
                        .await
                        .expect("the tracker runs");
                }
            }
        })
        .await;
        assert_eq!(self.now_ms(), ms);
    }

    /// Runs `change` and waits until the tracker has its result (one more reload), all while the
    /// clock stands still.
    async fn changing<T>(&self, change: impl Future<Output = T>) -> T {
        let mut reloads = self.probe.reloads.clone();
        let before = *reloads.borrow_and_update();
        held(async {
            let output = change.await;
            reloads
                .wait_for(|n| *n > before)
                .await
                .expect("the supervisor runs");
            output
        })
        .await
    }

    /// Adds a game from a file `<name>.exe` and waits until the tracker knows its matcher.
    async fn add_game(&self, name: &str) -> GameDetail {
        let path = self.dir.path().join(format!("{name}.exe"));
        std::fs::write(&path, b"").expect("write file");
        let path = path.to_str().expect("utf-8 path").to_owned();
        self.changing(self.core.games().create_from_path(&path))
            .await
            .expect("create game")
    }

    /// The next session event, skipping the others. Waits with the clock held, so the event must
    /// come from work that is already under way.
    async fn next_session_event(&mut self) -> CoreEvent {
        held(async {
            loop {
                match self.events.recv().await {
                    Ok(event @ (CoreEvent::SessionStarted(_) | CoreEvent::SessionEnded(_))) => {
                        return event;
                    }
                    Ok(_) => {}
                    Err(error) => panic!("event bus: {error}"),
                }
            }
        })
        .await
    }

    /// Fails if a session event is waiting.
    fn assert_no_session_event(&mut self) {
        loop {
            match self.events.try_recv() {
                Ok(event @ (CoreEvent::SessionStarted(_) | CoreEvent::SessionEnded(_))) => {
                    panic!("unexpected session event {event:?}");
                }
                Ok(_) => {}
                Err(TryRecvError::Empty) => return,
                Err(error) => panic!("event bus: {error}"),
            }
        }
    }

    async fn sessions(&self) -> Vec<Session> {
        held(async {
            sqlx::query_as(
                "SELECT id, game_id, started_at, ended_at, last_activity_at, source, visibility
                 FROM game_session ORDER BY started_at",
            )
            .fetch_all(self.core.pool())
            .await
        })
        .await
        .expect("read sessions")
    }
}

fn started(event: &CoreEvent) -> SessionStarted {
    match event {
        CoreEvent::SessionStarted(s) => s.clone(),
        other => panic!("expected session-started, got {other:?}"),
    }
}

fn ended(event: &CoreEvent) -> SessionEnded {
    match event {
        CoreEvent::SessionEnded(e) => e.clone(),
        other => panic!("expected session-ended, got {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_created_game_is_tracked_from_start_to_end() {
    let mut rig = Rig::new().await;
    // Created while tracking runs: the matcher reaches the tracker through `games-changed`.
    let game = rig.add_game("Game").await;

    rig.at(1_000).await;
    rig.src.add(game_process(10, "Game"));

    // Seen first at 2000. Below the minimum length nothing is written and nothing is sent.
    rig.at(11_000).await;
    assert!(rig.sessions().await.is_empty());
    rig.assert_no_session_event();

    // At 12000 the session has lasted 10 s: written with its original start.
    rig.at(13_000).await;
    let start = started(&rig.next_session_event().await);
    assert_eq!(start.game_id, game.id);
    assert_eq!(start.started_at, W + 2_000);
    let rows = rig.sessions().await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.id, start.session_id);
    assert_eq!(row.started_at, W + 2_000);
    assert_eq!(row.ended_at, None);
    assert_eq!(row.last_activity_at, Some(W + 12_000));
    assert_eq!(
        held(rig.core.sessions().active()).await.expect("active"),
        rows
    );

    // A heartbeat 30 s after the last write, at 42000.
    rig.at(43_000).await;
    let row = held(rig.core.sessions().get(start.session_id))
        .await
        .expect("get");
    assert_eq!(row.last_activity_at, Some(W + 42_000));
    assert_eq!(row.ended_at, None);

    // Last seen at 60000; the grace period ends at 64000.
    rig.at(61_000).await;
    rig.src.kill(10);
    rig.at(65_000).await;
    let end = ended(&rig.next_session_event().await);
    assert_eq!(
        end,
        SessionEnded {
            session_id: start.session_id,
            game_id: game.id,
            started_at: W + 2_000,
            ended_at: W + 60_000,
        }
    );
    let row = held(rig.core.sessions().get(start.session_id))
        .await
        .expect("get");
    assert_eq!(row.ended_at, Some(W + 60_000));
    assert_eq!(row.last_activity_at, Some(W + 60_000));
    assert!(
        held(rig.core.sessions().active())
            .await
            .expect("active")
            .is_empty()
    );
    rig.assert_no_session_event();

    let detail = held(rig.core.games().get(game.id)).await.expect("game");
    assert_eq!(detail.total_seconds, 58);

    held(rig.core.shutdown()).await;
}

#[tokio::test(start_paused = true)]
async fn deleting_a_game_ends_its_running_session() {
    let mut rig = Rig::new().await;
    let game = rig.add_game("Game").await;
    rig.at(1_000).await;
    rig.src.add(game_process(10, "Game"));
    rig.at(13_000).await;
    let start = started(&rig.next_session_event().await);

    // Last seen at 20000. The delete reaches the tracker, which ends the session at once.
    rig.at(21_000).await;
    rig.changing(rig.core.games().delete(game.id))
        .await
        .expect("delete");
    let end = ended(&rig.next_session_event().await);
    assert_eq!(end.session_id, start.session_id);
    assert_eq!(end.ended_at, W + 20_000);
    let row = held(rig.core.sessions().get(start.session_id))
        .await
        .expect("the session stays");
    assert_eq!(row.ended_at, Some(W + 20_000));

    // The process keeps running, but the game is no longer tracked.
    rig.at(41_000).await;
    assert!(
        held(rig.core.sessions().active())
            .await
            .expect("active")
            .is_empty()
    );
    rig.assert_no_session_event();
    assert_eq!(rig.sessions().await.len(), 1);

    held(rig.core.shutdown()).await;
}

#[tokio::test(start_paused = true)]
async fn a_tracking_setting_change_takes_effect() {
    let mut rig = Rig::new().await;
    let game = rig.add_game("Game").await;
    rig.changing(rig.core.settings().set("tracking.min_session_s", json!(4)))
        .await
        .expect("set");

    rig.at(1_000).await;
    rig.src.add(game_process(10, "Game"));
    // Seen at 2000; 4 s later, at 6000, the session reaches the new minimum.
    rig.at(7_000).await;
    let start = started(&rig.next_session_event().await);
    assert_eq!(start.game_id, game.id);
    let row = held(rig.core.sessions().get(start.session_id))
        .await
        .expect("get");
    assert_eq!(row.started_at, W + 2_000);
    assert_eq!(row.last_activity_at, Some(W + 6_000));

    // A setting outside `tracking.*` does not reload the tracker.
    let reloads = *rig.probe.reloads.borrow();
    held(rig.core.settings().set("ui.layout", json!("compact")))
        .await
        .expect("set");
    rig.at(9_000).await;
    assert_eq!(*rig.probe.reloads.borrow(), reloads);

    held(rig.core.shutdown()).await;
}

#[tokio::test(start_paused = true)]
async fn shutdown_ends_and_writes_a_running_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("gtt.db");
    let core = held(Core::open(CoreConfig::new(&path)))
        .await
        .expect("open");
    let mut rig = Rig::tracking(core).await;
    let game = rig.add_game("Game").await;
    rig.at(1_000).await;
    rig.src.add(game_process(10, "Game"));
    rig.at(13_000).await;
    let start = started(&rig.next_session_event().await);

    // Last seen at 20000.
    rig.at(21_000).await;
    held(rig.core.shutdown()).await;
    let end = ended(&rig.next_session_event().await);
    assert_eq!(end.session_id, start.session_id);
    assert_eq!(end.ended_at, W + 20_000);
    // A second shutdown does nothing.
    held(rig.core.shutdown()).await;
    assert_eq!(
        held(
            rig.core
                .start_tracking_with(FakeSource::new(), FakeClocks::new(W))
        )
        .await
        .expect_err("after shutdown")
        .code(),
        "internal.unexpected"
    );

    // The end is in the file: no crash recovery was needed.
    let reopened = held(Core::open(CoreConfig::new(&path)))
        .await
        .expect("reopen");
    let row = held(reopened.sessions().get(start.session_id))
        .await
        .expect("get");
    assert_eq!(row.game_id, game.id);
    assert_eq!(row.ended_at, Some(W + 20_000));
    assert_eq!(row.last_activity_at, Some(W + 20_000));
    held(reopened.shutdown()).await;
}

#[tokio::test(start_paused = true)]
async fn tracking_starts_once() {
    let rig = Rig::new().await;
    let error = held(
        rig.core
            .start_tracking_with(FakeSource::new(), FakeClocks::new(W)),
    )
    .await
    .expect_err("second start");
    assert_eq!(error.code(), "internal.unexpected");
    held(rig.core.shutdown()).await;
}

/// The sink on its own: the writes the tracker retries.
mod sink {
    use super::*;
    use crate::db::testing::insert_game;

    async fn setup() -> (Core, GameId, TrackingSink, broadcast::Receiver<CoreEvent>) {
        let core = Core::open_temporary().await.expect("open core");
        let game = insert_game(&core, "Game").await;
        let sink = TrackingSink::new(core.sessions().clone(), core.events().clone());
        let events = core.events().subscribe();
        (core, game, sink, events)
    }

    async fn count(core: &Core) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM game_session")
            .fetch_one(core.pool())
            .await
            .expect("count")
    }

    fn session_events(events: &mut broadcast::Receiver<CoreEvent>) -> Vec<CoreEvent> {
        std::iter::from_fn(|| events.try_recv().ok())
            .filter(|e| matches!(e, CoreEvent::SessionStarted(_) | CoreEvent::SessionEnded(_)))
            .collect()
    }

    #[tokio::test]
    async fn a_retried_start_or_end_writes_once() {
        let (core, game, sink, mut events) = setup().await;
        let start = SessionStart {
            session_id: SessionId::generate(),
            game_id: game,
            started_at: 1_000,
            last_activity_at: 11_000,
        };
        sink.start(start).await.expect("start");
        sink.start(start).await.expect("retried start");
        assert_eq!(count(&core).await, 1);

        let end = SessionEnd {
            session_id: start.session_id,
            game_id: game,
            started_at: 1_000,
            ended_at: 15_000,
        };
        sink.end(end).await.expect("end");
        sink.end(end).await.expect("retried end");
        // A heartbeat that was queued behind the end does nothing.
        sink.heartbeat(SessionHeartbeat {
            session_id: start.session_id,
            game_id: game,
            last_activity_at: 40_000,
        })
        .await
        .expect("late heartbeat");

        let row = core.sessions().get(start.session_id).await.expect("get");
        assert_eq!(count(&core).await, 1);
        assert_eq!(row.started_at, 1_000);
        assert_eq!(row.ended_at, Some(15_000));
        assert_eq!(row.last_activity_at, Some(15_000));

        // Each successful write announces itself, so a write whose first result was lost is
        // still announced. The UI treats a repeat as no change.
        let started = SessionStarted {
            session_id: start.session_id,
            game_id: game,
            started_at: 1_000,
        };
        let ended = SessionEnded {
            session_id: start.session_id,
            game_id: game,
            started_at: 1_000,
            ended_at: 15_000,
        };
        assert_eq!(
            session_events(&mut events),
            vec![
                started.clone().into(),
                started.into(),
                ended.clone().into(),
                ended.into(),
            ]
        );
    }

    #[tokio::test]
    async fn writes_that_cannot_succeed_are_dropped_and_internal_errors_retried() {
        let (core, game, sink, mut events) = setup().await;
        core.games().delete(game).await.expect("delete");

        // A start for a deleted game is dropped (success, nothing written), and so is its end.
        let session_id = SessionId::generate();
        sink.start(SessionStart {
            session_id,
            game_id: game,
            started_at: 1_000,
            last_activity_at: 11_000,
        })
        .await
        .expect("dropped start");
        sink.end(SessionEnd {
            session_id,
            game_id: game,
            started_at: 1_000,
            ended_at: 15_000,
        })
        .await
        .expect("dropped end");
        assert_eq!(count(&core).await, 0);
        assert!(session_events(&mut events).is_empty());

        // A database error is returned, so that the tracker retries.
        core.shutdown().await;
        let error = sink
            .start(SessionStart {
                session_id: SessionId::generate(),
                game_id: game,
                started_at: 1_000,
                last_activity_at: 11_000,
            })
            .await
            .expect_err("pool closed");
        assert!(error.to_string().contains("Database"), "{error}");
    }
}

/// Manual sessions against the real tracker (ADR 0025). The manual check reads `now` from the
/// tracker's fake clocks, which follow tokio's paused clock.
mod manual {
    use super::*;
    use crate::error::CoreError;
    use crate::model::SessionSource;

    /// `(session_id, started_at, ended_at, source)` of a `session.overlap`.
    fn overlap(error: &CoreError) -> (SessionId, Timestamp, Option<Timestamp>, SessionSource) {
        match error {
            CoreError::SessionOverlap {
                session_id,
                started_at,
                ended_at,
                session_source,
            } => (*session_id, *started_at, *ended_at, *session_source),
            other => panic!("expected session.overlap, got {other:?}"),
        }
    }

    /// The race argument of ADR 0025, step by step: the manual command's two halves (the copy
    /// under the lock, then the SQL statement) with tracker polls in between.
    #[tokio::test(start_paused = true)]
    async fn a_poll_between_the_check_and_the_insert_cannot_let_an_overlap_through() {
        let mut rig = Rig::new().await;
        let game = rig.add_game("Game").await;
        let sessions = rig.core.sessions().clone();

        // t = 1000: the command reads `now` (W + 1000) before the tracker sees the game. Its
        // session ends no later than that.
        rig.at(1_000).await;
        let early = sessions
            .plan_manual(game.id, W - 59_000, 60)
            .expect("plan before the poll");
        // A session that would end after now is refused at once.
        assert_eq!(
            sessions
                .plan_manual(game.id, W - 58_999, 60)
                .expect_err("ends 1 ms after now")
                .code(),
            "validation.invalid"
        );
        rig.src.add(game_process(10, "Game"));

        // t = 2000: the tracker starts the session in memory, at W + 2000, and publishes it.
        rig.at(3_000).await;
        assert!(rig.sessions().await.is_empty());
        let in_memory = sessions.unwritten().snapshot();
        assert_eq!(in_memory.len(), 1);
        assert_eq!(in_memory[0].started_at, W + 2_000);

        // The insert after the poll: the session started after the command's `now`, so the two
        // cannot overlap, and the insert goes through.
        let added = held(sessions.insert_manual(early))
            .await
            .expect("insert after the poll");
        assert_eq!(added.ended_at, Some(W + 1_000));

        // A command that reads `now` after the poll finds the session in the copied list, with
        // no row behind it yet.
        let error = held(sessions.add_manual(game.id, W + 1_000, 2))
            .await
            .expect_err("overlaps the session in memory");
        assert_eq!(
            overlap(&error),
            (
                in_memory[0].session_id,
                W + 2_000,
                None,
                SessionSource::Tracked
            )
        );
        // Touching its start is fine.
        held(sessions.add_manual(game.id, W + 1_000, 1))
            .await
            .expect("ends at its start");

        // t = 12000: written with the same ID, and the manual sessions did not stop it.
        rig.at(13_000).await;
        let start = started(&rig.next_session_event().await);
        assert_eq!(start.session_id, in_memory[0].session_id);

        // A copy taken while the session ran keeps it, also after its end is written.
        rig.at(21_000).await;
        rig.src.kill(10); // last seen 20 000; ended at 24 000
        let during = sessions
            .plan_manual(game.id, W + 5_000, 1)
            .expect("plan while it runs");
        rig.at(25_000).await;
        let end = ended(&rig.next_session_event().await);
        assert_eq!(end.ended_at, W + 20_000);
        assert!(sessions.unwritten().snapshot().is_empty());
        let error = held(sessions.insert_manual(during))
            .await
            .expect_err("in the copy");
        assert_eq!(error.code(), "session.overlap");

        // Once it left the list, its row blocks.
        let error = held(sessions.add_manual(game.id, W + 5_000, 1))
            .await
            .expect_err("the row");
        assert_eq!(
            overlap(&error),
            (
                start.session_id,
                W + 2_000,
                Some(W + 20_000),
                SessionSource::Tracked
            )
        );
        held(sessions.add_manual(game.id, W + 20_000, 5))
            .await
            .expect("after its end");
        rig.assert_no_session_event();

        let rows = rig.sessions().await;
        assert_eq!(rows.len(), 4);
        held(rig.core.shutdown()).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_running_session_blocks_manual_sessions_and_cannot_be_deleted() {
        let mut rig = Rig::new().await;
        let game = rig.add_game("Game").await;
        let sessions = rig.core.sessions().clone();
        rig.at(1_000).await;
        rig.src.add(game_process(10, "Game"));
        rig.at(13_000).await;
        let start = started(&rig.next_session_event().await);

        let error = held(sessions.add_manual(game.id, W + 11_000, 2))
            .await
            .expect_err("running");
        assert_eq!(
            overlap(&error),
            (start.session_id, W + 2_000, None, SessionSource::Tracked)
        );
        let error = held(sessions.delete(start.session_id))
            .await
            .expect_err("running");
        assert_eq!(error.code(), "session.running");

        // The game ends; its session can then be deleted, and the total follows.
        rig.at(15_000).await;
        rig.src.kill(10); // last seen 14 000
        rig.at(19_000).await;
        let end = ended(&rig.next_session_event().await);
        assert_eq!(end.ended_at, W + 14_000);
        let detail = held(rig.core.games().get(game.id)).await.expect("game");
        assert_eq!(detail.total_seconds, 12);
        held(sessions.delete(start.session_id))
            .await
            .expect("delete");
        let detail = held(rig.core.games().get(game.id)).await.expect("game");
        assert_eq!(detail.total_seconds, 0);
        held(rig.core.shutdown()).await;
    }
}
