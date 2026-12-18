//! Tests of the cloud repository and of the outbox rows that session writes make (ADR 0047), on
//! real temporary SQLite files. The game writes are tested in `games::tests::deleted`, and the
//! replace import in `transfer::tests::replace`.

use sqlx::SqliteConnection;
use uuid::Uuid;

use super::outbox::{BACKOFF_BASE_MS, BACKOFF_MAX_MS, backoff_ms};
use super::*;
use crate::Core;
use crate::db::testing::{break_outbox, insert_cloud_account, insert_game, outbox_rows};
use crate::ids::{CloudAccountId, GameId, OutboxEntryId, SessionId};
use crate::sessions::MANUAL_EARLIEST_START;

async fn core() -> Core {
    Core::open_temporary().await.expect("open core")
}

fn new_account(url: &str) -> NewCloudAccount {
    NewCloudAccount {
        server_url: url.to_owned(),
        remote_user_id: Uuid::now_v7(),
        remote_device_id: Uuid::now_v7(),
        display_name: "Player".to_owned(),
        plain_http_acknowledged: true,
    }
}

async fn conn(core: &Core) -> sqlx::pool::PoolConnection<sqlx::Sqlite> {
    core.pool().acquire().await.expect("acquire")
}

/// Always the same jitter.
struct Fixed(f64);

impl Jitter for Fixed {
    fn unit(&self) -> f64 {
        self.0
    }
}

async fn active(core: &Core) -> CloudAccountId {
    insert_cloud_account(core, AccountStatus::Active, SessionSync::On).await
}

/// Starts and ends a tracked session.
async fn play(core: &Core, game: GameId, started_at: i64, ended_at: i64) -> SessionId {
    let session = core
        .sessions()
        .start_tracked(SessionId::generate(), game, started_at, started_at)
        .await
        .expect("start");
    core.sessions()
        .close(session.id, ended_at)
        .await
        .expect("close");
    session.id
}

fn upsert(id: SessionId) -> (OutboxKind, Uuid) {
    (OutboxKind::SessionUpsert, id.as_uuid())
}

fn tombstone(id: SessionId) -> (OutboxKind, Uuid) {
    (OutboxKind::SessionDelete, id.as_uuid())
}

async fn session_count(core: &Core) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM game_session")
        .fetch_one(core.pool())
        .await
        .expect("count")
}

// The repository.

#[tokio::test]
async fn an_account_is_written_read_changed_and_deleted() {
    let core = core().await;
    let mut conn = conn(&core).await;
    assert_eq!(accounts::current(&mut conn).await.expect("current"), None);

    let account = accounts::insert(
        &mut conn,
        core.local_user_id(),
        &new_account("https://a.example"),
        100,
    )
    .await
    .expect("insert");
    assert_eq!(account.status, AccountStatus::Active);
    assert_eq!(account.session_sync, SessionSync::On);
    assert!(account.plain_http_acknowledged);
    assert_eq!(account.last_connected_at, Some(100));
    assert_eq!(account.last_synced_at, None);
    assert_eq!(
        accounts::get(&mut conn, account.id).await.expect("get"),
        Some(account.clone())
    );
    assert_eq!(
        accounts::current(&mut conn).await.expect("current"),
        Some(account.clone())
    );

    // One account in M6.
    let error = accounts::insert(
        &mut conn,
        core.local_user_id(),
        &new_account("https://b.example"),
        200,
    )
    .await
    .expect_err("second account");
    assert_eq!(error.code(), "cloud.account_exists");
    assert_eq!(accounts::list(&mut conn).await.expect("list").len(), 1);

    assert!(
        accounts::set_status(&mut conn, account.id, AccountStatus::NeedsReauth, 300)
            .await
            .expect("status")
    );
    assert!(
        accounts::set_session_sync(&mut conn, account.id, SessionSync::Off, 300)
            .await
            .expect("sync")
    );
    assert!(
        accounts::set_last_synced(&mut conn, account.id, 400)
            .await
            .expect("synced")
    );
    let changed = accounts::get(&mut conn, account.id)
        .await
        .expect("get")
        .expect("there");
    assert_eq!(changed.status, AccountStatus::NeedsReauth);
    assert_eq!(changed.session_sync, SessionSync::Off);
    assert_eq!(changed.last_synced_at, Some(400));
    assert_eq!(changed.updated_at, Some(300));

    let pairing = new_account("https://a.example");
    assert!(
        accounts::update_pairing(&mut conn, account.id, &pairing, 500)
            .await
            .expect("pairing")
    );
    let paired = accounts::get(&mut conn, account.id)
        .await
        .expect("get")
        .expect("there");
    assert_eq!(paired.status, AccountStatus::Active);
    assert_eq!(paired.remote_device_id, pairing.remote_device_id);
    assert_eq!(paired.session_sync, SessionSync::Off, "the choice stays");
    assert_eq!(paired.last_connected_at, Some(500));

    assert!(
        accounts::delete(&mut conn, account.id)
            .await
            .expect("delete")
    );
    assert!(
        !accounts::delete(&mut conn, account.id)
            .await
            .expect("again")
    );
    let missing = CloudAccountId::generate();
    assert!(
        !accounts::set_status(&mut conn, missing, AccountStatus::Active, 1)
            .await
            .expect("missing")
    );
    // The row is gone, so a new account can be added.
    accounts::insert(
        &mut conn,
        core.local_user_id(),
        &new_account("https://b.example"),
        600,
    )
    .await
    .expect("insert after delete");
}

#[tokio::test]
async fn a_mapping_is_set_replaced_and_cleared() {
    let core = core().await;
    let account = active(&core).await;
    let game = insert_game(&core, "Game").await;
    let mut conn = conn(&core).await;
    assert_eq!(
        mapping::get(&mut conn, account, game).await.expect("get"),
        None
    );
    let first = Uuid::now_v7();
    mapping::set(&mut conn, account, game, first, 10)
        .await
        .expect("set");
    let second = Uuid::now_v7();
    mapping::set(&mut conn, account, game, second, 20)
        .await
        .expect("replace");
    assert_eq!(
        mapping::get(&mut conn, account, game).await.expect("get"),
        Some(GameMapping {
            cloud_account_id: account,
            game_id: game,
            remote_user_game_id: second,
            mapped_at: 20,
        })
    );
    assert!(
        mapping::clear(&mut conn, account, game)
            .await
            .expect("clear")
    );
    assert!(
        !mapping::clear(&mut conn, account, game)
            .await
            .expect("again")
    );
}

async fn entries(conn: &mut SqliteConnection, account: CloudAccountId) -> Vec<OutboxEntry> {
    let mut all = Vec::new();
    for kind in [
        OutboxKind::GameResolve,
        OutboxKind::SessionDelete,
        OutboxKind::SessionUpsert,
    ] {
        all.extend(
            outbox::due(conn, account, kind, i64::MAX, 1000)
                .await
                .expect("due"),
        );
    }
    all
}

#[tokio::test]
async fn enqueuing_the_same_work_twice_keeps_one_row() {
    let core = core().await;
    let account = active(&core).await;
    let mut conn = conn(&core).await;
    let entity = Uuid::now_v7();
    outbox::enqueue(&mut conn, account, OutboxKind::SessionUpsert, entity, 1_000)
        .await
        .expect("enqueue");
    let [entry] = entries(&mut conn, account).await.try_into().expect("one");
    outbox::mark_attempt(&mut conn, entry.id, "offline", 2_000, &Fixed(0.5))
        .await
        .expect("attempt");

    // Again, later: still one row, with its attempts, and due now.
    outbox::enqueue(&mut conn, account, OutboxKind::SessionUpsert, entity, 3_000)
        .await
        .expect("enqueue again");
    let [again] = entries(&mut conn, account).await.try_into().expect("one");
    assert_eq!(again.id, entry.id);
    assert_eq!(again.attempts, 1);
    assert_eq!(again.created_at, 1_000);
    assert_eq!(again.next_attempt_at, 3_000);
    assert_eq!(again.payload, None);

    // An earlier due time is not moved later.
    outbox::enqueue(&mut conn, account, OutboxKind::SessionUpsert, entity, 9_000)
        .await
        .expect("enqueue later");
    let [later] = entries(&mut conn, account).await.try_into().expect("one");
    assert_eq!(later.next_attempt_at, 3_000);

    // Another kind for the same entity is other work.
    outbox::enqueue(&mut conn, account, OutboxKind::SessionDelete, entity, 9_000)
        .await
        .expect("enqueue delete");
    assert_eq!(
        outbox::count_pending(&mut conn, account)
            .await
            .expect("count"),
        2
    );
}

#[tokio::test]
async fn due_rows_come_oldest_first_by_kind_and_time() {
    let core = core().await;
    let account = active(&core).await;
    let mut conn = conn(&core).await;
    let (a, b, c, d) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    outbox::enqueue(&mut conn, account, OutboxKind::SessionUpsert, b, 200)
        .await
        .expect("b");
    outbox::enqueue(&mut conn, account, OutboxKind::SessionUpsert, a, 100)
        .await
        .expect("a");
    outbox::enqueue(&mut conn, account, OutboxKind::SessionUpsert, c, 5_000)
        .await
        .expect("c");
    outbox::enqueue(&mut conn, account, OutboxKind::GameResolve, d, 50)
        .await
        .expect("d");

    let due = outbox::due(&mut conn, account, OutboxKind::SessionUpsert, 1_000, 10)
        .await
        .expect("due");
    assert_eq!(
        due.iter().map(|e| e.entity_id).collect::<Vec<_>>(),
        vec![a, b]
    );
    let limited = outbox::due(&mut conn, account, OutboxKind::SessionUpsert, 9_000, 2)
        .await
        .expect("due");
    assert_eq!(
        limited.iter().map(|e| e.entity_id).collect::<Vec<_>>(),
        vec![a, b]
    );
    let resolve = outbox::due(&mut conn, account, OutboxKind::GameResolve, 1_000, 10)
        .await
        .expect("due");
    assert_eq!(resolve.len(), 1);
    assert_eq!(resolve[0].kind, OutboxKind::GameResolve);

    // A row that waits for its backoff is not due.
    outbox::mark_attempt(&mut conn, due[0].id, "x", 1_000, &Fixed(0.5))
        .await
        .expect("attempt");
    let due = outbox::due(&mut conn, account, OutboxKind::SessionUpsert, 1_000, 10)
        .await
        .expect("due");
    assert_eq!(due.iter().map(|e| e.entity_id).collect::<Vec<_>>(), vec![b]);

    // Another account's rows are not listed.
    let other = CloudAccountId::generate();
    assert!(
        outbox::due(&mut conn, other, OutboxKind::SessionUpsert, i64::MAX, 10)
            .await
            .expect("due")
            .is_empty()
    );
}

#[test]
fn the_backoff_doubles_from_30_seconds_up_to_an_hour_with_20_percent_jitter() {
    assert_eq!(BACKOFF_BASE_MS, 30_000);
    assert_eq!(BACKOFF_MAX_MS, 3_600_000);
    // No jitter in the middle.
    let expected = [
        30_000, 60_000, 120_000, 240_000, 480_000, 960_000, 1_920_000, 3_600_000, 3_600_000,
    ];
    for (attempts, want) in expected.iter().enumerate() {
        let attempts = i64::try_from(attempts).expect("small");
        assert_eq!(backoff_ms(attempts, 0.5), *want, "attempts {attempts}");
    }
    assert_eq!(backoff_ms(1_000, 0.5), 3_600_000);
    assert_eq!(backoff_ms(i64::MAX, 0.5), 3_600_000);
    // ±20 %.
    assert_eq!(backoff_ms(0, 0.0), 24_000);
    assert_eq!(backoff_ms(0, 1.0), 36_000);
    assert_eq!(backoff_ms(10, 0.0), 2_880_000);
    assert_eq!(backoff_ms(10, 1.0), 4_320_000);
    // Out of range is clamped, and a negative count is the first delay.
    assert_eq!(backoff_ms(0, -5.0), 24_000);
    assert_eq!(backoff_ms(0, 7.0), 36_000);
    assert_eq!(backoff_ms(-1, 0.5), 30_000);
    // The system jitter stays in range.
    for _ in 0..1000 {
        let unit = SystemJitter.unit();
        assert!((0.0..=1.0).contains(&unit), "{unit}");
    }
}

#[tokio::test]
async fn a_failed_attempt_counts_and_waits_for_the_backoff() {
    let core = core().await;
    let account = active(&core).await;
    let mut conn = conn(&core).await;
    outbox::enqueue(
        &mut conn,
        account,
        OutboxKind::SessionDelete,
        Uuid::now_v7(),
        0,
    )
    .await
    .expect("enqueue");
    let [entry] = entries(&mut conn, account).await.try_into().expect("one");

    let next = outbox::mark_attempt(&mut conn, entry.id, "timeout", 1_000, &Fixed(0.5))
        .await
        .expect("first");
    assert_eq!(next, Some(31_000));
    let next = outbox::mark_attempt(&mut conn, entry.id, "timeout", 40_000, &Fixed(1.0))
        .await
        .expect("second");
    assert_eq!(next, Some(40_000 + 72_000));
    let long = "e".repeat(5_000);
    outbox::mark_attempt(&mut conn, entry.id, &long, 200_000, &Fixed(0.0))
        .await
        .expect("third");
    let [entry] = entries(&mut conn, account).await.try_into().expect("one");
    assert_eq!(entry.attempts, 3);
    assert_eq!(entry.next_attempt_at, 200_000 + 96_000);
    assert_eq!(entry.last_error.map(|e| e.chars().count()), Some(1000));

    // A row that is gone.
    assert_eq!(
        outbox::mark_attempt(&mut conn, OutboxEntryId::generate(), "x", 0, &Fixed(0.5))
            .await
            .expect("gone"),
        None
    );
    assert_eq!(
        outbox::delete(&mut conn, &[entry.id, OutboxEntryId::generate()])
            .await
            .expect("delete"),
        1
    );
    assert_eq!(
        outbox::count_pending(&mut conn, account)
            .await
            .expect("count"),
        0
    );
}

#[tokio::test]
async fn rejections_keep_the_newest_200_per_account() {
    let core = core().await;
    let account = active(&core).await;
    let mut conn = conn(&core).await;
    for i in 0..205 {
        rejections::insert(
            &mut conn,
            account,
            OutboxKind::SessionUpsert,
            Uuid::now_v7(),
            "sessions.too_long",
            Some(&format!("number {i}")),
            i,
        )
        .await
        .expect("insert");
    }
    let list = rejections::list(&mut conn, account).await.expect("list");
    assert_eq!(list.len(), 200);
    assert_eq!(list[0].rejected_at, 204, "newest first");
    assert_eq!(list[199].rejected_at, 5, "the oldest five are gone");
    assert_eq!(list[0].message.as_deref(), Some("number 204"));
    assert_eq!(list[0].code, "sessions.too_long");
    assert_eq!(list[0].kind, OutboxKind::SessionUpsert);

    rejections::insert(
        &mut conn,
        account,
        OutboxKind::GameResolve,
        Uuid::now_v7(),
        "",
        None,
        1_000,
    )
    .await
    .expect("empty code");
    let list = rejections::list(&mut conn, account).await.expect("list");
    assert_eq!(list.len(), 200);
    assert_eq!(list[0].code, "unknown");
    assert_eq!(list[0].message, None);
}

#[tokio::test]
async fn forgetting_the_account_drops_its_mappings_outbox_and_rejections() {
    let core = core().await;
    let account = active(&core).await;
    let game = insert_game(&core, "Game").await;
    let mut conn = conn(&core).await;
    mapping::set(&mut conn, account, game, Uuid::now_v7(), 1)
        .await
        .expect("map");
    outbox::enqueue(
        &mut conn,
        account,
        OutboxKind::GameResolve,
        game.as_uuid(),
        1,
    )
    .await
    .expect("enqueue");
    rejections::insert(
        &mut conn,
        account,
        OutboxKind::GameResolve,
        game.as_uuid(),
        "x",
        None,
        1,
    )
    .await
    .expect("reject");
    assert!(accounts::delete(&mut conn, account).await.expect("forget"));
    for table in ["game_cloud_mapping", "sync_outbox", "sync_rejection"] {
        let n: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
                .fetch_one(&mut *conn)
                .await
                .expect("count");
        assert_eq!(n, 0, "{table}");
    }
    // The game stays.
    assert!(core.games().get(game).await.is_ok());
}

// The session writes.

#[tokio::test]
async fn a_tracked_session_goes_into_the_outbox_when_it_ends() {
    let core = core().await;
    active(&core).await;
    let game = insert_game(&core, "Game").await;
    let session = core
        .sessions()
        .start_tracked(SessionId::generate(), game, 1_000, 11_000)
        .await
        .expect("start");
    core.sessions()
        .heartbeat(session.id, 20_000)
        .await
        .expect("heartbeat");
    assert!(outbox_rows(&core).await.is_empty(), "a running session");

    core.sessions()
        .close(session.id, 30_000)
        .await
        .expect("close");
    assert_eq!(outbox_rows(&core).await, vec![upsert(session.id)]);
    // A repeated close writes nothing more.
    core.sessions()
        .close(session.id, 30_000)
        .await
        .expect("close again");
    assert_eq!(outbox_rows(&core).await, vec![upsert(session.id)]);
}

#[tokio::test]
async fn a_session_of_a_deleted_game_is_queued_too() {
    let core = core().await;
    active(&core).await;
    let game = insert_game(&core, "Game").await;
    let session = core
        .sessions()
        .start_tracked(SessionId::generate(), game, 1_000, 11_000)
        .await
        .expect("start");
    core.games().delete(game).await.expect("delete game");
    core.sessions()
        .close(session.id, 30_000)
        .await
        .expect("close");
    assert_eq!(outbox_rows(&core).await, vec![upsert(session.id)]);
}

/// Inserts a running session directly, as a crashed run leaves it.
async fn insert_running(core: &Core, game: GameId, started_at: i64, last: i64) -> SessionId {
    let id = SessionId::generate();
    sqlx::query(
        "INSERT INTO game_session (id, game_id, local_user_id, started_at, last_activity_at,
                                   created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?4)",
    )
    .bind(id)
    .bind(game)
    .bind(core.local_user_id())
    .bind(started_at)
    .bind(last)
    .execute(core.pool())
    .await
    .expect("insert");
    id
}

#[tokio::test]
async fn crash_recovery_queues_the_sessions_it_closes() {
    let core = core().await;
    active(&core).await;
    let a = insert_game(&core, "A").await;
    let b = insert_game(&core, "B").await;
    let closed = insert_running(&core, a, 1_000, 31_000).await;
    let discarded = insert_running(&core, b, 5_000, 5_000).await;

    let recovery = core.sessions().recover_crashed().await.expect("recover");
    assert_eq!(recovery.closed, vec![closed]);
    assert_eq!(recovery.discarded, vec![discarded]);
    // The discarded session ran, so it was never queued: no tombstone either.
    assert_eq!(outbox_rows(&core).await, vec![upsert(closed)]);
}

#[tokio::test]
async fn a_manual_session_is_queued() {
    let core = core().await;
    active(&core).await;
    let game = insert_game(&core, "Game").await;
    let session = core
        .sessions()
        .add_manual(game, MANUAL_EARLIEST_START, 3_600)
        .await
        .expect("add");
    assert_eq!(outbox_rows(&core).await, vec![upsert(session.id)]);
}

#[tokio::test]
async fn a_delete_replaces_the_pending_upsert_with_a_tombstone() {
    let core = core().await;
    active(&core).await;
    let game = insert_game(&core, "Game").await;
    let kept = play(&core, game, 1_000, 2_000).await;
    let deleted = play(&core, game, 3_000, 4_000).await;
    core.sessions().delete(deleted).await.expect("delete");
    let mut expected = vec![upsert(kept), tombstone(deleted)];
    expected.sort_by_key(|(kind, id)| (kind.as_str(), *id));
    assert_eq!(outbox_rows(&core).await, expected);
}

#[tokio::test]
async fn nothing_is_queued_without_an_account() {
    let core = core().await;
    let game = insert_game(&core, "Game").await;
    let session = play(&core, game, 1_000, 2_000).await;
    core.sessions()
        .add_manual(game, MANUAL_EARLIEST_START, 60)
        .await
        .expect("manual");
    core.sessions().delete(session).await.expect("delete");
    assert!(outbox_rows(&core).await.is_empty());
}

#[tokio::test]
async fn a_disconnected_account_gets_only_tombstones() {
    let core = core().await;
    insert_cloud_account(&core, AccountStatus::Disconnected, SessionSync::On).await;
    let game = insert_game(&core, "Game").await;
    let session = play(&core, game, 1_000, 2_000).await;
    let manual = core
        .sessions()
        .add_manual(game, MANUAL_EARLIEST_START, 60)
        .await
        .expect("manual");
    assert!(outbox_rows(&core).await.is_empty());
    core.sessions().delete(session).await.expect("delete");
    core.sessions().delete(manual.id).await.expect("delete");
    let mut expected = vec![tombstone(session), tombstone(manual.id)];
    expected.sort_by_key(|(kind, id)| (kind.as_str(), *id));
    assert_eq!(outbox_rows(&core).await, expected);
}

#[tokio::test]
async fn session_sync_off_queues_no_session_but_tombstones() {
    let core = core().await;
    insert_cloud_account(&core, AccountStatus::Active, SessionSync::Off).await;
    let game = insert_game(&core, "Game").await;
    let session = play(&core, game, 1_000, 2_000).await;
    assert!(outbox_rows(&core).await.is_empty());
    core.sessions().delete(session).await.expect("delete");
    assert_eq!(outbox_rows(&core).await, vec![tombstone(session)]);
}

#[tokio::test]
async fn an_account_that_needs_reauth_keeps_queuing() {
    let core = core().await;
    insert_cloud_account(&core, AccountStatus::NeedsReauth, SessionSync::On).await;
    let game = insert_game(&core, "Game").await;
    let session = play(&core, game, 1_000, 2_000).await;
    assert_eq!(outbox_rows(&core).await, vec![upsert(session)]);
}

// Atomicity: a change whose outbox row cannot be written does not happen.

#[tokio::test]
async fn an_end_that_cannot_be_queued_is_not_written() {
    let core = core().await;
    active(&core).await;
    let game = insert_game(&core, "Game").await;
    let session = core
        .sessions()
        .start_tracked(SessionId::generate(), game, 1_000, 11_000)
        .await
        .expect("start: no outbox row");
    break_outbox(&core).await;
    let error = core
        .sessions()
        .close(session.id, 30_000)
        .await
        .expect_err("outbox broken");
    assert!(error.is_internal(), "{error:?}");
    let row = core.sessions().get(session.id).await.expect("get");
    assert_eq!(row.ended_at, None, "the end rolled back");
    assert_eq!(row.last_activity_at, Some(11_000));
}

#[tokio::test]
async fn a_manual_session_that_cannot_be_queued_is_not_added() {
    let core = core().await;
    active(&core).await;
    let game = insert_game(&core, "Game").await;
    break_outbox(&core).await;
    let error = core
        .sessions()
        .add_manual(game, MANUAL_EARLIEST_START, 60)
        .await
        .expect_err("outbox broken");
    assert!(error.is_internal(), "{error:?}");
    assert_eq!(session_count(&core).await, 0);
}

#[tokio::test]
async fn a_delete_that_cannot_be_queued_keeps_the_session() {
    let core = core().await;
    // A disconnected account still takes tombstones.
    insert_cloud_account(&core, AccountStatus::Disconnected, SessionSync::Off).await;
    let game = insert_game(&core, "Game").await;
    let session = play(&core, game, 1_000, 2_000).await;
    break_outbox(&core).await;
    let error = core
        .sessions()
        .delete(session)
        .await
        .expect_err("outbox broken");
    assert!(error.is_internal(), "{error:?}");
    assert!(core.sessions().get(session).await.is_ok());
}

#[tokio::test]
async fn a_recovery_that_cannot_be_queued_closes_nothing() {
    let core = core().await;
    active(&core).await;
    let game = insert_game(&core, "Game").await;
    let other = insert_game(&core, "Other").await;
    let running = insert_running(&core, game, 1_000, 31_000).await;
    let zero = insert_running(&core, other, 5_000, 5_000).await;
    break_outbox(&core).await;
    core.sessions()
        .recover_crashed()
        .await
        .expect_err("outbox broken");
    assert_eq!(
        core.sessions().get(running).await.expect("get").ended_at,
        None
    );
    assert!(core.sessions().get(zero).await.is_ok(), "nothing discarded");
}
