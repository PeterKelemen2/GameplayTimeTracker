//! Manual sessions, the overlap rule, deleting and listing sessions (ADR 0025).
//!
//! `now` comes from [`FakeClocks`] set with [`Sessions::use_clocks`], so the bound "ends no later
//! than now" is exact to the millisecond.

use std::sync::Arc;

use tokio::sync::broadcast;

use super::*;
use crate::Core;
use crate::db::testing::insert_game;
use crate::error::ErrorPayload;
use crate::events::CoreEvent;
use crate::tracker::FakeClocks;

/// The fake `now`.
const NOW: Timestamp = 1_750_000_000_000;
const MINUTE: i64 = 60_000;
const HOUR: i64 = 3_600_000;

struct Rig {
    core: Core,
    game: GameId,
    events: broadcast::Receiver<CoreEvent>,
}

async fn rig() -> Rig {
    let core = Core::open_temporary().await.expect("open core");
    core.sessions().use_clocks(Arc::new(FakeClocks::new(NOW)));
    let game = insert_game(&core, "Game").await;
    let events = core.events().subscribe();
    Rig { core, game, events }
}

impl Rig {
    fn sessions(&self) -> &Sessions {
        self.core.sessions()
    }

    async fn add(&self, started_at: Timestamp, duration_s: i64) -> CoreResult<Session> {
        self.sessions()
            .add_manual(self.game, started_at, duration_s)
            .await
    }

    /// The `games-changed` events waiting, as their game lists. Fails on a session event.
    fn games_changed(&mut self) -> Vec<Vec<GameId>> {
        std::iter::from_fn(|| self.events.try_recv().ok())
            .filter_map(|event| match event {
                CoreEvent::GamesChanged(changed) => Some(changed.game_ids),
                CoreEvent::SessionStarted(_) | CoreEvent::SessionEnded(_) => {
                    panic!("unexpected session event {event:?}")
                }
                _ => None,
            })
            .collect()
    }

    async fn total_seconds(&self, game: GameId) -> i64 {
        sqlx::query_scalar("SELECT total_seconds FROM game_totals WHERE game_id = ?1")
            .bind(game)
            .fetch_one(self.core.pool())
            .await
            .expect("total")
    }
}

/// Inserts a session row directly, as the tracker or an importer would leave it.
async fn insert_session(
    core: &Core,
    game: GameId,
    started_at: Timestamp,
    ended_at: Option<Timestamp>,
    source: SessionSource,
) -> SessionId {
    let id = SessionId::generate();
    sqlx::query(
        "INSERT INTO game_session (id, game_id, local_user_id, started_at, ended_at,
                                   last_activity_at, source, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, coalesce(?5, ?4), ?6, 0)",
    )
    .bind(id)
    .bind(game)
    .bind(core.local_user_id())
    .bind(started_at)
    .bind(ended_at)
    .bind(source)
    .execute(core.pool())
    .await
    .expect("insert session");
    id
}

fn field(error: &CoreError) -> Option<String> {
    match error {
        CoreError::Validation { field, .. } => field.clone(),
        _ => None,
    }
}

/// The details of a `session.overlap`.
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

#[tokio::test]
async fn a_manual_session_is_written_with_its_end_and_announced() {
    let mut rig = rig().await;
    let session = rig.add(NOW - HOUR, 1_800).await.expect("add");
    assert_eq!(session.game_id, rig.game);
    assert_eq!(session.started_at, NOW - HOUR);
    assert_eq!(session.ended_at, Some(NOW - HOUR + 1_800_000));
    assert_eq!(session.last_activity_at, session.ended_at);
    assert_eq!(session.source, SessionSource::Manual);
    assert_eq!(session.visibility, Visibility::Public);
    assert_eq!(rig.sessions().get(session.id).await.expect("get"), session);
    assert_eq!(rig.games_changed(), vec![vec![rig.game]]);
    assert_eq!(rig.total_seconds(rig.game).await, 1_800);
    // Not a running session.
    assert!(rig.sessions().active().await.expect("active").is_empty());
}

#[tokio::test]
async fn the_bounds_of_a_manual_session() {
    let mut rig = rig().await;
    let refused: Vec<(Timestamp, i64, &str)> = vec![
        (NOW - HOUR, 0, "duration_s"),
        (
            NOW - 30 * 24 * HOUR,
            MANUAL_MAX_DURATION_S + 1,
            "duration_s",
        ),
        (NOW - HOUR, -1, "duration_s"),
        (NOW - HOUR, i64::MIN, "duration_s"),
        (NOW - HOUR, i64::MAX, "duration_s"),
        // Before 2000-01-01T00:00:00Z.
        (MANUAL_EARLIEST_START - 1, 1, "started_at"),
        (i64::MIN, 1, "started_at"),
        // started_at + duration overflows i64.
        (i64::MAX, 1, "started_at"),
        (i64::MAX - 500, 1, "started_at"),
        (
            i64::MAX - MANUAL_MAX_DURATION_S * 1000 + 1,
            MANUAL_MAX_DURATION_S,
            "started_at",
        ),
        // Ends 1 ms after now.
        (NOW - 1_000 + 1, 1, "started_at"),
        (NOW, 1, "started_at"),
    ];
    for (started_at, duration_s, expected) in refused {
        let error = rig
            .add(started_at, duration_s)
            .await
            .expect_err(&format!("{started_at} + {duration_s} s"));
        assert_eq!(error.code(), "validation.invalid", "{error:?}");
        assert_eq!(field(&error).as_deref(), Some(expected), "{error:?}");
    }
    assert!(rig.games_changed().is_empty());

    // 1 s that ends exactly now.
    let one = rig.add(NOW - 1_000, 1).await.expect("1 s ending now");
    assert_eq!(one.ended_at, Some(NOW));
    // 7 days.
    let week = rig
        .add(
            NOW - HOUR - MANUAL_MAX_DURATION_S * 1000,
            MANUAL_MAX_DURATION_S,
        )
        .await
        .expect("7 days");
    assert_eq!(week.ended_at, Some(NOW - HOUR));
    // The first moment of 2000.
    rig.add(MANUAL_EARLIEST_START, 1).await.expect("2000-01-01");
    assert_eq!(rig.games_changed().len(), 3);
    assert_eq!(
        rig.total_seconds(rig.game).await,
        1 + MANUAL_MAX_DURATION_S + 1
    );
}

#[tokio::test]
async fn adding_to_a_deleted_or_missing_game_is_refused() {
    let mut rig = rig().await;
    rig.core.games().delete(rig.game).await.expect("delete");
    rig.games_changed();
    let error = rig.add(NOW - HOUR, 60).await.expect_err("deleted");
    assert_eq!(error.code(), "game.not_found");
    let error = rig
        .sessions()
        .add_manual(GameId::generate(), NOW - HOUR, 60)
        .await
        .expect_err("missing");
    assert_eq!(error.code(), "game.not_found");
    // The bounds come first.
    let error = rig.add(NOW, 60).await.expect_err("in the future");
    assert_eq!(error.code(), "validation.invalid");
    assert!(rig.games_changed().is_empty());
}

#[tokio::test]
async fn overlap_edges_with_another_session() {
    let mut rig = rig().await;
    let t = NOW - 10 * HOUR;
    let existing = rig.add(t, 3_600).await.expect("existing");
    rig.games_changed();

    let refused = [
        // Ends 1 ms into it.
        (t - HOUR + 1, 3_600),
        // Starts 1 ms before its end.
        (t + HOUR - 1, 3_600),
        // Inside it.
        (t + 10 * MINUTE, 600),
        // Around it.
        (t - HOUR, 3 * 3_600),
        // The same interval.
        (t, 3_600),
    ];
    for (started_at, duration_s) in refused {
        let error = rig
            .add(started_at, duration_s)
            .await
            .expect_err(&format!("{started_at} + {duration_s} s"));
        assert_eq!(error.code(), "session.overlap");
        assert_eq!(
            overlap(&error),
            (existing.id, t, Some(t + HOUR), SessionSource::Manual)
        );
        let payload = ErrorPayload::from(&error);
        assert_eq!(
            payload.details,
            Some(serde_json::json!({
                "session_id": existing.id.to_string(),
                "started_at": t,
                "ended_at": t + HOUR,
                "source": "manual",
            }))
        );
        assert!(!payload.message.contains('/'), "{}", payload.message);
    }
    assert!(rig.games_changed().is_empty());

    // Touching at either end is no overlap.
    rig.add(t - HOUR, 3_600).await.expect("ends at its start");
    rig.add(t + HOUR, 3_600).await.expect("starts at its end");
    assert_eq!(rig.total_seconds(rig.game).await, 3 * 3_600);
}

#[tokio::test]
async fn imported_and_tracked_sessions_block_and_the_first_is_named() {
    let rig = rig().await;
    let t = NOW - 10 * HOUR;
    let tracked = insert_session(
        &rig.core,
        rig.game,
        t + HOUR,
        Some(t + 2 * HOUR),
        SessionSource::Tracked,
    )
    .await;
    let imported = insert_session(
        &rig.core,
        rig.game,
        t,
        Some(t + 30 * MINUTE),
        SessionSource::Imported,
    )
    .await;

    // Across both: the imported one starts first.
    let error = rig.add(t, 3 * 3_600).await.expect_err("both");
    assert_eq!(
        overlap(&error),
        (imported, t, Some(t + 30 * MINUTE), SessionSource::Imported)
    );
    let error = rig.add(t + 90 * MINUTE, 60).await.expect_err("tracked");
    assert_eq!(
        overlap(&error),
        (
            tracked,
            t + HOUR,
            Some(t + 2 * HOUR),
            SessionSource::Tracked
        )
    );
    // The gap between them is free.
    rig.add(t + 30 * MINUTE, 1_800).await.expect("the gap");
}

#[tokio::test]
async fn another_game_at_the_same_time_does_not_block() {
    let rig = rig().await;
    let other = insert_game(&rig.core, "Other").await;
    insert_session(
        &rig.core,
        other,
        NOW - 2 * HOUR,
        None,
        SessionSource::Tracked,
    )
    .await;
    insert_session(
        &rig.core,
        other,
        NOW - 5 * HOUR,
        Some(NOW - 3 * HOUR),
        SessionSource::Manual,
    )
    .await;
    rig.sessions()
        .unwritten()
        .lock()
        .push(crate::tracker::UnwrittenSession {
            session_id: SessionId::generate(),
            game_id: other,
            started_at: NOW - HOUR,
            ended_at: None,
        });
    rig.add(NOW - 5 * HOUR, 5 * 3_600)
        .await
        .expect("other game's sessions do not count");
}

#[tokio::test]
async fn a_running_row_counts_up_to_now() {
    let rig = rig().await;
    let running = insert_session(
        &rig.core,
        rig.game,
        NOW - HOUR,
        None,
        SessionSource::Tracked,
    )
    .await;
    let error = rig.add(NOW - 30 * MINUTE, 60).await.expect_err("inside");
    assert_eq!(
        overlap(&error),
        (running, NOW - HOUR, None, SessionSource::Tracked)
    );
    let payload = ErrorPayload::from(&error);
    assert_eq!(
        payload.details.as_ref().map(|d| d["ended_at"].clone()),
        Some(serde_json::Value::Null)
    );
    // Ends 1 ms after it started.
    let error = rig
        .add(NOW - HOUR - 3_600_000 + 1, 3_600)
        .await
        .expect_err("1 ms");
    assert_eq!(error.code(), "session.overlap");
    // Ends exactly when it started.
    rig.add(NOW - 2 * HOUR, 3_600).await.expect("touching");
}

#[tokio::test]
async fn the_trackers_unwritten_sessions_block() {
    let rig = rig().await;
    let running = SessionId::generate();
    let ending = SessionId::generate();
    {
        let mut list = rig.sessions().unwritten().lock();
        // Not written yet: shorter than the minimum so far.
        list.push(crate::tracker::UnwrittenSession {
            session_id: running,
            game_id: rig.game,
            started_at: NOW - 5 * MINUTE,
            ended_at: None,
        });
        // Ended, with its end (or start) waiting in the tracker's retry queue.
        list.push(crate::tracker::UnwrittenSession {
            session_id: ending,
            game_id: rig.game,
            started_at: NOW - 3 * HOUR,
            ended_at: Some(NOW - 2 * HOUR),
        });
    }
    let error = rig
        .add(NOW - 10 * MINUTE, 6 * 60)
        .await
        .expect_err("running");
    assert_eq!(
        overlap(&error),
        (running, NOW - 5 * MINUTE, None, SessionSource::Tracked)
    );
    let error = rig
        .add(NOW - 2 * HOUR - MINUTE, 120)
        .await
        .expect_err("queued");
    assert_eq!(
        overlap(&error),
        (
            ending,
            NOW - 3 * HOUR,
            Some(NOW - 2 * HOUR),
            SessionSource::Tracked
        )
    );
    // A row before both: the first by start is named, whichever side it is on.
    let row = insert_session(
        &rig.core,
        rig.game,
        NOW - 4 * HOUR,
        Some(NOW - 3 * HOUR - 30 * MINUTE),
        SessionSource::Manual,
    )
    .await;
    let error = rig.add(NOW - 5 * HOUR, 5 * 3_600).await.expect_err("all");
    assert_eq!(overlap(&error).0, row);
    // Touching both is fine.
    rig.add(NOW - 2 * HOUR, 3_600).await.expect("between");
    rig.add(NOW - 3 * HOUR - 30 * MINUTE, 1_800)
        .await
        .expect("between the row and the queued one");
    // The list lock is free again.
    assert_eq!(rig.sessions().unwritten().snapshot().len(), 2);
}

#[tokio::test]
async fn deleting_sessions() {
    let mut rig = rig().await;
    let manual = rig.add(NOW - 10 * HOUR, 3_600).await.expect("manual");
    let tracked = insert_session(
        &rig.core,
        rig.game,
        NOW - 8 * HOUR,
        Some(NOW - 7 * HOUR),
        SessionSource::Tracked,
    )
    .await;
    let imported = insert_session(
        &rig.core,
        rig.game,
        NOW - 20 * HOUR,
        Some(NOW - 19 * HOUR),
        SessionSource::Imported,
    )
    .await;
    sqlx::query("UPDATE game SET imported_seconds = 500 WHERE id = ?1")
        .bind(rig.game)
        .execute(rig.core.pool())
        .await
        .expect("imported seconds");
    let running = insert_session(
        &rig.core,
        rig.game,
        NOW - HOUR,
        None,
        SessionSource::Tracked,
    )
    .await;
    rig.games_changed();
    assert_eq!(rig.total_seconds(rig.game).await, 3 * 3_600 + 500);

    let error = rig.sessions().delete(running).await.expect_err("running");
    assert_eq!(error.code(), "session.running");
    assert_eq!(
        ErrorPayload::from(&error).details,
        Some(serde_json::json!({ "id": running.to_string() }))
    );
    assert!(rig.sessions().get(running).await.is_ok());

    let unknown = SessionId::generate();
    let error = rig.sessions().delete(unknown).await.expect_err("unknown");
    assert_eq!(error.code(), "session.not_found");
    // An unwritten session has no row.
    let unwritten = SessionId::generate();
    rig.sessions()
        .unwritten()
        .lock()
        .push(crate::tracker::UnwrittenSession {
            session_id: unwritten,
            game_id: rig.game,
            started_at: NOW - MINUTE,
            ended_at: None,
        });
    let error = rig
        .sessions()
        .delete(unwritten)
        .await
        .expect_err("unwritten");
    assert_eq!(error.code(), "session.not_found");
    assert!(rig.games_changed().is_empty());

    for id in [manual.id, tracked, imported] {
        rig.sessions().delete(id).await.expect("delete");
        assert_eq!(
            rig.sessions().get(id).await.expect_err("gone").code(),
            "session.not_found"
        );
        assert_eq!(rig.games_changed(), vec![vec![rig.game]]);
    }
    // The imported time is gone; `imported_seconds` does not take it over.
    assert_eq!(rig.total_seconds(rig.game).await, 500);
    // Deleting twice: not found.
    assert_eq!(
        rig.sessions()
            .delete(manual.id)
            .await
            .expect_err("twice")
            .code(),
        "session.not_found"
    );
}

#[tokio::test]
async fn sessions_of_a_deleted_game_can_be_listed_and_deleted() {
    let mut rig = rig().await;
    let session = rig.add(NOW - HOUR, 60).await.expect("add");
    rig.core
        .games()
        .delete(rig.game)
        .await
        .expect("delete game");
    rig.games_changed();
    assert_eq!(
        rig.sessions()
            .list(rig.game, None)
            .await
            .expect("list")
            .len(),
        1
    );
    rig.sessions().delete(session.id).await.expect("delete");
    assert_eq!(rig.games_changed(), vec![vec![rig.game]]);
    assert!(
        rig.sessions()
            .list(rig.game, None)
            .await
            .expect("list")
            .is_empty()
    );
}

#[tokio::test]
async fn the_list_pages_back_with_the_running_session_first() {
    let rig = rig().await;
    let other = insert_game(&rig.core, "Other").await;
    insert_session(
        &rig.core,
        other,
        NOW - HOUR,
        Some(NOW),
        SessionSource::Manual,
    )
    .await;
    assert_eq!(
        rig.sessions()
            .list(GameId::generate(), None)
            .await
            .expect_err("unknown game")
            .code(),
        "game.not_found"
    );
    assert!(
        rig.sessions()
            .list(rig.game, None)
            .await
            .expect("empty")
            .is_empty()
    );

    // 205 ended sessions of a minute each, an hour apart, then a running one.
    let ended: Vec<Timestamp> = (0..205).map(|i| NOW - (300 - i) * HOUR).collect();
    for &start in &ended {
        insert_session(
            &rig.core,
            rig.game,
            start,
            Some(start + MINUTE),
            SessionSource::Tracked,
        )
        .await;
    }
    let running = insert_session(
        &rig.core,
        rig.game,
        NOW - HOUR,
        None,
        SessionSource::Tracked,
    )
    .await;

    let page = rig.sessions().list(rig.game, None).await.expect("page 1");
    assert_eq!(page.len(), 200);
    assert_eq!(page[0].id, running);
    assert_eq!(page[0].ended_at, None);
    let starts: Vec<Timestamp> = page[1..].iter().map(|s| s.started_at).collect();
    let newest: Vec<Timestamp> = ended.iter().rev().take(199).copied().collect();
    assert_eq!(starts, newest);
    assert!(page.iter().all(|s| s.game_id == rig.game));

    let before = page.last().map(|s| s.started_at);
    let page = rig.sessions().list(rig.game, before).await.expect("page 2");
    let starts: Vec<Timestamp> = page.iter().map(|s| s.started_at).collect();
    let rest: Vec<Timestamp> = ended.iter().rev().skip(199).copied().collect();
    assert_eq!(starts, rest);
    assert_eq!(page.len(), 6);

    // `before` the running session's start leaves it out.
    let page = rig
        .sessions()
        .list(rig.game, Some(NOW - HOUR))
        .await
        .expect("before the running one");
    assert!(page.iter().all(|s| s.ended_at.is_some()));
    assert_eq!(page.len(), 200);
    // Nothing before the first.
    assert!(
        rig.sessions()
            .list(rig.game, Some(ended[0]))
            .await
            .expect("before all")
            .is_empty()
    );
}

/// A small seeded generator (xorshift), so the property test needs no new dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A value in `0..n`.
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn range(&mut self, from: i64, to: i64) -> i64 {
        let span = u64::try_from(to - from).unwrap_or(1).max(1);
        from + i64::try_from(self.below(span)).unwrap_or(0)
    }
}

/// ADR 0025 § The invariant: after random adds and deletes, `game_totals.total_seconds` equals
/// the milliseconds of the ended sessions, summed and divided by 1000, plus `imported_seconds`;
/// and no two sessions of the game overlap.
#[tokio::test]
async fn totals_stay_the_sum_of_the_ended_sessions_after_random_adds_and_deletes() {
    let rig = rig().await;
    sqlx::query("UPDATE game SET imported_seconds = 12345 WHERE id = ?1")
        .bind(rig.game)
        .execute(rig.core.pool())
        .await
        .expect("imported seconds");
    let window = 20 * 24 * HOUR;
    let (mut added, mut refused, mut deleted) = (0, 0, 0);
    for seed in [1_u64, 0x9e37_79b9_7f4a_7c15, 42] {
        let mut rng = Rng(seed);
        for _ in 0..150 {
            let roll = rng.below(10);
            if roll < 5 {
                let start = rng.range(NOW - window, NOW);
                let duration = match rng.below(20) {
                    0 => rng.range(-10, 1),
                    1 => MANUAL_MAX_DURATION_S + 1,
                    _ => rng.range(1, 6 * 3_600),
                };
                match rig.add(start, duration).await {
                    Ok(_) => added += 1,
                    Err(error) => {
                        refused += 1;
                        assert!(
                            matches!(
                                error.code().as_str(),
                                "session.overlap" | "validation.invalid"
                            ),
                            "{error:?}"
                        );
                    }
                }
            } else if roll < 7 {
                // A tracked or imported row with a millisecond length, checked by hand.
                let start = rng.range(NOW - window, NOW - HOUR);
                let end = start + rng.range(1, 2 * HOUR);
                let free = rig
                    .sessions()
                    .list(rig.game, None)
                    .await
                    .expect("list")
                    .iter()
                    .all(|s| !overlaps(start, Some(end), s.started_at, s.ended_at));
                if free {
                    let source = if rng.below(2) == 0 {
                        SessionSource::Tracked
                    } else {
                        SessionSource::Imported
                    };
                    insert_session(&rig.core, rig.game, start, Some(end), source).await;
                }
            } else {
                let all: Vec<Session> = sqlx::query_as(concat!(
                    "SELECT ",
                    session_columns!(),
                    " FROM game_session ORDER BY id"
                ))
                .fetch_all(rig.core.pool())
                .await
                .expect("all");
                if !all.is_empty() {
                    let len = u64::try_from(all.len()).unwrap_or(1);
                    let i = usize::try_from(rng.below(len)).unwrap_or(0);
                    rig.sessions().delete(all[i].id).await.expect("delete");
                    deleted += 1;
                }
            }

            let all: Vec<Session> = sqlx::query_as(concat!(
                "SELECT ",
                session_columns!(),
                " FROM game_session WHERE game_id = ?1"
            ))
            .bind(rig.game)
            .fetch_all(rig.core.pool())
            .await
            .expect("all");
            let ms: i64 = all
                .iter()
                .filter_map(|s| s.ended_at.map(|e| e - s.started_at))
                .sum();
            assert_eq!(rig.total_seconds(rig.game).await, ms / 1000 + 12_345);
            for (i, a) in all.iter().enumerate() {
                for b in &all[i + 1..] {
                    assert!(
                        !overlaps(a.started_at, a.ended_at, b.started_at, b.ended_at),
                        "{a:?} overlaps {b:?}"
                    );
                }
            }
        }
    }
    // The run did exercise every branch.
    assert!(
        added > 50 && refused > 20 && deleted > 50,
        "{added} {refused} {deleted}"
    );
}

#[test]
fn the_overlap_rule_is_half_open() {
    // [10, 20) against others.
    assert!(!overlaps(10, Some(20), 20, Some(30)));
    assert!(!overlaps(10, Some(20), 0, Some(10)));
    assert!(overlaps(10, Some(20), 19, Some(30)));
    assert!(overlaps(10, Some(20), 0, Some(11)));
    assert!(overlaps(10, Some(20), 12, Some(15)));
    assert!(overlaps(10, Some(20), 0, Some(30)));
    // Open ends.
    assert!(overlaps(10, Some(20), 19, None));
    assert!(!overlaps(10, Some(20), 20, None));
    assert!(overlaps(10, None, 0, Some(11)));
    assert!(overlaps(10, None, 100, None));
}
