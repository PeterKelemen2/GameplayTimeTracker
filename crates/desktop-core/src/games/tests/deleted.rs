//! The deleted-games view (ADR 0050), and the `game.resolve` rows that game writes put into the
//! sync outbox (ADR 0045, ADR 0047).

use std::sync::Mutex;

use uuid::Uuid;

use super::*;
use crate::backups::{BackupConfirmRequest, BackupConfirmer};
use crate::cloud::{AccountStatus, OutboxKind, SessionSync};
use crate::db::testing::{insert_cloud_account, outbox_rows};
use crate::ids::{CloudAccountId, SessionId};
use crate::launcher::Confirmation;

/// Answers the purge dialog, and keeps what it was asked.
struct Dialog {
    approve: bool,
    asked: Mutex<Vec<BackupConfirmRequest>>,
}

impl Dialog {
    const fn new(approve: bool) -> Self {
        Self {
            approve,
            asked: Mutex::new(Vec::new()),
        }
    }

    fn asked(&self) -> Vec<BackupConfirmRequest> {
        self.asked.lock().expect("lock").clone()
    }
}

impl BackupConfirmer for Dialog {
    async fn confirm(&self, request: &BackupConfirmRequest) -> Confirmation {
        self.asked.lock().expect("lock").push(request.clone());
        if self.approve {
            Confirmation::Approved
        } else {
            Confirmation::Declined
        }
    }
}

async fn active(core: &Core) -> CloudAccountId {
    insert_cloud_account(core, AccountStatus::Active, SessionSync::On).await
}

fn resolve(game: GameId) -> (OutboxKind, Uuid) {
    (OutboxKind::GameResolve, game.as_uuid())
}

fn tombstone(session: SessionId) -> (OutboxKind, Uuid) {
    (OutboxKind::SessionDelete, session.as_uuid())
}

fn sorted(mut rows: Vec<(OutboxKind, Uuid)>) -> Vec<(OutboxKind, Uuid)> {
    rows.sort_by_key(|(kind, id)| (kind.as_str(), *id));
    rows
}

async fn map(core: &Core, account: CloudAccountId, game: GameId) {
    let mut conn = core.pool().acquire().await.expect("acquire");
    crate::cloud::mapping::set(&mut conn, account, game, Uuid::now_v7(), 1)
        .await
        .expect("map");
}

async fn clear_outbox(core: &Core) {
    sqlx::query("DELETE FROM sync_outbox")
        .execute(core.pool())
        .await
        .expect("clear outbox");
}

async fn session_ids(core: &Core, game: GameId) -> Vec<SessionId> {
    sqlx::query_scalar("SELECT id FROM game_session WHERE game_id = ?1 ORDER BY id")
        .bind(game)
        .fetch_all(core.pool())
        .await
        .expect("sessions")
}

/// Inserts a manual snapshot row with one file.
async fn insert_snapshot(core: &Core, game: GameId) {
    let sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    sqlx::query("INSERT OR IGNORE INTO backup_blob (sha256, size, created_at) VALUES (?1, 3, 0)")
        .bind(sha)
        .execute(core.pool())
        .await
        .expect("blob");
    let snapshot = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO backup_snapshot (id, game_id, trigger, file_count, total_size, created_at)
         VALUES (?1, ?2, 'manual', 1, 3, 0)",
    )
    .bind(snapshot)
    .bind(game)
    .execute(core.pool())
    .await
    .expect("snapshot");
    sqlx::query(
        "INSERT INTO backup_snapshot_file (snapshot_id, relative_path, sha256, size, mtime)
         VALUES (?1, 'save.dat', ?2, 3, 0)",
    )
    .bind(snapshot)
    .bind(sha)
    .execute(core.pool())
    .await
    .expect("file");
}

// Games that reach the server.

#[tokio::test]
async fn a_new_game_is_resolved_for_an_account_that_takes_changes() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    add_game(&core, &dir, "Before").await;
    assert!(outbox_rows(&core).await.is_empty(), "no account yet");

    let account = active(&core).await;
    let game = add_game(&core, &dir, "Hades").await;
    assert_eq!(outbox_rows(&core).await, vec![resolve(game.id)]);

    // Not for a disconnected account; yes for one that needs to pair again.
    let mut conn = core.pool().acquire().await.expect("acquire");
    crate::cloud::accounts::set_status(&mut conn, account, AccountStatus::Disconnected, 3)
        .await
        .expect("status");
    drop(conn);
    clear_outbox(&core).await;
    add_game(&core, &dir, "Celeste").await;
    assert!(outbox_rows(&core).await.is_empty());
    let mut conn = core.pool().acquire().await.expect("acquire");
    crate::cloud::accounts::set_status(&mut conn, account, AccountStatus::NeedsReauth, 4)
        .await
        .expect("status");
    crate::cloud::accounts::set_session_sync(&mut conn, account, SessionSync::Off, 4)
        .await
        .expect("sync");
    drop(conn);
    let third = add_game(&core, &dir, "Inside").await;
    assert_eq!(
        outbox_rows(&core).await,
        vec![resolve(third.id)],
        "session sync off does not stop games"
    );
}

#[tokio::test]
async fn an_sgdb_id_change_resolves_mapped_and_unmapped_games() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let mapped = add_game(&core, &dir, "Mapped").await;
    let unmapped = add_game(&core, &dir, "Unmapped").await;
    let account = active(&core).await;
    map(&core, account, mapped.id).await;
    let assets = core.assets();

    // An unmapped game that waited for a decision gets a new chance with the new ID.
    assets
        .set_sgdb_id(unmapped.id, Some(11))
        .await
        .expect("set unmapped");
    assert_eq!(outbox_rows(&core).await, vec![resolve(unmapped.id)]);
    clear_outbox(&core).await;

    assets.set_sgdb_id(mapped.id, Some(42)).await.expect("set");
    assert_eq!(outbox_rows(&core).await, vec![resolve(mapped.id)]);
    clear_outbox(&core).await;
    // The same value is no change.
    assets.set_sgdb_id(mapped.id, Some(42)).await.expect("same");
    assert!(outbox_rows(&core).await.is_empty());
    // Removing it is a change.
    assets.set_sgdb_id(mapped.id, None).await.expect("clear");
    assert_eq!(outbox_rows(&core).await, vec![resolve(mapped.id)]);
}

#[tokio::test]
async fn a_failed_resolve_row_rolls_back_the_new_game() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    active(&core).await;
    crate::db::testing::break_outbox(&core).await;
    let path = exe(&dir, "Hades.exe");
    let error = core
        .games()
        .create_from_path(&path)
        .await
        .expect_err("outbox broken");
    assert!(error.is_internal(), "{error:?}");
    assert!(core.games().list().await.expect("list").is_empty());
}

// The list.

#[tokio::test]
async fn the_list_has_the_deleted_games_with_their_counts() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let kept = add_game(&core, &dir, "Kept").await;
    let zelda = add_game(&core, &dir, "zelda").await;
    let alpha = add_game(&core, &dir, "Alpha").await;
    play(&core, zelda.id, 0, 60_000).await;
    play(&core, zelda.id, 100_000, 130_500).await;
    insert_snapshot(&core, zelda.id).await;
    insert_snapshot(&core, zelda.id).await;
    core.games().delete(zelda.id).await.expect("delete");
    core.games().delete(alpha.id).await.expect("delete");

    let list = core.games().list_deleted().await.expect("list");
    assert_eq!(
        list.iter().map(|g| g.id).collect::<Vec<_>>(),
        vec![alpha.id, zelda.id],
        "by name without regard to case; active games are not listed"
    );
    assert_eq!(list[1].session_count, 2);
    assert_eq!(list[1].total_seconds, 90);
    assert_eq!(list[1].snapshot_count, 2);
    assert_eq!(list[0].session_count, 0);
    assert_eq!(list[0].snapshot_count, 0);
    assert_eq!(list[0].icon_file, None, "no images root in this core");
    assert!(core.games().get(kept.id).await.is_ok());
}

// Restore.

#[tokio::test]
async fn a_restored_game_is_back_and_resolved() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Hades").await;
    core.games().delete(game.id).await.expect("delete");
    active(&core).await;
    let mut rx = core.events().subscribe();

    let detail = core.games().restore(game.id).await.expect("restore");
    assert_eq!(detail.id, game.id);
    assert_eq!(detail.matchers.len(), game.matchers.len());
    assert_eq!(drain(&mut rx), changed(&[game.id]));
    assert!(core.games().list_deleted().await.expect("list").is_empty());
    assert_eq!(outbox_rows(&core).await, vec![resolve(game.id)]);

    let error = core.games().restore(game.id).await.expect_err("again");
    assert_eq!(error.code(), "game.not_deleted");
    assert_eq!(id_of(&error), Some(game.id.to_string()));
    let error = core
        .games()
        .restore(GameId::generate())
        .await
        .expect_err("unknown");
    assert_eq!(error.code(), "game.not_found");
}

#[tokio::test]
async fn a_restore_for_a_disconnected_account_queues_nothing() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Hades").await;
    core.games().delete(game.id).await.expect("delete");
    insert_cloud_account(&core, AccountStatus::Disconnected, SessionSync::On).await;
    core.games().restore(game.id).await.expect("restore");
    assert!(outbox_rows(&core).await.is_empty());
}

#[tokio::test]
async fn a_restore_that_clashes_with_an_active_game_is_refused() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = exe(&dir, "Hades.exe");
    let old = core.games().create_from_path(&path).await.expect("old");
    core.games().delete(old.id).await.expect("delete");
    // A new game for the same program is allowed while the old one is deleted.
    let new = core.games().create_from_path(&path).await.expect("new");
    let mut rx = core.events().subscribe();

    let error = core.games().restore(old.id).await.expect_err("conflict");
    assert_eq!(error.code(), "game.conflict");
    assert_eq!(id_of(&error), Some(new.id.to_string()));
    assert!(drain(&mut rx).is_empty());
    assert_eq!(
        core.games().list_deleted().await.expect("list")[0].id,
        old.id
    );

    // Once the other game is gone, the restore goes through.
    core.games().delete(new.id).await.expect("delete new");
    core.games().restore(old.id).await.expect("restore");
}

// Purge.

#[tokio::test]
async fn a_purge_deletes_everything_of_the_game_and_writes_tombstones() {
    let images = tempfile::tempdir().expect("images");
    let core = Core::open_temporary_with_images(images.path())
        .await
        .expect("open core");
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Hades").await;
    let other = add_game(&core, &dir, "Other").await;
    let account = active(&core).await;
    map(&core, account, game.id).await;
    map(&core, account, other.id).await;
    play(&core, game.id, 0, 60_000).await;
    play(&core, game.id, 100_000, 160_000).await;
    play(&core, other.id, 0, 60_000).await;
    let sessions = session_ids(&core, game.id).await;
    insert_snapshot(&core, game.id).await;
    sqlx::query(
        "INSERT INTO game_backup_config (game_id, save_path, created_at) VALUES (?1, '/s', 0)",
    )
    .bind(game.id)
    .execute(core.pool())
    .await
    .expect("backup config");
    let folder = images.path().join(game.id.to_string());
    std::fs::create_dir_all(&folder).expect("images folder");
    std::fs::write(folder.join("icon.0123abcd.png"), b"png").expect("image");
    core.games().delete(game.id).await.expect("delete");
    // A resolve for the game waits (as after a restore that was deleted again).
    let mut conn = core.pool().acquire().await.expect("acquire");
    crate::cloud::outbox::enqueue(
        &mut conn,
        account,
        OutboxKind::GameResolve,
        game.id.as_uuid(),
        0,
    )
    .await
    .expect("resolve");
    drop(conn);
    let mut rx = core.events().subscribe();

    let dialog = Dialog::new(true);
    let outcome = core.games().purge(game.id, &dialog).await.expect("purge");
    assert_eq!(outcome, PurgeOutcome::Purged);
    let [asked] = dialog.asked().try_into().expect("asked once");
    assert_eq!(asked.title, "Purge this game?");
    assert_eq!(asked.approve, "Purge");
    let lines: Vec<&str> = asked.message.lines().collect();
    assert!(lines.contains(&"Sessions: 2"), "{lines:?}");
    assert!(lines.contains(&"Snapshots: 1"), "{lines:?}");
    assert_eq!(lines.last(), Some(&"Game: Hades"));

    for (table, sql) in [
        ("game", "SELECT count(*) FROM game WHERE id = ?1"),
        (
            "game_session",
            "SELECT count(*) FROM game_session WHERE game_id = ?1",
        ),
        (
            "game_launch_config",
            "SELECT count(*) FROM game_launch_config WHERE game_id = ?1",
        ),
        (
            "game_processes",
            "SELECT count(*) FROM game_processes WHERE game_id = ?1",
        ),
        (
            "game_backup_config",
            "SELECT count(*) FROM game_backup_config WHERE game_id = ?1",
        ),
        (
            "backup_snapshot",
            "SELECT count(*) FROM backup_snapshot WHERE game_id = ?1",
        ),
        (
            "game_cloud_mapping",
            "SELECT count(*) FROM game_cloud_mapping WHERE game_id = ?1",
        ),
    ] {
        let n: i64 = sqlx::query_scalar(sql)
            .bind(game.id)
            .fetch_one(core.pool())
            .await
            .expect("count");
        assert_eq!(n, 0, "{table}");
    }
    let files: i64 = sqlx::query_scalar("SELECT count(*) FROM backup_snapshot_file")
        .fetch_one(core.pool())
        .await
        .expect("files");
    assert_eq!(files, 0);
    assert!(!folder.exists(), "the images folder is removed");

    // The other game is untouched; the purged game's upserts and resolve are replaced by
    // tombstones.
    assert!(core.games().get(other.id).await.is_ok());
    let other_sessions = session_ids(&core, other.id).await;
    let expected = vec![
        (OutboxKind::SessionUpsert, other_sessions[0].as_uuid()),
        tombstone(sessions[0]),
        tombstone(sessions[1]),
    ];
    assert_eq!(outbox_rows(&core).await, sorted(expected));

    let events = drain(&mut rx);
    assert!(events.contains(&CoreEvent::GamesChanged(GamesChanged {
        game_ids: vec![game.id]
    })));
    assert!(
        events.contains(&CoreEvent::BackupsChanged(crate::events::BackupsChanged {
            game_id: game.id
        }))
    );
}

#[tokio::test]
async fn a_purge_without_an_account_writes_no_tombstones() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Hades").await;
    play(&core, game.id, 0, 60_000).await;
    core.games().delete(game.id).await.expect("delete");
    core.games()
        .purge_unconfirmed(game.id)
        .await
        .expect("purge");
    assert!(outbox_rows(&core).await.is_empty());
    assert!(core.games().list_deleted().await.expect("list").is_empty());
}

#[tokio::test]
async fn a_disconnected_account_still_gets_the_purged_sessions_tombstones() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Hades").await;
    play(&core, game.id, 0, 60_000).await;
    let sessions = session_ids(&core, game.id).await;
    core.games().delete(game.id).await.expect("delete");
    insert_cloud_account(&core, AccountStatus::Disconnected, SessionSync::Off).await;
    core.games()
        .purge_unconfirmed(game.id)
        .await
        .expect("purge");
    assert_eq!(outbox_rows(&core).await, vec![tombstone(sessions[0])]);
}

#[tokio::test]
async fn only_a_deleted_game_can_be_purged_and_a_declined_purge_changes_nothing() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Hades").await;
    let dialog = Dialog::new(true);
    let error = core
        .games()
        .purge(game.id, &dialog)
        .await
        .expect_err("not deleted");
    assert_eq!(error.code(), "game.not_deleted");
    assert_eq!(id_of(&error), Some(game.id.to_string()));
    assert!(dialog.asked().is_empty(), "refused before the dialog");
    let error = core
        .games()
        .purge_unconfirmed(game.id)
        .await
        .expect_err("not deleted");
    assert_eq!(error.code(), "game.not_deleted");
    let error = core
        .games()
        .purge(GameId::generate(), &dialog)
        .await
        .expect_err("unknown");
    assert_eq!(error.code(), "game.not_found");

    core.games().delete(game.id).await.expect("delete");
    let mut rx = core.events().subscribe();
    let declined = Dialog::new(false);
    let outcome = core.games().purge(game.id, &declined).await.expect("ask");
    assert_eq!(outcome, PurgeOutcome::Declined);
    assert_eq!(declined.asked().len(), 1);
    assert!(drain(&mut rx).is_empty());
    assert_eq!(core.games().list_deleted().await.expect("list").len(), 1);
}

#[tokio::test]
async fn a_game_with_a_running_session_is_not_purged() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Hades").await;
    let running = core
        .sessions()
        .start_tracked(SessionId::generate(), game.id, 0, 10_000)
        .await
        .expect("start");
    core.games().delete(game.id).await.expect("delete");
    let error = core
        .games()
        .purge_unconfirmed(game.id)
        .await
        .expect_err("running");
    assert_eq!(error.code(), "session.running");
    assert_eq!(id_of(&error), Some(running.id.to_string()));
    assert!(core.sessions().get(running.id).await.is_ok());
}

#[tokio::test]
async fn a_purge_that_cannot_write_its_tombstones_deletes_nothing() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Hades").await;
    play(&core, game.id, 0, 60_000).await;
    core.games().delete(game.id).await.expect("delete");
    insert_cloud_account(&core, AccountStatus::Active, SessionSync::On).await;
    crate::db::testing::break_outbox(&core).await;
    let error = core
        .games()
        .purge_unconfirmed(game.id)
        .await
        .expect_err("outbox broken");
    assert!(error.is_internal(), "{error:?}");
    assert_eq!(session_ids(&core, game.id).await.len(), 1);
    assert_eq!(core.games().list_deleted().await.expect("list").len(), 1);
}
