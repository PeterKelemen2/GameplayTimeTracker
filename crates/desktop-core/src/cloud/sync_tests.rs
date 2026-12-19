//! The sync worker, the identify flow, the backfill and the SGDB fallback, against the fake
//! server of [`super::fake_server`]. The worker's schedule is tested with a fake runner on tokio's
//! paused clock; everything that talks to the server runs on the real clock.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use protocol::SgdbGame;
use uuid::Uuid;

use super::fake_server::{Browser, FakeServer, FakeUi, RefreshMode};
use super::http::ClientLimits;
use super::loopback::LoopbackLimits;
use super::outbox::Jitter;
use super::service::Timing;
use super::sync::{RunOutcome, RunReport, Runner, SyncTiming, Trigger, worker_loop};
use super::{
    AccountStatus, BackfillChoice, Cloud, CloudAccount, GameCandidates, MapChoice, OutboxKind,
    SessionSync, accounts, mapping, outbox, rejections,
};
use crate::Core;
use crate::db::testing::{insert_game, outbox_rows};
use crate::events::CoreEvent;
use crate::ids::{GameId, SessionId};

/// Always the middle: no jitter.
struct Fixed;

impl Jitter for Fixed {
    fn unit(&self) -> f64 {
        0.5
    }
}

fn timing() -> Timing {
    Timing {
        client: ClientLimits {
            timeout: Duration::from_secs(5),
            max_body: 64 * 1024,
        },
        loopback: LoopbackLimits {
            lifetime: Duration::from_secs(15),
            read_timeout: Duration::from_secs(2),
            ..LoopbackLimits::default()
        },
        refresh_window: Duration::from_secs(2),
        refresh_retry_delay: Duration::from_millis(50),
        access_margin: Duration::from_secs(60),
        pending_lifetime: Duration::from_secs(600),
        sync: SyncTiming {
            debounce: Duration::from_millis(300),
            tick: Duration::from_secs(3600),
            proxy_info_ttl: Duration::from_secs(600),
        },
    }
}

async fn setup() -> (Core, Cloud, FakeServer) {
    let core = Core::open_temporary().await.expect("core");
    let cloud = Cloud::with_jitter(
        core.pool().clone(),
        core.local_user_id(),
        core.events().clone(),
        core.secrets().clone(),
        timing(),
        Arc::new(Fixed),
    );
    (core, cloud, FakeServer::start().await)
}

async fn connect(cloud: &Cloud, server: &FakeServer) {
    let ui = FakeUi::new(server, true, Browser::Approve);
    cloud
        .connect_begin(&server.url, "PC", &ui)
        .await
        .expect("connect");
}

async fn account(core: &Core) -> CloudAccount {
    let mut conn = core.pool().acquire().await.expect("acquire");
    accounts::current(&mut conn)
        .await
        .expect("current")
        .expect("account")
}

async fn game(core: &Core, name: &str, sgdb_id: Option<i64>) -> GameId {
    let id = insert_game(core, name).await;
    sqlx::query("UPDATE game SET sgdb_id = ?2 WHERE id = ?1")
        .bind(id)
        .bind(sgdb_id)
        .execute(core.pool())
        .await
        .expect("sgdb");
    id
}

async fn sgdb_of(core: &Core, id: GameId) -> Option<i64> {
    sqlx::query_scalar("SELECT sgdb_id FROM game WHERE id = ?1")
        .bind(id)
        .fetch_one(core.pool())
        .await
        .expect("sgdb")
}

async fn mapped(core: &Core, id: GameId) -> Option<Uuid> {
    let mut conn = core.pool().acquire().await.expect("acquire");
    let account = accounts::current(&mut conn)
        .await
        .expect("current")
        .expect("account");
    mapping::get(&mut conn, account.id, id)
        .await
        .expect("mapping")
        .map(|m| m.remote_user_game_id)
}

/// A tracked session of 30 minutes, the `n`th of a row that starts a day ago, 40 minutes apart.
async fn play(core: &Core, game: GameId, n: i64) -> SessionId {
    let now = crate::db::now();
    let start = now - 24 * 3_600_000 + n * 40 * 60_000;
    let session = core
        .sessions()
        .start_tracked(SessionId::generate(), game, start, start)
        .await
        .expect("start");
    core.sessions()
        .close(session.id, start + 30 * 60_000)
        .await
        .expect("close");
    session.id
}

/// `(attempts, next_attempt_at)` of the outbox row.
async fn row_state(core: &Core, kind: OutboxKind, entity: Uuid) -> Option<(i64, i64)> {
    sqlx::query_as(
        "SELECT attempts, next_attempt_at FROM sync_outbox WHERE kind = ?1 AND entity_id = ?2",
    )
    .bind(kind)
    .bind(entity)
    .fetch_optional(core.pool())
    .await
    .expect("row")
}

async fn run(cloud: &Cloud) -> RunReport {
    cloud.run(Trigger::Tick).await
}

// The schedule.

/// A runner that records its triggers.
#[derive(Clone, Default)]
struct FakeRunner {
    runs: Arc<Mutex<Vec<(Trigger, tokio::time::Instant)>>>,
    written: Arc<AtomicUsize>,
    wake: Arc<Mutex<Option<Duration>>>,
}

impl FakeRunner {
    fn runs(&self) -> Vec<Trigger> {
        self.runs
            .lock()
            .expect("lock")
            .iter()
            .map(|(t, _)| *t)
            .collect()
    }
}

impl Runner for FakeRunner {
    async fn run(&self, trigger: Trigger) -> Option<Option<Duration>> {
        self.runs
            .lock()
            .expect("lock")
            .push((trigger, tokio::time::Instant::now()));
        Some(self.wake.lock().expect("lock").take())
    }

    async fn written(&self) {
        self.written.fetch_add(1, Ordering::SeqCst);
    }
}

fn schedule() -> SyncTiming {
    SyncTiming {
        debounce: Duration::from_secs(5),
        tick: Duration::from_secs(600),
        proxy_info_ttl: Duration::from_secs(600),
    }
}

#[tokio::test(start_paused = true)]
async fn the_worker_runs_at_start_and_debounces_outbox_writes_into_one_run() {
    let runner = FakeRunner::default();
    let signal = Arc::new(tokio::sync::Notify::new());
    let start = tokio::time::Instant::now();
    let task = tokio::spawn(worker_loop(runner.clone(), Arc::clone(&signal), schedule()));
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(runner.runs(), vec![Trigger::Start]);

    // Three writes within a second: one run, 5 s after the first.
    for _ in 0..3 {
        signal.notify_one();
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    assert_eq!(runner.runs(), vec![Trigger::Start]);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(runner.runs(), vec![Trigger::Start, Trigger::Outbox]);
    let at = runner.runs.lock().expect("lock")[1].1 - start;
    assert!(
        at >= Duration::from_secs(5) && at < Duration::from_millis(5100),
        "{at:?}"
    );
    assert_eq!(runner.written.load(Ordering::SeqCst), 3);

    // Quiet: nothing more until the tick.
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(runner.runs().len(), 2);
    task.abort();
}

#[tokio::test(start_paused = true)]
async fn the_worker_runs_every_10_minutes_and_when_a_backoff_ends() {
    let runner = FakeRunner::default();
    *runner.wake.lock().expect("lock") = Some(Duration::from_secs(30));
    let signal = Arc::new(tokio::sync::Notify::new());
    let task = tokio::spawn(worker_loop(runner.clone(), signal, schedule()));
    tokio::time::sleep(Duration::from_secs(29)).await;
    assert_eq!(runner.runs(), vec![Trigger::Start]);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(runner.runs(), vec![Trigger::Start, Trigger::Due]);
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(
        runner.runs(),
        vec![Trigger::Start, Trigger::Due, Trigger::Tick]
    );
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(runner.runs().len(), 4);
    task.abort();
}

#[tokio::test(start_paused = true)]
async fn the_worker_stops_when_the_service_is_gone() {
    struct Gone;
    impl Runner for Gone {
        async fn run(&self, _: Trigger) -> Option<Option<Duration>> {
            None
        }
        async fn written(&self) {}
    }
    let signal = Arc::new(tokio::sync::Notify::new());
    tokio::time::timeout(
        Duration::from_secs(1),
        worker_loop(Gone, signal, schedule()),
    )
    .await
    .expect("the loop ends");
}

#[tokio::test]
async fn one_run_at_a_time() {
    let (core, cloud, server) = setup().await;
    let g = game(&core, "Hades", Some(100)).await;
    connect(&cloud, &server).await;
    for n in 0..3 {
        play(&core, g, n).await;
    }
    server.with(|s| s.data_delay = Duration::from_millis(150));
    let (a, b, c) = tokio::join!(
        cloud.run(Trigger::Manual),
        cloud.run(Trigger::Manual),
        cloud.run(Trigger::Manual)
    );
    for report in [a, b, c] {
        assert!(
            matches!(report.outcome, RunOutcome::Done { errors: false }),
            "{report:?}"
        );
    }
    assert_eq!(server.with(|s| s.max_in_flight), 1);
    assert_eq!(server.with(|s| s.count("batch")), 1);
    assert_eq!(server.with(|s| s.stored.len()), 3);
}

#[tokio::test]
async fn the_started_worker_coalesces_writes_and_emits_pending_counts() {
    let (core, cloud, server) = setup().await;
    let g = game(&core, "Hades", Some(100)).await;
    connect(&cloud, &server).await;
    let mut events = core.events().subscribe();
    cloud.start_sync();
    // The start run maps the game. Wait for the event that ends it (nothing pending, a sync
    // time), so that it cannot land among the events of the writes below.
    loop {
        let event = tokio::time::timeout(Duration::from_secs(3), events.recv())
            .await
            .expect("the start run ends")
            .expect("recv");
        if let CoreEvent::CloudSyncChanged(changed) = event
            && changed.pending == 0
            && changed.last_synced_at.is_some()
        {
            break;
        }
    }
    assert!(mapped(&core, g).await.is_some());
    while events.try_recv().is_ok() {}

    let calls_before = server.with(|s| s.count("batch"));
    for n in 0..3 {
        play(&core, g, n).await;
    }
    // The writes tell the UI the new number at once (signals that come while the worker is
    // busy coalesce); one run after the debounce sends the three, and says so.
    let mut pendings = Vec::new();
    let last = loop {
        let event = tokio::time::timeout(Duration::from_secs(3), events.recv())
            .await
            .expect("event")
            .expect("recv");
        if let CoreEvent::CloudSyncChanged(changed) = event {
            if changed.pending == 0 {
                // A late event of the start run says the same; only the run that sends the
                // writes ends the wait.
                if pendings.is_empty() {
                    continue;
                }
                break changed;
            }
            pendings.push(changed.pending);
        }
    };
    assert_eq!(pendings.last(), Some(&3), "{pendings:?}");
    assert!(last.last_synced_at.is_some());
    assert_eq!(last.status, Some(AccountStatus::Active));
    assert_eq!(last.last_error, None);
    assert_eq!(server.with(|s| s.count("batch")) - calls_before, 1);
    assert_eq!(server.with(|s| s.stored.len()), 3);
    cloud.stop_sync();
}

// A run.

#[tokio::test]
async fn resolve_answers_map_ask_or_reject() {
    let (core, cloud, server) = setup().await;
    let hades = game(&core, "Hades", Some(100)).await;
    let homebrew = game(&core, "Homebrew", None).await;
    let unknown = game(&core, "Made up", Some(999)).await;
    let deleted = game(&core, "Old", Some(300)).await;
    sqlx::query("UPDATE game SET is_deleted = 1 WHERE id = ?1")
        .bind(deleted)
        .execute(core.pool())
        .await
        .expect("delete");
    server.with(|s| {
        s.sgdb_unknown.insert(999);
        s.add_user_game("Homebrew Deluxe", None);
    });
    connect(&cloud, &server).await;
    // The pairing queued the three games that are not deleted.
    assert_eq!(outbox_rows(&core).await.len(), 3);

    let report = run(&cloud).await;
    assert_eq!(report.outcome, RunOutcome::Done { errors: false });
    let sent = server.with(|s| s.resolve_requests.clone());
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].games.len(), 3);
    assert!(
        sent[0]
            .games
            .iter()
            .all(|g| g.local_game_id != deleted.as_uuid())
    );

    let hades_ug = server.with(|s| s.mappings[&hades.as_uuid()]);
    assert_eq!(mapped(&core, hades).await, Some(hades_ug));
    assert_eq!(mapped(&core, homebrew).await, None);
    assert_eq!(mapped(&core, unknown).await, None);
    assert!(outbox_rows(&core).await.is_empty());
    let id = account(&core).await.id;
    let mut conn = core.pool().acquire().await.expect("acquire");
    let refused = rejections::list(&mut conn, id).await.expect("rejections");
    drop(conn);
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].entity_id, unknown.as_uuid());
    assert_eq!(refused[0].code, "games.sgdb_unknown");
    assert_eq!(refused[0].kind, OutboxKind::GameResolve);

    // Needs identifying: not deleted, not mapped, nothing queued.
    let names: Vec<String> = cloud
        .games_unidentified()
        .await
        .expect("list")
        .into_iter()
        .map(|g| g.name)
        .collect();
    assert_eq!(names, vec!["Homebrew".to_owned(), "Made up".to_owned()]);
    let shown = cloud.rejections().await.expect("rejections");
    assert_eq!(shown[0].code, "games.sgdb_unknown");
}

#[tokio::test]
async fn a_mapping_copies_the_sgdb_id_unless_another_game_has_it() {
    let (core, cloud, server) = setup().await;
    let plain = game(&core, "Celeste", None).await;
    let clash = game(&core, "Celeste copy", None).await;
    let owner = game(&core, "Celeste (old)", Some(600)).await;
    sqlx::query("UPDATE game SET is_deleted = 1 WHERE id = ?1")
        .bind(owner)
        .execute(core.pool())
        .await
        .expect("delete");
    server.with(|s| {
        let a = s.add_user_game("Celeste", Some(500));
        let b = s.add_user_game("Celeste", Some(600));
        s.mappings.insert(plain.as_uuid(), a.id);
        s.mappings.insert(clash.as_uuid(), b.id);
    });
    connect(&cloud, &server).await;
    let mut events = core.events().subscribe();
    run(&cloud).await;
    assert_eq!(sgdb_of(&core, plain).await, Some(500));
    assert!(mapped(&core, plain).await.is_some());
    // A deleted game holds 600: the mapping is written, the ID is not copied.
    assert_eq!(sgdb_of(&core, clash).await, None);
    assert!(mapped(&core, clash).await.is_some());
    // The copy queued no new resolve, and the UI hears of it.
    assert!(outbox_rows(&core).await.is_empty());
    let mut changed = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let CoreEvent::GamesChanged(games) = event {
            changed.extend(games.game_ids);
        }
    }
    assert_eq!(changed, vec![plain]);
}

#[tokio::test]
async fn tombstones_go_before_upserts_and_unmapped_sessions_wait() {
    let (core, cloud, server) = setup().await;
    let hades = game(&core, "Hades", Some(100)).await;
    let homebrew = game(&core, "Homebrew", None).await;
    connect(&cloud, &server).await;
    let kept = play(&core, hades, 0).await;
    let gone = play(&core, hades, 1).await;
    core.sessions().delete(gone).await.expect("delete");
    let waiting = play(&core, homebrew, 2).await;

    let report = run(&cloud).await;
    assert_eq!(report.outcome, RunOutcome::Done { errors: false });
    assert_eq!(
        server.with(|s| s.data_calls()),
        vec!["resolve", "delete", "batch"]
    );
    assert_eq!(server.with(|s| s.tombstones.clone()), vec![gone.as_uuid()]);
    let batch = server.with(|s| s.batch_requests.clone());
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].sessions.len(), 1);
    assert_eq!(batch[0].sessions[0].local_session_id, kept.as_uuid());
    assert_eq!(batch[0].sessions[0].local_game_id, hades.as_uuid());
    assert_eq!(
        batch[0].sessions[0].source,
        protocol::SessionSource::Tracked
    );
    // The session of the unidentified game waits, due, with no attempt.
    let (attempts, next) = row_state(&core, OutboxKind::SessionUpsert, waiting.as_uuid())
        .await
        .expect("waits");
    assert_eq!(attempts, 0);
    assert!(next <= crate::db::now());
    assert_eq!(outbox_rows(&core).await.len(), 1);
    // Nothing is sendable, so the next outbox trigger does not call the server.
    let calls = server.with(|s| s.calls.len());
    assert_eq!(
        cloud.run(Trigger::Outbox).await.outcome,
        RunOutcome::Skipped
    );
    assert_eq!(server.with(|s| s.calls.len()), calls);

    // Once identified, the session goes.
    cloud
        .game_map(homebrew, MapChoice::Unidentified)
        .await
        .expect("map");
    run(&cloud).await;
    assert!(outbox_rows(&core).await.is_empty());
    assert_eq!(server.with(|s| s.stored.len()), 2);
}

#[tokio::test]
async fn a_session_that_fails_the_checks_is_refused_without_a_request() {
    let (core, cloud, server) = setup().await;
    let hades = game(&core, "Hades", Some(100)).await;
    connect(&cloud, &server).await;
    let old = SessionId::generate();
    sqlx::query(
        "INSERT INTO game_session (id, game_id, local_user_id, started_at, ended_at, source,
                                   visibility, created_at)
         VALUES (?1, ?2, ?3, 1000, 2000, 'manual', 'private', 0)",
    )
    .bind(old)
    .bind(hades)
    .bind(core.local_user_id())
    .execute(core.pool())
    .await
    .expect("insert");
    let id = account(&core).await.id;
    {
        let mut conn = core.pool().acquire().await.expect("acquire");
        outbox::enqueue(&mut conn, id, OutboxKind::SessionUpsert, old.as_uuid(), 0)
            .await
            .expect("enqueue");
    }
    run(&cloud).await;
    assert_eq!(server.with(|s| s.count("batch")), 0);
    assert!(outbox_rows(&core).await.is_empty());
    let shown = cloud.rejections().await.expect("rejections");
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].code, "sessions.too_old");
    assert_eq!(shown[0].entity_id, old.as_uuid());

    // A refusal by the server is recorded too.
    let refused = play(&core, hades, 0).await;
    server.with(|s| {
        s.refuse_sessions
            .insert(refused.as_uuid(), "sessions.too_long".to_owned())
    });
    run(&cloud).await;
    assert!(outbox_rows(&core).await.is_empty());
    let shown = cloud.rejections().await.expect("rejections");
    assert_eq!(shown.len(), 2);
    assert!(shown.iter().any(|r| r.code == "sessions.too_long"));
}

#[tokio::test]
async fn not_mapped_clears_the_mapping_and_resolves_the_game_again() {
    let (core, cloud, server) = setup().await;
    let hades = game(&core, "Hades", Some(100)).await;
    connect(&cloud, &server).await;
    run(&cloud).await;
    assert!(mapped(&core, hades).await.is_some());
    let session = play(&core, hades, 0).await;
    // The server lost the mapping.
    server.with(|s| s.mappings.clear());
    let report = run(&cloud).await;
    assert_eq!(report.outcome, RunOutcome::Done { errors: false });
    assert_eq!(mapped(&core, hades).await, None);
    assert_eq!(
        row_state(&core, OutboxKind::SessionUpsert, session.as_uuid())
            .await
            .expect("the session waits")
            .0,
        0
    );
    assert!(
        row_state(&core, OutboxKind::GameResolve, hades.as_uuid())
            .await
            .is_some()
    );
    // The next run maps the game and sends the session.
    run(&cloud).await;
    assert!(mapped(&core, hades).await.is_some());
    assert!(outbox_rows(&core).await.is_empty());
    assert!(server.with(|s| s.stored.contains_key(&session.as_uuid())));
}

#[tokio::test]
async fn a_failed_call_backs_off_its_rows_and_the_run_goes_on() {
    let (core, cloud, server) = setup().await;
    let hades = game(&core, "Hades", Some(100)).await;
    connect(&cloud, &server).await;
    run(&cloud).await;
    let synced = account(&core).await.last_synced_at;
    assert!(synced.is_some());
    let session = play(&core, hades, 0).await;
    let deleted = play(&core, hades, 1).await;
    core.sessions().delete(deleted).await.expect("delete");
    server.with(|s| s.fail("delete", 500, "internal", None));
    let before = crate::db::now();
    let report = run(&cloud).await;
    assert_eq!(report.outcome, RunOutcome::Done { errors: true });
    // 30 s × 2^0, no jitter.
    let (attempts, next) = row_state(&core, OutboxKind::SessionDelete, deleted.as_uuid())
        .await
        .expect("row");
    assert_eq!(attempts, 1);
    assert!(
        (before + 30_000..=crate::db::now() + 30_000).contains(&next),
        "{next}"
    );
    // The upserts still went.
    assert!(server.with(|s| s.stored.contains_key(&session.as_uuid())));
    let status = cloud.status().await.expect("status").expect("account");
    assert_eq!(status.last_error.as_deref(), Some("HTTP 500 internal"));
    assert_eq!(status.last_synced_at, synced, "a run with a failed call");
    // The worker looks again when the row is due.
    let wake = report.wake_in.expect("wake");
    assert!(
        wake > Duration::from_secs(25) && wake <= Duration::from_secs(30),
        "{wake:?}"
    );

    // The second failure waits 60 s.
    sqlx::query("UPDATE sync_outbox SET next_attempt_at = 0")
        .execute(core.pool())
        .await
        .expect("due");
    server.with(|s| s.fail("delete", 502, "bad_gateway", None));
    let before = crate::db::now();
    run(&cloud).await;
    let (attempts, next) = row_state(&core, OutboxKind::SessionDelete, deleted.as_uuid())
        .await
        .expect("row");
    assert_eq!(attempts, 2);
    assert!(
        (before + 60_000..=crate::db::now() + 60_000).contains(&next),
        "{next}"
    );
}

#[tokio::test]
async fn the_network_and_retry_after_back_off_the_worker() {
    let (core, cloud, server) = setup().await;
    let hades = game(&core, "Hades", Some(100)).await;
    connect(&cloud, &server).await;
    run(&cloud).await;
    let session = play(&core, hades, 0).await;

    // 429 with Retry-After: the run stops, the rows keep their attempts.
    server.with(|s| s.fail("batch", 429, "rate_limited", Some(90)));
    let report = run(&cloud).await;
    assert_eq!(
        report.outcome,
        RunOutcome::Failed {
            code: "rate_limited".to_owned(),
            retry_in: Duration::from_secs(90),
        }
    );
    assert_eq!(report.wake_in, Some(Duration::from_secs(90)));
    assert_eq!(
        row_state(&core, OutboxKind::SessionUpsert, session.as_uuid())
            .await
            .expect("row")
            .0,
        0
    );
    // While the worker waits, its triggers do nothing.
    let calls = server.with(|s| s.calls.len());
    let skipped = run(&cloud).await;
    assert_eq!(skipped.outcome, RunOutcome::Skipped);
    assert!(skipped.wake_in.expect("wake") <= Duration::from_secs(90));
    assert_eq!(server.with(|s| s.calls.len()), calls);

    // A Retry-After over an hour is cut to an hour; the formula grows with each failed run.
    server.with(|s| s.fail("server-info", 503, "busy", Some(7200)));
    let report = cloud.run(Trigger::Manual).await;
    assert_eq!(
        report.outcome,
        RunOutcome::Failed {
            code: "busy".to_owned(),
            retry_in: Duration::from_secs(3600),
        }
    );

    // No answer at all: 30 s × 2^failures.
    let id = account(&core).await.id;
    {
        let mut conn = core.pool().acquire().await.expect("acquire");
        accounts::set_server_url(&mut conn, id, "http://127.0.0.1:1", 0)
            .await
            .expect("url");
    }
    let report = cloud.run(Trigger::Manual).await;
    assert_eq!(
        report.outcome,
        RunOutcome::Failed {
            code: "cloud.unreachable".to_owned(),
            retry_in: Duration::from_secs(120),
        }
    );
    let status = cloud.status().await.expect("status").expect("account");
    assert_eq!(status.last_error.as_deref(), Some("cloud.unreachable"));

    // A good run ends the backoff.
    {
        let mut conn = core.pool().acquire().await.expect("acquire");
        accounts::set_server_url(&mut conn, id, &server.url, 0)
            .await
            .expect("url");
    }
    assert_eq!(
        cloud.run(Trigger::Manual).await.outcome,
        RunOutcome::Done { errors: false }
    );
    assert!(server.with(|s| s.stored.contains_key(&session.as_uuid())));
    let status = cloud.status().await.expect("status").expect("account");
    assert_eq!(status.last_error, None);
    assert!(status.last_synced_at.is_some());
    assert_eq!(status.pending_changes, 0);
}

#[tokio::test]
async fn an_expired_token_is_refreshed_and_the_call_retried_once() {
    let (core, cloud, server) = setup().await;
    game(&core, "Hades", Some(100)).await;
    connect(&cloud, &server).await;
    server.with(|s| s.expire_next = 1);
    let report = run(&cloud).await;
    assert_eq!(report.outcome, RunOutcome::Done { errors: false });
    assert_eq!(server.with(|s| s.refresh_calls), 1);
    assert_eq!(server.with(|s| s.count("resolve")), 2);
    assert!(outbox_rows(&core).await.is_empty());

    // Expired again after the refresh: one retry only, then the run waits.
    game(&core, "Celeste", Some(200)).await;
    let id = account(&core).await.id;
    {
        let mut conn = core.pool().acquire().await.expect("acquire");
        outbox::games_on_pairing(&mut conn, id, true, 0)
            .await
            .expect("queue");
    }
    server.with(|s| s.expire_next = 2);
    let report = run(&cloud).await;
    assert!(
        matches!(&report.outcome, RunOutcome::Failed { code, .. } if code == "auth.token_expired"),
        "{report:?}"
    );
    assert_eq!(server.with(|s| s.refresh_calls), 2);
    assert_eq!(account(&core).await.status, AccountStatus::Active);
}

#[tokio::test]
async fn an_unknown_token_refreshes_once_and_a_refused_refresh_stops_the_worker() {
    let (core, cloud, server) = setup().await;
    let hades = game(&core, "Hades", Some(100)).await;
    connect(&cloud, &server).await;
    // The server no longer knows the access token: refresh once, retry.
    let access_before = server.with(|s| s.current_access());
    server.with(|s| s.fail("resolve", 401, "auth.unauthenticated", None));
    let report = run(&cloud).await;
    assert_eq!(report.outcome, RunOutcome::Done { errors: false });
    assert_eq!(server.with(|s| s.refresh_calls), 1);
    assert_ne!(server.with(|s| s.current_access()), access_before);

    // A revoked device: the refresh is refused, the account needs a new pairing, the worker
    // stops for it.
    let mut events = core.events().subscribe();
    play(&core, hades, 0).await;
    server.with(|s| {
        s.refresh_mode = RefreshMode::Reject;
        s.fail("batch", 401, "auth.unauthenticated", None);
    });
    let report = run(&cloud).await;
    assert_eq!(
        report.outcome,
        RunOutcome::Stopped("cloud.needs_reauth".to_owned())
    );
    let row = account(&core).await;
    assert_eq!(row.status, AccountStatus::NeedsReauth);
    assert!(
        core.secrets()
            .get(crate::secrets::SecretName::CloudRefresh(row.id))
            .await
            .expect("secret")
            .is_none()
    );
    let mut saw = false;
    while let Ok(event) = events.try_recv() {
        if let CoreEvent::CloudSyncChanged(changed) = event {
            saw |= changed.status == Some(AccountStatus::NeedsReauth);
        }
    }
    assert!(saw, "the UI hears of needs_reauth");
    let calls = server.with(|s| s.calls.len());
    assert_eq!(run(&cloud).await.outcome, RunOutcome::Skipped);
    assert_eq!(server.with(|s| s.calls.len()), calls);
    assert_eq!(
        cloud.sync_now().await.expect_err("reauth").code(),
        "cloud.needs_reauth"
    );
    // The session waits for a new pairing.
    assert_eq!(outbox_rows(&core).await.len(), 1);
}

#[tokio::test]
async fn a_version_mismatch_pauses_and_touches_nothing() {
    let (core, cloud, server) = setup().await;
    game(&core, "Hades", Some(100)).await;
    connect(&cloud, &server).await;
    let rows = outbox_rows(&core).await;
    server.with(|s| s.info.api_version = protocol::API_VERSION + 1);
    let report = run(&cloud).await;
    assert_eq!(
        report.outcome,
        RunOutcome::Paused("cloud.server_too_new".to_owned())
    );
    assert!(server.with(|s| s.data_calls()).is_empty());
    assert_eq!(outbox_rows(&core).await, rows);
    let status = cloud.status().await.expect("status").expect("account");
    assert_eq!(
        status.paused_reason.as_deref(),
        Some("cloud.server_too_new")
    );
    assert_eq!(status.last_synced_at, None);

    // Paused: the worker's triggers do not even ask the server.
    let infos = server.with(|s| s.count("server-info"));
    assert_eq!(run(&cloud).await.outcome, RunOutcome::Skipped);
    assert_eq!(server.with(|s| s.count("server-info")), infos);
    // Sync now checks again.
    cloud.sync_now().await.expect("sync now");
    assert_eq!(server.with(|s| s.count("server-info")), infos + 1);
    assert!(server.with(|s| s.data_calls()).is_empty());
    server.with(|s| s.info.api_version = protocol::API_VERSION);
    cloud.sync_now().await.expect("sync now");
    let status = cloud.status().await.expect("status").expect("account");
    assert_eq!(status.paused_reason, None);
    assert!(status.last_synced_at.is_some());
    assert!(outbox_rows(&core).await.is_empty());
}

// The backfill and the session sync setting.

async fn history(core: &Core) -> (Vec<SessionId>, SessionId) {
    let a = game(core, "Hades", Some(100)).await;
    let b = game(core, "Old", None).await;
    let mut ended = Vec::new();
    for n in 0..3 {
        ended.push(play(core, a, n).await);
    }
    let of_deleted = play(core, b, 5).await;
    sqlx::query("UPDATE game SET is_deleted = 1 WHERE id = ?1")
        .bind(b)
        .execute(core.pool())
        .await
        .expect("delete");
    // A running session is never sent.
    let running = game(core, "Running", None).await;
    core.sessions()
        .start_tracked(
            SessionId::generate(),
            running,
            crate::db::now() - 1000,
            crate::db::now() - 1000,
        )
        .await
        .expect("running");
    (ended, of_deleted)
}

fn upserts(rows: &[(OutboxKind, Uuid)]) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = rows
        .iter()
        .filter(|(kind, _)| *kind == OutboxKind::SessionUpsert)
        .map(|(_, id)| *id)
        .collect();
    ids.sort();
    ids
}

#[tokio::test]
async fn backfill_all_queues_the_ended_sessions_of_games_not_deleted() {
    let (core, cloud, server) = setup().await;
    let (ended, of_deleted) = history(&core).await;
    connect(&cloud, &server).await;
    let status = cloud.status().await.expect("status").expect("account");
    assert_eq!(status.backfill_choice, None, "the UI asks");
    cloud.backfill(BackfillChoice::All).await.expect("backfill");
    let mut expected: Vec<Uuid> = ended.iter().map(SessionId::as_uuid).collect();
    expected.sort();
    let queued = upserts(&outbox_rows(&core).await);
    assert_eq!(queued, expected);
    assert!(!queued.contains(&of_deleted.as_uuid()));
    let status = cloud.status().await.expect("status").expect("account");
    assert_eq!(status.backfill_choice, Some(BackfillChoice::All));
    assert_eq!(status.session_sync, SessionSync::On);
    run(&cloud).await;
    assert_eq!(server.with(|s| s.stored.len()), 3);
}

#[tokio::test]
async fn backfill_from_now_queues_nothing_and_none_turns_session_sync_off() {
    let (core, cloud, server) = setup().await;
    let (ended, _) = history(&core).await;
    connect(&cloud, &server).await;
    cloud
        .backfill(BackfillChoice::FromNow)
        .await
        .expect("from now");
    assert!(upserts(&outbox_rows(&core).await).is_empty());
    let status = cloud.status().await.expect("status").expect("account");
    assert_eq!(status.backfill_choice, Some(BackfillChoice::FromNow));
    assert_eq!(status.session_sync, SessionSync::On);

    // A session that ends now is queued; None drops it and stops queuing.
    let hades = GameId::from_uuid(
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM game WHERE name = 'Hades'")
            .fetch_one(core.pool())
            .await
            .expect("game"),
    );
    play(&core, hades, 10).await;
    assert_eq!(upserts(&outbox_rows(&core).await).len(), 1);
    cloud.backfill(BackfillChoice::None).await.expect("none");
    assert!(upserts(&outbox_rows(&core).await).is_empty());
    let status = cloud.status().await.expect("status").expect("account");
    assert_eq!(status.backfill_choice, Some(BackfillChoice::None));
    assert_eq!(status.session_sync, SessionSync::Off);
    play(&core, hades, 20).await;
    assert!(upserts(&outbox_rows(&core).await).is_empty());
    // Deletes still send tombstones.
    core.sessions().delete(ended[0]).await.expect("delete");
    assert!(
        outbox_rows(&core)
            .await
            .contains(&(OutboxKind::SessionDelete, ended[0].as_uuid()))
    );

    // Upload all history turns it on again and queues every ended session.
    let queued = cloud.upload_history().await.expect("upload");
    assert_eq!(queued, 4);
    assert_eq!(upserts(&outbox_rows(&core).await).len(), 4);
    cloud.set_session_sync(false).await.expect("off");
    assert!(upserts(&outbox_rows(&core).await).is_empty());
    cloud.set_session_sync(true).await.expect("on");
    let status = cloud.status().await.expect("status").expect("account");
    assert_eq!(status.session_sync, SessionSync::On);
}

#[tokio::test]
async fn the_backfill_needs_an_account_that_takes_changes() {
    let (core, cloud, server) = setup().await;
    assert_eq!(
        cloud
            .backfill(BackfillChoice::All)
            .await
            .expect_err("none")
            .code(),
        "cloud.no_account"
    );
    connect(&cloud, &server).await;
    let id = account(&core).await.id;
    {
        let mut conn = core.pool().acquire().await.expect("acquire");
        accounts::set_status(&mut conn, id, AccountStatus::Disconnected, 0)
            .await
            .expect("status");
    }
    assert_eq!(
        cloud.upload_history().await.expect_err("off").code(),
        "cloud.not_connected"
    );
}

// The identify flow.

#[tokio::test]
async fn identify_candidates_user_games_and_the_three_choices() {
    let (core, cloud, server) = setup().await;
    let a = game(&core, "Celeste", None).await;
    let b = game(&core, "Hades", None).await;
    let c = game(&core, "Homebrew", None).await;
    let auto = game(&core, "Portal", Some(400)).await;
    let (celeste, _homebrew) = server.with(|s| {
        (
            s.add_user_game("Celeste", Some(500)),
            s.add_user_game("Homebrew (laptop)", None),
        )
    });
    connect(&cloud, &server).await;
    run(&cloud).await;

    let GameCandidates::NeedsDecision { candidates } =
        cloud.game_candidates(a).await.expect("candidates")
    else {
        panic!("needs a decision");
    };
    assert_eq!(candidates.len(), 3, "{candidates:?}");
    let all = cloud.user_games().await.expect("user games");
    assert_eq!(all.len(), 3);

    // An identified user game: the local game takes its SGDB ID.
    let picked = cloud
        .game_map(
            a,
            MapChoice::UserGame {
                user_game_id: celeste.id,
            },
        )
        .await
        .expect("map");
    assert_eq!(picked.id, celeste.id);
    assert_eq!(mapped(&core, a).await, Some(celeste.id));
    assert_eq!(sgdb_of(&core, a).await, Some(500));

    // An SGDB result.
    let hades = cloud
        .game_map(b, MapChoice::Sgdb { sgdb_id: 700 })
        .await
        .expect("map");
    assert_eq!(hades.sgdb_id, Some(700));
    assert_eq!(sgdb_of(&core, b).await, Some(700));
    assert_eq!(mapped(&core, b).await, Some(hades.id));

    // Keep as unidentified.
    let kept = cloud
        .game_map(c, MapChoice::Unidentified)
        .await
        .expect("map");
    assert_eq!(kept.sgdb_id, None);
    assert_eq!(sgdb_of(&core, c).await, None);
    assert_eq!(mapped(&core, c).await, Some(kept.id));
    let requests = server.with(|s| s.map_requests.clone());
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].0, format!("{}:map", c.as_uuid()));
    assert_eq!(requests[2].1.name, "Homebrew");

    assert!(cloud.games_unidentified().await.expect("list").is_empty());

    // A game the server maps on its own.
    sqlx::query("DELETE FROM game_cloud_mapping WHERE game_id = ?1")
        .bind(auto)
        .execute(core.pool())
        .await
        .expect("unmap");
    let GameCandidates::Mapped { user_game } =
        cloud.game_candidates(auto).await.expect("candidates")
    else {
        panic!("mapped");
    };
    assert_eq!(user_game.sgdb_id, Some(400));
    assert_eq!(mapped(&core, auto).await, Some(user_game.id));
}

#[tokio::test]
async fn identify_errors_name_the_conflict_and_surface_404() {
    let (core, cloud, server) = setup().await;
    let a = game(&core, "Celeste", None).await;
    let other = game(&core, "Celeste (old)", Some(500)).await;
    let taken = server.with(|s| s.add_user_game("Celeste", Some(500)));
    connect(&cloud, &server).await;
    run(&cloud).await;
    let _ = other;

    // Another local game has the SGDB ID: refused before the server moves anything.
    let maps = server.with(|s| s.count("map"));
    let error = cloud
        .game_map(a, MapChoice::Sgdb { sgdb_id: 500 })
        .await
        .expect_err("conflict");
    assert_eq!(error.code(), "game.conflict");
    assert!(error.to_string().contains("Celeste (old)"), "{error}");
    let error = cloud
        .game_map(
            a,
            MapChoice::UserGame {
                user_game_id: taken.id,
            },
        )
        .await
        .expect_err("conflict");
    assert_eq!(error.code(), "game.conflict");
    assert_eq!(server.with(|s| s.count("map")), maps);

    // A user game that is not there (another user's, or deleted).
    let error = cloud
        .game_map(
            a,
            MapChoice::UserGame {
                user_game_id: Uuid::new_v4(),
            },
        )
        .await
        .expect_err("gone");
    assert_eq!(error.code(), "cloud.user_game_not_found");
    // The server's own 404.
    server.with(|s| s.fail("map", 404, "not_found", None));
    let error = cloud
        .game_map(a, MapChoice::Unidentified)
        .await
        .expect_err("404");
    assert_eq!(error.code(), "cloud.user_game_not_found");
    server.with(|s| s.sgdb_unknown.insert(800));
    let error = cloud
        .game_map(a, MapChoice::Sgdb { sgdb_id: 800 })
        .await
        .expect_err("unknown");
    assert_eq!(error.code(), "cloud.sgdb_unknown");
    assert_eq!(
        cloud
            .game_map(a, MapChoice::Sgdb { sgdb_id: 0 })
            .await
            .expect_err("zero")
            .code(),
        "validation.invalid"
    );
    server.with(|s| s.fail("user-games", 429, "rate_limited", Some(12)));
    let error = cloud.user_games().await.expect_err("busy");
    assert_eq!(error.code(), "cloud.rate_limited");
    let payload = crate::error::ErrorPayload::from(error);
    assert_eq!(
        payload.details,
        Some(serde_json::json!({ "retry_after_secs": 12 }))
    );
    assert_eq!(mapped(&core, a).await, None);
}

// The SGDB fallback.

struct KeySgdb;

impl sgdb::SgdbSource for KeySgdb {
    fn search<'a>(&'a self, _term: &'a str) -> sgdb::SgdbFuture<'a, Vec<sgdb::Game>> {
        Box::pin(async {
            Ok(vec![sgdb::Game {
                id: 1,
                name: "From the own key".to_owned(),
                verified: false,
                release_date: None,
            }])
        })
    }
    fn game(&self, id: u64) -> sgdb::SgdbFuture<'_, sgdb::Game> {
        Box::pin(async move {
            Ok(sgdb::Game {
                id,
                name: "From the own key".to_owned(),
                verified: false,
                release_date: None,
            })
        })
    }
    fn assets(
        &self,
        _game_id: u64,
        _kind: sgdb::AssetKind,
    ) -> sgdb::SgdbFuture<'_, Vec<sgdb::Asset>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn download<'a>(
        &'a self,
        _asset: &'a sgdb::Asset,
    ) -> sgdb::SgdbFuture<'a, sgdb::DownloadedImage> {
        Box::pin(async { Err(sgdb::SgdbError::NotFound) })
    }
}

#[tokio::test]
async fn sgdb_search_uses_the_cloud_proxy_then_the_own_key_then_none() {
    let core = Core::open_temporary().await.expect("core");
    let server = FakeServer::start().await;
    core.assets().use_fake_sgdb(Arc::new(KeySgdb));
    // None: no proxy, no key.
    assert_eq!(
        core.assets()
            .sgdb_search("hades")
            .await
            .expect_err("no source")
            .code(),
        "sgdb.no_key"
    );
    // The own key.
    core.secrets()
        .set_sgdb_api_key(crate::secrets::SecretInput::new("abc123".to_owned()))
        .await
        .expect("key");
    let found = core.assets().sgdb_search("hades").await.expect("search");
    assert_eq!(found[0].name, "From the own key");

    // Connected, but the server has no proxy: still the own key.
    connect(core.cloud(), &server).await;
    let found = core.assets().sgdb_search("hades").await.expect("search");
    assert_eq!(found[0].name, "From the own key");
    assert_eq!(server.with(|s| s.count("sgdb-search")), 0);

    // The proxy first.
    server.with(|s| {
        s.info.sgdb_proxy = true;
        s.sgdb_games = vec![SgdbGame {
            id: 5_255_016,
            name: "Hades".to_owned(),
            release_year: Some(2020),
            verified: true,
        }];
    });
    core.cloud().forget_sgdb_proxy_flag();
    let found = core.assets().sgdb_search("hades").await.expect("search");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, 5_255_016);
    assert_eq!(found[0].year, Some(2020));
    assert_eq!(server.with(|s| s.count("sgdb-search")), 1);
    let one = core.assets().sgdb_game(5_255_016).await.expect("game");
    assert_eq!(one.name, "Hades");
    assert_eq!(
        core.assets()
            .sgdb_game(42)
            .await
            .expect_err("unknown")
            .code(),
        "sgdb.not_found"
    );
    // Proxy images are not served: the source says so.
    let proxy = super::CloudSgdb::new(core.cloud().clone());
    assert_eq!(
        sgdb::SgdbSource::assets(&proxy, 1, sgdb::AssetKind::Icon)
            .await
            .expect_err("unsupported")
            .code(),
        "sgdb.unsupported"
    );

    // The admin turned the proxy off: back to the own key.
    server.with(|s| s.info.sgdb_proxy = false);
    let found = core.assets().sgdb_search("hades").await.expect("search");
    assert_eq!(found[0].name, "From the own key");

    // Without a key, a proxy that fails is the error.
    server.with(|s| s.info.sgdb_proxy = true);
    core.cloud().forget_sgdb_proxy_flag();
    core.secrets().clear_sgdb_api_key().await.expect("clear");
    server.with(|s| s.fail("sgdb-search", 503, "sgdb.busy", Some(3)));
    assert_eq!(
        core.assets()
            .sgdb_search("hades")
            .await
            .expect_err("busy")
            .code(),
        "sgdb.rate_limited"
    );
    // A disconnected account has no proxy.
    core.cloud().disconnect().await.expect("disconnect");
    assert_eq!(
        core.assets()
            .sgdb_search("hades")
            .await
            .expect_err("no source")
            .code(),
        "sgdb.no_key"
    );
}

// Tokens.

/// A log writer that keeps everything.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("lock").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Self;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[tokio::test]
async fn no_token_reaches_an_ipc_type_an_event_or_the_log() {
    // The process-wide subscriber, so that every task and thread logs into it (a thread-local
    // one can miss callsites that another test's thread registered first). Other tests' lines
    // land here too; they hold none of this server's tokens either.
    static LOG: std::sync::OnceLock<Captured> = std::sync::OnceLock::new();
    let log = LOG
        .get_or_init(|| {
            let log = Captured::default();
            let subscriber = tracing_subscriber::fmt()
                .with_writer(log.clone())
                .with_env_filter(tracing_subscriber::EnvFilter::new("desktop_core=trace"))
                .with_ansi(false)
                .finish();
            tracing::subscriber::set_global_default(subscriber)
                .expect("the only global subscriber");
            log
        })
        .clone();

    let (core, cloud, server) = setup().await;
    let hades = game(&core, "Hades", Some(100)).await;
    let homebrew = game(&core, "Homebrew", None).await;
    let mut events = core.events().subscribe();
    connect(&cloud, &server).await;
    play(&core, hades, 0).await;
    server.with(|s| {
        s.expire_next = 1;
        s.fail("batch", 401, "auth.unauthenticated", None);
    });
    run(&cloud).await;
    let candidates = cloud.game_candidates(homebrew).await.expect("candidates");
    let user_games = cloud.user_games().await.expect("user games");
    let unidentified = cloud.games_unidentified().await.expect("list");
    let status = cloud.status().await.expect("status").expect("account");
    let rejections = cloud.rejections().await.expect("rejections");
    let mut texts = vec![
        serde_json::to_string(&candidates).expect("json"),
        serde_json::to_string(&user_games).expect("json"),
        serde_json::to_string(&unidentified).expect("json"),
        serde_json::to_string(&status).expect("json"),
        serde_json::to_string(&rejections).expect("json"),
        format!("{candidates:?} {status:?} {cloud:?}"),
    ];
    while let Ok(event) = events.try_recv() {
        texts.push(serde_json::to_string(&event).expect("json"));
    }
    texts.push(String::from_utf8(log.0.lock().expect("lock").clone()).expect("utf-8"));
    assert!(server.with(|s| s.refresh_calls) >= 2);
    let tokens = server.with(|s| s.issued.clone());
    assert!(tokens.len() >= 6);
    for token in &tokens {
        for text in &texts {
            assert!(!text.contains(token.as_str()), "a token leaked: {text}");
        }
    }
    assert!(
        texts.last().expect("log").contains("refreshing once"),
        "the log was captured"
    );
}
