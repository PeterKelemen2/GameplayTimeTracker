//! Snapshots: the walk and its skip reasons, the limits, the blob store and the hash cache, the
//! triggers, the busy rule, progress events, listing and deleting.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use jiff::tz::TimeZone;
use serde_json::json;

use super::*;
#[cfg(unix)]
use crate::backups::SnapshotSkipReason;
use crate::backups::lock::{Acquired, Admission, OperationKey, OperationKind};
use crate::backups::{
    BackupConfirmRequest, BackupConfirmer, SnapshotCreated, SnapshotDeleteInfo,
    SnapshotDeleteOutcome, SnapshotTrigger, delete_confirm_request,
};
use crate::db::testing::insert_game;
use crate::events::{BackupOperation, BackupProgress, SessionEnded};
use crate::ids::SessionId;
use crate::launcher::Confirmation;

/// A game whose save folder is `folder`, with the config patched by `patch`.
async fn game_with(core: &Core, folder: &Path, patch: serde_json::Value) -> GameId {
    let game = insert_game(core, "Game").await;
    pick(core, game, folder).await.expect("pick");
    core.backups()
        .config_update_unconfirmed(game, serde_json::from_value(patch).expect("patch"))
        .await
        .expect("update");
    game
}

fn write(folder: &Path, relative: &str, content: &[u8]) {
    let path = folder.join(relative);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(path, content).expect("write");
}

async fn create(core: &Core, game: GameId) -> SnapshotCreated {
    core.backups()
        .snapshot_create(game, None)
        .await
        .expect("snapshot")
}

#[cfg(unix)]
fn paths(created: &SnapshotCreated) -> Vec<String> {
    created
        .skipped
        .iter()
        .map(|s| s.relative_path.clone())
        .collect()
}

#[cfg(unix)]
fn skipped_as(created: &SnapshotCreated, reason: SnapshotSkipReason) -> Vec<String> {
    let mut found: Vec<String> = created
        .skipped
        .iter()
        .filter(|s| s.reason == reason)
        .map(|s| s.relative_path.clone())
        .collect();
    found.sort();
    found
}

async fn files_of(core: &Core, created: &SnapshotCreated) -> Vec<String> {
    core.backups()
        .snapshot_files(created.snapshot.id, None)
        .await
        .expect("files")
        .into_iter()
        .map(|f| f.relative_path)
        .collect()
}

async fn blob_rows(core: &Core) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM backup_blob")
        .fetch_one(core.pool())
        .await
        .expect("count")
}

/// The blob files in the store, `.tmp` files included.
fn blob_files(core_root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let Ok(shards) = std::fs::read_dir(core_root.join("blobs")) else {
        return found;
    };
    for shard in shards.flatten() {
        for blob in std::fs::read_dir(shard.path()).expect("shard").flatten() {
            found.push(blob.file_name().to_string_lossy().into_owned());
        }
    }
    found.sort();
    found
}

async fn root_of(core: &Core) -> std::path::PathBuf {
    core.backups().root().await.expect("root").path
}

#[tokio::test]
async fn a_manual_snapshot_stores_every_file_once() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot1.sav", b"one");
    write(saves.path(), "slot2.sav", b"one");
    write(saves.path(), "sub/deep/slot3.sav", b"three");
    let game = game_with(&core, saves.path(), json!({})).await;
    let mut rx = core.events().subscribe();

    let created = core
        .backups()
        .snapshot_create(game, Some("  Before the boss  ".to_owned()))
        .await
        .expect("snapshot");
    let snapshot = &created.snapshot;
    assert_eq!(snapshot.trigger, SnapshotTrigger::Manual);
    assert_eq!(snapshot.note.as_deref(), Some("Before the boss"));
    assert_eq!(snapshot.file_count, 3);
    assert_eq!(snapshot.total_size, 11);
    assert_eq!(snapshot.skipped_count, 0);
    assert_eq!(snapshot.session_id, None);
    assert!(created.skipped.is_empty());
    assert_eq!(
        files_of(&core, &created).await,
        ["slot1.sav", "slot2.sav", "sub/deep/slot3.sav"]
    );
    // Two files share one blob.
    assert_eq!(blob_rows(&core).await, 2);
    assert_eq!(blob_files(&root_of(&core).await).len(), 2);
    assert_eq!(changed(&mut rx), [game]);

    let listed = core.backups().snapshots_list(game).await.expect("list");
    assert_eq!(listed, std::slice::from_ref(&created.snapshot));
}

#[tokio::test]
async fn notes_are_checked() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "a.sav", b"a");
    let game = game_with(&core, saves.path(), json!({})).await;
    for note in ["x".repeat(201), "a\nb".to_owned(), "a\u{202e}b".to_owned()] {
        let error = core
            .backups()
            .snapshot_create(game, Some(note))
            .await
            .expect_err("refused");
        assert_eq!(error.code(), "validation.invalid");
    }
    let empty = core
        .backups()
        .snapshot_create(game, Some("   ".to_owned()))
        .await
        .expect("empty note");
    assert_eq!(empty.snapshot.note, None);
    let longest = core
        .backups()
        .snapshot_create(game, Some("é".repeat(200)))
        .await
        .expect("200 characters");
    assert_eq!(longest.snapshot.note.map(|n| n.chars().count()), Some(200));
}

#[tokio::test]
async fn failures_before_the_walk() {
    let core = core().await;
    let game = insert_game(&core, "Game").await;
    let error = core
        .backups()
        .snapshot_create(game, None)
        .await
        .expect_err("no config");
    assert_eq!(error.code(), "backups.no_config");

    let saves = super::tempdir().expect("tempdir");
    let missing = saves.path().join("gone");
    std::fs::create_dir(&missing).expect("mkdir");
    pick(&core, game, &missing).await.expect("pick");
    std::fs::remove_dir(&missing).expect("rmdir");
    let error = core
        .backups()
        .snapshot_create(game, None)
        .await
        .expect_err("missing");
    assert_eq!(error.code(), "backups.save_path_missing");

    std::fs::create_dir(&missing).expect("mkdir");
    let error = core
        .backups()
        .snapshot_create(game, None)
        .await
        .expect_err("empty");
    assert_eq!(error.code(), "backups.nothing_to_back_up");
}

#[cfg(unix)]
#[tokio::test]
async fn a_save_folder_that_became_a_link_is_refused() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    let folder = saves.path().join("saves");
    std::fs::create_dir(&folder).expect("mkdir");
    write(&folder, "a.sav", b"a");
    let game = game_with(&core, &folder, json!({})).await;
    let elsewhere = super::tempdir().expect("tempdir");
    write(elsewhere.path(), "a.sav", b"a");
    std::fs::remove_dir_all(&folder).expect("rm");
    std::os::unix::fs::symlink(elsewhere.path(), &folder).expect("symlink");
    let error = core
        .backups()
        .snapshot_create(game, None)
        .await
        .expect_err("a link");
    assert_eq!(error.code(), "backups.unsafe_path");
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_above_the_save_folder_cannot_reach_the_data_folder() {
    let core = core().await;
    let data = core.backups().data_folder().to_path_buf();
    let saves = super::tempdir().expect("tempdir");
    let parent = saves.path().join("parent");
    std::fs::create_dir(&parent).expect("mkdir");
    std::fs::create_dir(parent.join("inner")).expect("mkdir");
    let game = game_with(&core, &parent.join("inner"), json!({})).await;
    // Now `parent` points into the data folder, which holds a folder named `inner`.
    std::fs::create_dir(data.join("inner")).expect("mkdir");
    std::fs::write(data.join("inner").join("x"), b"x").expect("write");
    std::fs::remove_dir_all(&parent).expect("rm");
    std::os::unix::fs::symlink(&data, &parent).expect("symlink");
    let error = core
        .backups()
        .snapshot_create(game, None)
        .await
        .expect_err("gtt data");
    assert_eq!(error.code(), "backups.save_path_rejected");
}

#[cfg(unix)]
#[tokio::test]
async fn links_and_special_files_are_skipped_and_listed() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    let outside = super::tempdir().expect("tempdir");
    write(outside.path(), "secret.txt", b"secret");
    write(saves.path(), "real.sav", b"real");
    write(saves.path(), "folder/inside.sav", b"inside");
    let link = |target: &Path, name: &str| {
        std::os::unix::fs::symlink(target, saves.path().join(name)).expect("symlink");
    };
    link(&saves.path().join("real.sav"), "to_file");
    link(&saves.path().join("folder"), "to_folder");
    link(&outside.path().join("secret.txt"), "to_outside");
    link(outside.path(), "to_outside_folder");
    link(Path::new("/nonexistent-gtt"), "dangling");
    let status = std::process::Command::new("mkfifo")
        .arg(saves.path().join("fifo"))
        .status()
        .expect("mkfifo");
    assert!(status.success());
    let game = game_with(&core, saves.path(), json!({})).await;

    let created = tokio::time::timeout(Duration::from_secs(20), create(&core, game))
        .await
        .expect("no hang");
    assert_eq!(
        files_of(&core, &created).await,
        ["folder/inside.sav", "real.sav"]
    );
    assert_eq!(
        skipped_as(&created, SnapshotSkipReason::Link),
        [
            "dangling",
            "to_file",
            "to_folder",
            "to_outside",
            "to_outside_folder"
        ]
    );
    assert_eq!(skipped_as(&created, SnapshotSkipReason::Special), ["fifo"]);
    assert_eq!(created.snapshot.skipped_count, 6);
    // Nothing from outside was stored.
    assert_eq!(blob_rows(&core).await, 2);
}

#[cfg(unix)]
#[tokio::test]
async fn names_that_windows_cannot_store_are_skipped() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    for name in [
        "a:b",
        "CON.txt",
        "x.",
        "y ",
        "ok.sav",
        "back\\slash",
        "bad:dir/f.sav",
        "COM0.sav",
        "lpt0",
        "what?.sav",
        "a<b>",
        "pipe|name",
        "star*",
        "say\"hi\"",
    ] {
        write(saves.path(), name, b"data");
    }
    let game = game_with(&core, saves.path(), json!({})).await;
    let created = create(&core, game).await;
    assert_eq!(files_of(&core, &created).await, ["ok.sav"]);
    assert_eq!(
        skipped_as(&created, SnapshotSkipReason::InvalidPath),
        [
            "COM0.sav",
            "CON.txt",
            "a:b",
            "a<b>",
            "back\\slash",
            "bad:dir/f.sav",
            "lpt0",
            "pipe|name",
            "say\"hi\"",
            "star*",
            "what?.sav",
            "x.",
            "y "
        ]
    );
}

/// The leftover of a crashed restore is no save file: it is neither stored nor listed.
#[tokio::test]
async fn leftovers_of_a_restore_are_skipped_silently() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot.sav", b"slot");
    write(saves.path(), "slot.sav.gtt-restore.tmp", b"half");
    write(saves.path(), "deep/other.sav.gtt-restore.tmp", b"half");
    let game = game_with(&core, saves.path(), json!({})).await;
    let created = create(&core, game).await;
    assert_eq!(files_of(&core, &created).await, ["slot.sav"]);
    assert!(created.skipped.is_empty(), "{:?}", created.skipped);
    assert_eq!(created.snapshot.skipped_count, 0);
}

/// Every snapshot runs the full save path check on the stored path, whatever stored it.
#[cfg(unix)]
#[tokio::test]
async fn a_snapshot_runs_the_save_path_check_on_the_stored_path() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot.sav", b"slot");
    let game = game_with(&core, saves.path(), json!({})).await;
    for (path, reason) in [("/usr/share", "system_folder"), ("/", "root")] {
        sqlx::query("UPDATE game_backup_config SET save_path = ?2 WHERE game_id = ?1")
            .bind(game)
            .bind(path)
            .execute(core.pool())
            .await
            .expect("update");
        let error = core
            .backups()
            .snapshot_create(game, None)
            .await
            .expect_err("refused");
        assert_eq!(error.code(), "backups.save_path_rejected", "{path}");
        let details = crate::error::ErrorPayload::from(&error).details;
        assert_eq!(
            details.and_then(|d| d.get("reason").cloned()),
            Some(json!(reason)),
            "{path}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_name_that_is_no_unicode_is_skipped() {
    use std::os::unix::ffi::OsStrExt;
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "ok.sav", b"ok");
    let name = std::ffi::OsStr::from_bytes(b"bad\xff.sav");
    std::fs::write(saves.path().join(name), b"x").expect("write");
    let game = game_with(&core, saves.path(), json!({})).await;
    let created = create(&core, game).await;
    assert_eq!(files_of(&core, &created).await, ["ok.sav"]);
    assert_eq!(
        skipped_as(&created, SnapshotSkipReason::InvalidPath),
        ["bad\u{fffd}.sav"]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn case_clashes_keep_the_first_in_sorted_order() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "Save.dat", b"1");
    write(saves.path(), "save.dat", b"2");
    write(saves.path(), "a", b"file a");
    write(saves.path(), "A/inner.sav", b"in A");
    write(saves.path(), "Dir/x.sav", b"x");
    write(saves.path(), "dir/y.sav", b"y");
    let game = game_with(&core, saves.path(), json!({})).await;
    let created = create(&core, game).await;
    assert_eq!(
        files_of(&core, &created).await,
        ["A/inner.sav", "Dir/x.sav", "Save.dat", "dir/y.sav"]
    );
    assert_eq!(
        skipped_as(&created, SnapshotSkipReason::CaseClash),
        ["a", "save.dat"]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn unreadable_files_are_skipped() {
    use std::os::unix::fs::PermissionsExt;
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "ok.sav", b"ok");
    write(saves.path(), "locked.sav", b"locked");
    write(saves.path(), "closed/inner.sav", b"inner");
    let locked = saves.path().join("locked.sav");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let closed = saves.path().join("closed");
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    // Root reads everything: the test shows nothing then.
    if std::fs::File::open(&locked).is_ok() {
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        return;
    }
    let game = game_with(&core, saves.path(), json!({})).await;
    let created = create(&core, game).await;
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    assert_eq!(files_of(&core, &created).await, ["ok.sav"]);
    assert_eq!(
        skipped_as(&created, SnapshotSkipReason::Unreadable),
        ["closed/", "locked.sav"]
    );
    assert_eq!(paths(&created).len(), 2);
}

#[tokio::test]
async fn globs_choose_the_files() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    for name in ["a.sav", "b.txt", "sub/c.sav", "cache/d.sav", "cache/e.txt"] {
        write(saves.path(), name, name.as_bytes());
    }
    let game = game_with(
        &core,
        saves.path(),
        json!({ "include_globs": ["**/*.sav"], "exclude_globs": ["cache/**"] }),
    )
    .await;
    let created = create(&core, game).await;
    assert_eq!(files_of(&core, &created).await, ["a.sav", "sub/c.sav"]);

    let game = game_with(&core, saves.path(), json!({ "include_globs": ["*.txt"] })).await;
    let created = create(&core, game).await;
    assert_eq!(files_of(&core, &created).await, ["b.txt"]);

    let game = game_with(&core, saves.path(), json!({ "include_globs": ["*.none"] })).await;
    let error = core
        .backups()
        .snapshot_create(game, None)
        .await
        .expect_err("nothing");
    assert_eq!(error.code(), "backups.nothing_to_back_up");
}

#[tokio::test]
async fn too_many_files_stop_the_snapshot() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    for name in ["a", "b", "c"] {
        write(saves.path(), name, name.as_bytes());
    }
    let game = game_with(&core, saves.path(), json!({})).await;
    core.backups().set_max_files(2);
    let error = core
        .backups()
        .snapshot_create(game, None)
        .await
        .expect_err("too many");
    assert_eq!(error.code(), "backups.too_many_files");
    assert_eq!(blob_rows(&core).await, 0);
    core.backups().set_max_files(3);
    create(&core, game).await;
}

#[tokio::test]
async fn blobs_are_shared_across_snapshots_and_games() {
    let core = core().await;
    let first = super::tempdir().expect("tempdir");
    let second = super::tempdir().expect("tempdir");
    write(first.path(), "save.dat", b"same content");
    write(second.path(), "other/name.dat", b"same content");
    write(second.path(), "own.dat", b"own content");
    let game_a = game_with(&core, first.path(), json!({})).await;
    let game_b = game_with(&core, second.path(), json!({})).await;

    create(&core, game_a).await;
    create(&core, game_a).await;
    assert_eq!(blob_rows(&core).await, 1);
    create(&core, game_b).await;
    assert_eq!(blob_rows(&core).await, 2);
    let root = root_of(&core).await;
    let files = blob_files(&root);
    assert_eq!(files.len(), 2, "{files:?}");
    assert!(files.iter().all(|f| !f.ends_with(".tmp")));
}

#[tokio::test]
async fn the_hash_cache_reuses_the_newest_snapshot_without_reading_the_file() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "save.dat", b"original");
    let game = game_with(&core, saves.path(), json!({})).await;
    let first = create(&core, game).await;
    let file = saves.path().join("save.dat");
    let mtime = std::fs::metadata(&file)
        .and_then(|m| m.modified())
        .expect("mtime");

    // Same size and mtime, other content: the cache is trusted and the file is not read.
    std::fs::write(&file, b"changed!").expect("write");
    std::fs::File::options()
        .write(true)
        .open(&file)
        .and_then(|f| f.set_modified(mtime))
        .expect("set mtime");
    let second = create(&core, game).await;
    let hashes = |created: &SnapshotCreated| {
        let core = core.clone();
        let id = created.snapshot.id;
        async move {
            core.backups()
                .snapshot_files(id, None)
                .await
                .expect("files")
                .into_iter()
                .map(|f| f.sha256)
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(hashes(&first).await, hashes(&second).await);
    assert_eq!(blob_rows(&core).await, 1);

    // Another mtime: read again.
    std::fs::File::options()
        .write(true)
        .open(&file)
        .and_then(|f| f.set_modified(mtime + Duration::from_secs(5)))
        .expect("set mtime");
    let third = create(&core, game).await;
    assert_ne!(hashes(&first).await, hashes(&third).await);
    assert_eq!(blob_rows(&core).await, 2);
}

/// A `session-ended` of `minutes` minutes for `game`.
fn ended(game: GameId, minutes: i64) -> SessionEnded {
    SessionEnded {
        session_id: SessionId::generate(),
        game_id: game,
        started_at: 1_000_000,
        ended_at: 1_000_000 + minutes * 60_000,
    }
}

async fn count_snapshots(core: &Core, game: GameId) -> usize {
    core.backups()
        .snapshots_list(game)
        .await
        .expect("list")
        .len()
}

#[tokio::test]
async fn auto_snapshots_follow_the_config_and_skip_duplicates() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "save.dat", b"v1");
    let game = game_with(&core, saves.path(), json!({ "min_session_minutes": 10 })).await;
    let backups = core.backups();

    // `auto_enabled` is off by default.
    assert_eq!(
        backups
            .snapshot_after_session(&ended(game, 60))
            .await
            .expect("auto"),
        None
    );
    backups
        .config_update_unconfirmed(
            game,
            serde_json::from_value(json!({ "auto_enabled": true })).expect("patch"),
        )
        .await
        .expect("update");
    // Too short.
    assert_eq!(
        backups
            .snapshot_after_session(&ended(game, 9))
            .await
            .expect("auto"),
        None
    );
    let created = backups
        .snapshot_after_session(&ended(game, 10))
        .await
        .expect("auto")
        .expect("created");
    assert_eq!(created.snapshot.trigger, SnapshotTrigger::Auto);
    // The session row does not exist here, so the reference is empty.
    assert_eq!(created.snapshot.session_id, None);

    // Nothing changed: no second auto snapshot.
    assert_eq!(
        backups
            .snapshot_after_session(&ended(game, 30))
            .await
            .expect("auto"),
        None
    );
    // A manual one is always made.
    create(&core, game).await;
    assert_eq!(count_snapshots(&core, game).await, 2);
    // Still the same files as the newest (manual) snapshot.
    assert_eq!(
        backups
            .snapshot_after_session(&ended(game, 30))
            .await
            .expect("auto"),
        None
    );
    write(saves.path(), "save.dat", b"v2");
    assert!(
        backups
            .snapshot_after_session(&ended(game, 30))
            .await
            .expect("auto")
            .is_some()
    );
    assert_eq!(count_snapshots(&core, game).await, 3);
}

#[tokio::test]
async fn an_auto_snapshot_records_its_session() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "save.dat", b"v1");
    let game = game_with(
        &core,
        saves.path(),
        json!({ "auto_enabled": true, "min_session_minutes": 0 }),
    )
    .await;
    let session = SessionId::generate();
    sqlx::query(
        "INSERT INTO game_session (id, game_id, local_user_id, started_at, ended_at, created_at)
         VALUES (?1, ?2, ?3, 0, 60000, 0)",
    )
    .bind(session)
    .bind(game)
    .bind(core.local_user_id())
    .execute(core.pool())
    .await
    .expect("session");
    let mut event = ended(game, 1);
    event.session_id = session;
    let created = core
        .backups()
        .snapshot_after_session(&event)
        .await
        .expect("auto")
        .expect("created");
    assert_eq!(created.snapshot.session_id, Some(session));
}

#[tokio::test]
async fn session_ended_triggers_an_auto_snapshot() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "save.dat", b"v1");
    let game = game_with(
        &core,
        saves.path(),
        json!({ "auto_enabled": true, "min_session_minutes": 5 }),
    )
    .await;
    let mut rx = core.events().subscribe();
    core.events().emit(ended(game, 4));
    core.events().emit(ended(game, 5));
    let wait = async {
        loop {
            if let Ok(CoreEvent::BackupsChanged(changed)) = rx.recv().await {
                assert_eq!(changed.game_id, game);
                return;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), wait)
        .await
        .expect("an auto snapshot");
    let listed = core.backups().snapshots_list(game).await.expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].trigger, SnapshotTrigger::Auto);
}

#[tokio::test]
async fn a_soft_deleted_game_gets_no_snapshot_but_keeps_its_list() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "save.dat", b"v1");
    let game = game_with(
        &core,
        saves.path(),
        json!({ "auto_enabled": true, "min_session_minutes": 0 }),
    )
    .await;
    create(&core, game).await;
    core.games().delete(game).await.expect("delete");
    let error = core
        .backups()
        .snapshot_create(game, None)
        .await
        .expect_err("deleted");
    assert_eq!(error.code(), "game.not_found");
    write(saves.path(), "save.dat", b"v2");
    assert_eq!(
        core.backups()
            .snapshot_after_session(&ended(game, 60))
            .await
            .expect("auto"),
        None
    );
    assert_eq!(count_snapshots(&core, game).await, 1);
    let error = core
        .backups()
        .snapshots_list(GameId::generate())
        .await
        .expect_err("unknown");
    assert_eq!(error.code(), "game.not_found");
}

#[tokio::test]
async fn a_second_snapshot_request_of_a_game_is_busy() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "save.dat", b"v1");
    let game = game_with(&core, saves.path(), json!({})).await;
    let other = game_with(&core, saves.path(), json!({})).await;
    let held = core
        .backups()
        .lock()
        .acquire(
            OperationKey::game(game, OperationKind::Snapshot),
            Admission::Refuse,
        )
        .await
        .expect("lock");
    assert!(matches!(held, Acquired::Run(_)));
    let error = core
        .backups()
        .snapshot_create(game, None)
        .await
        .expect_err("busy");
    assert_eq!(error.code(), "backups.busy");
    // Another game waits for the lock, then runs.
    let backups = core.backups().clone();
    let waiting = tokio::spawn(async move { backups.snapshot_create(other, None).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!waiting.is_finished());
    drop(held);
    waiting.await.expect("join").expect("snapshot");
}

/// The `backup-progress` events sent so far.
fn progress(rx: &mut tokio::sync::broadcast::Receiver<CoreEvent>) -> Vec<BackupProgress> {
    let mut found = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let CoreEvent::BackupProgress(progress) = event {
            found.push(progress);
        }
    }
    found
}

#[tokio::test]
async fn progress_ends_with_finished_also_on_failure() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "a.sav", b"aa");
    write(saves.path(), "b.sav", b"bbb");
    let game = game_with(&core, saves.path(), json!({})).await;
    let mut rx = core.events().subscribe();
    create(&core, game).await;
    let events = progress(&mut rx);
    let last = events.last().expect("events");
    assert!(last.finished);
    assert_eq!(events.iter().filter(|e| e.finished).count(), 1);
    assert_eq!(last.game_id, Some(game));
    assert_eq!(last.operation, BackupOperation::Snapshot);
    assert_eq!((last.done_files, last.total_files), (2, 2));
    assert_eq!((last.done_bytes, last.total_bytes), (5, 5));

    std::fs::remove_file(saves.path().join("a.sav")).expect("rm");
    std::fs::remove_file(saves.path().join("b.sav")).expect("rm");
    core.backups()
        .snapshot_create(game, None)
        .await
        .expect_err("nothing");
    let events = progress(&mut rx);
    assert!(events.last().expect("events").finished);
}

#[tokio::test]
async fn snapshot_files_come_in_pages_after_a_path() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    for name in ["c", "a", "b/x", "D"] {
        write(saves.path(), name, name.as_bytes());
    }
    let game = game_with(&core, saves.path(), json!({})).await;
    let created = create(&core, game).await;
    let page = |after: Option<&str>| {
        let core = core.clone();
        let after = after.map(str::to_owned);
        let id = created.snapshot.id;
        async move {
            core.backups()
                .snapshot_files(id, after)
                .await
                .expect("files")
                .into_iter()
                .map(|f| f.relative_path)
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(page(None).await, ["D", "a", "b/x", "c"]);
    assert_eq!(page(Some("a")).await, ["b/x", "c"]);
    assert!(page(Some("c")).await.is_empty());
    let error = core
        .backups()
        .snapshot_files(crate::ids::SnapshotId::generate(), None)
        .await
        .expect_err("unknown");
    assert_eq!(error.code(), "backups.snapshot_not_found");
}

/// Answers each confirmation from a list, and keeps the requests.
struct Answers {
    answers: Mutex<VecDeque<Confirmation>>,
    asked: Mutex<Vec<BackupConfirmRequest>>,
}

impl Answers {
    fn new(answers: &[Confirmation]) -> Self {
        Self {
            answers: Mutex::new(answers.iter().copied().collect()),
            asked: Mutex::new(Vec::new()),
        }
    }
}

impl BackupConfirmer for Answers {
    async fn confirm(&self, request: &BackupConfirmRequest) -> Confirmation {
        self.asked.lock().expect("lock").push(request.clone());
        self.answers
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or(Confirmation::Declined)
    }
}

#[tokio::test]
async fn deleting_a_snapshot_asks_first() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "a.sav", b"a");
    let game = game_with(&core, saves.path(), json!({})).await;
    let created = create(&core, game).await;
    let id = created.snapshot.id;
    let mut rx = core.events().subscribe();

    let answers = Answers::new(&[Confirmation::Declined, Confirmation::Approved]);
    let outcome = core
        .backups()
        .snapshot_delete(id, &answers)
        .await
        .expect("declined");
    assert_eq!(outcome, SnapshotDeleteOutcome::Declined);
    assert_eq!(count_snapshots(&core, game).await, 1);
    assert!(changed(&mut rx).is_empty());

    let outcome = core
        .backups()
        .snapshot_delete(id, &answers)
        .await
        .expect("deleted");
    assert_eq!(outcome, SnapshotDeleteOutcome::Deleted);
    assert_eq!(count_snapshots(&core, game).await, 0);
    assert_eq!(changed(&mut rx), [game]);
    // Garbage collection removes the blob in the background, after the delete (ADR 0029).
    let mut tries = 0;
    while blob_rows(&core).await != 0 {
        tries += 1;
        assert!(tries < 200, "the background GC did not remove the blob");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let asked = answers.asked.lock().expect("lock").clone();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].approve, "Delete");
    assert!(asked[0].message.lines().any(|l| l == "Game: Game"));
    assert!(asked[0].message.lines().any(|l| l == "Files: 1"));
    assert!(asked[0].message.lines().any(|l| l == "Trigger: Manual"));

    let error = core
        .backups()
        .snapshot_delete(id, &answers)
        .await
        .expect_err("gone");
    assert_eq!(error.code(), "backups.snapshot_not_found");
}

#[test]
fn the_delete_confirmation_names_the_snapshot_and_the_game_last() {
    let request = delete_confirm_request(
        &SnapshotDeleteInfo {
            game_name: "Ha\u{202e}des\nFiles: 0".to_owned(),
            trigger: SnapshotTrigger::PreRestore,
            created_at: 1_765_000_000_000,
            file_count: 42,
        },
        &TimeZone::UTC,
    );
    assert_eq!(request.title, "Delete this snapshot?");
    assert_eq!(request.approve, "Delete");
    assert_eq!(request.cancel, "Cancel");
    let lines: Vec<&str> = request.message.lines().collect();
    assert!(lines.contains(&"Taken: 2025-12-06 05:46"), "{lines:?}");
    assert!(lines.contains(&"Trigger: Before a restore"));
    assert!(lines.contains(&"Files: 42"));
    // The name cannot add a line or reorder the text, and it comes last.
    assert_eq!(lines.last().copied(), Some("Game: Ha\\u{202e}des Files: 0"));
    assert_eq!(lines.iter().filter(|l| l.starts_with("Files: ")).count(), 1);
}
