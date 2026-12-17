//! Garbage collection: the database step, the full scan, progress events, and GC racing a
//! snapshot that reuses a blob.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use sha2::Digest as _;
use tokio::sync::Notify;

use super::*;
use crate::backups::gc::PauseHook;
use crate::backups::lock::{Acquired, Admission, OperationKey, OperationKind};
use crate::db::testing::insert_game;
use crate::events::{BackupOperation, BackupProgress};

fn sha(content: &[u8]) -> String {
    crate::backups::blobs::hex(&sha2::Sha256::digest(content))
}

fn write(folder: &Path, relative: &str, content: &[u8]) {
    std::fs::write(folder.join(relative), content).expect("write");
}

async fn blob_file(core: &Core, sha256: &str) -> std::path::PathBuf {
    let root = core.backups().root().await.expect("root");
    root.blobs().join(&sha256[..2]).join(sha256)
}

async fn has_row(core: &Core, sha256: &str) -> bool {
    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM backup_blob WHERE sha256 = ?1")
        .bind(sha256)
        .fetch_one(core.pool())
        .await
        .expect("count")
        > 0
}

/// Every `backup_snapshot_file` row has its blob row and its blob file.
async fn assert_every_file_has_its_blob(core: &Core) {
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT f.sha256, b.sha256 FROM backup_snapshot_file f
         LEFT JOIN backup_blob b ON b.sha256 = f.sha256",
    )
    .fetch_all(core.pool())
    .await
    .expect("rows");
    for (sha256, row) in rows {
        assert!(row.is_some(), "a file row without its blob row");
        assert!(
            blob_file(core, &sha256).await.is_file(),
            "a file row whose blob file is missing"
        );
    }
}

/// A game whose save folder is a new temporary folder.
async fn game(core: &Core, name: &str) -> (GameId, tempfile::TempDir) {
    let saves = super::tempdir().expect("tempdir");
    let game = insert_game(core, name).await;
    pick(core, game, saves.path()).await.expect("pick");
    (game, saves)
}

#[tokio::test]
async fn a_blob_of_a_deleted_snapshot_goes_and_a_shared_one_stays() {
    let core = core().await;
    let (game, saves) = game(&core, "Game").await;
    write(saves.path(), "a.sav", b"shared");
    write(saves.path(), "b.sav", b"only-first");
    let first = core
        .backups()
        .snapshot_create(game, None)
        .await
        .expect("snapshot");
    write(saves.path(), "b.sav", b"only-second");
    core.backups()
        .snapshot_create(game, None)
        .await
        .expect("snapshot");
    core.backups()
        .snapshot_delete_unconfirmed(first.snapshot.id)
        .await
        .expect("delete");
    let mut rx = core.events().subscribe();
    core.backups().gc_db().await;

    assert!(!has_row(&core, &sha(b"only-first")).await);
    assert!(!blob_file(&core, &sha(b"only-first")).await.exists());
    for kept in [&b"shared"[..], b"only-second"] {
        assert!(has_row(&core, &sha(kept)).await);
        assert!(blob_file(&core, &sha(kept)).await.is_file());
    }
    assert_every_file_has_its_blob(&core).await;

    let mut progress = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let CoreEvent::BackupProgress(p) = event {
            progress.push(p);
        }
    }
    let last: &BackupProgress = progress.last().expect("progress");
    assert_eq!(last.operation, BackupOperation::Gc);
    assert_eq!(last.game_id, None);
    assert!(last.finished);
    assert_eq!(last.done_files, 1);
}

/// Sets a file's modification time `age` into the past.
fn make_old(path: &Path, age: Duration) {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open");
    file.set_modified(SystemTime::now() - age).expect("mtime");
}

#[tokio::test]
async fn the_full_scan_deletes_leftovers_and_leaves_other_names_alone() {
    let core = core().await;
    let (game, saves) = game(&core, "Game").await;
    write(saves.path(), "a.sav", b"kept");
    core.backups()
        .snapshot_create(game, None)
        .await
        .expect("snapshot");
    let root = core.backups().root().await.expect("root");
    let blobs = root.blobs();
    let kept = sha(b"kept");

    // A blob file without a row, in its folder.
    let orphan = sha(b"orphan");
    let orphan_dir = blobs.join(&orphan[..2]);
    std::fs::create_dir_all(&orphan_dir).expect("mkdir");
    std::fs::write(orphan_dir.join(&orphan), b"orphan").expect("write");
    // Temporary files: an old one and a new one.
    let old_tmp = blobs.join(&kept[..2]).join(format!("{kept}.abc.tmp"));
    std::fs::write(&old_tmp, b"x").expect("write");
    make_old(&old_tmp, Duration::from_secs(2 * 3600));
    let new_tmp = blobs.join(&kept[..2]).join(format!("{kept}.def.tmp"));
    std::fs::write(&new_tmp, b"x").expect("write");
    // Names that are not blobs: they stay.
    let notes = blobs.join(&kept[..2]).join("notes.txt");
    std::fs::write(&notes, b"x").expect("write");
    let wrong_shard = sha(b"wrong");
    let wrong_dir = blobs.join(if wrong_shard.starts_with("00") {
        "01"
    } else {
        "00"
    });
    std::fs::create_dir_all(&wrong_dir).expect("mkdir");
    std::fs::write(wrong_dir.join(&wrong_shard), b"wrong").expect("write");
    let other_folder = blobs.join("not-a-shard");
    std::fs::create_dir_all(&other_folder).expect("mkdir");
    // An empty shard folder goes.
    let empty = blobs.join("ff");
    std::fs::create_dir_all(&empty).expect("mkdir");

    let Acquired::Run(guard) = core
        .backups()
        .lock()
        .acquire(OperationKey::global(OperationKind::Gc), Admission::Join)
        .await
        .expect("lock")
    else {
        panic!("joined")
    };
    core.backups().gc_full_locked(&guard).await.expect("gc");
    drop(guard);

    assert!(!orphan_dir.join(&orphan).exists(), "a blob without a row");
    assert!(!old_tmp.exists(), "an old .tmp file");
    assert!(new_tmp.exists(), "a new .tmp file stays");
    assert!(notes.exists());
    assert!(
        wrong_dir.join(&wrong_shard).exists(),
        "a blob in the wrong folder stays"
    );
    assert!(other_folder.is_dir());
    assert!(!empty.exists(), "an empty shard folder goes");
    assert!(blob_file(&core, &kept).await.is_file());
    assert_every_file_has_its_blob(&core).await;
}

#[cfg(unix)]
#[tokio::test]
async fn the_full_scan_never_follows_a_link() {
    let core = core().await;
    let (game, saves) = game(&core, "Game").await;
    write(saves.path(), "a.sav", b"kept");
    core.backups()
        .snapshot_create(game, None)
        .await
        .expect("snapshot");
    let root = core.backups().root().await.expect("root");
    let outside = super::tempdir().expect("tempdir");
    let victim_sha = sha(b"victim");
    std::fs::write(outside.path().join(&victim_sha), b"victim").expect("write");
    // A linked shard folder, and a link named as a blob.
    let linked_shard = root.blobs().join(&victim_sha[..2]);
    if !linked_shard.exists() {
        std::os::unix::fs::symlink(outside.path(), &linked_shard).expect("symlink");
    }
    let kept = sha(b"kept");
    let link_blob = root.blobs().join(&kept[..2]).join(sha(b"link"));
    std::os::unix::fs::symlink(outside.path().join(&victim_sha), &link_blob).expect("symlink");

    let Acquired::Run(guard) = core
        .backups()
        .lock()
        .acquire(OperationKey::global(OperationKind::Gc), Admission::Join)
        .await
        .expect("lock")
    else {
        panic!("joined")
    };
    core.backups().gc_full_locked(&guard).await.expect("gc");
    drop(guard);

    assert!(outside.path().join(&victim_sha).is_file());
    assert!(
        std::fs::symlink_metadata(&link_blob).is_ok(),
        "a link stays"
    );
}

/// The database step deletes through the handle of the blob's folder: a shard folder swapped
/// for a link is never entered, and the file of that name outside stays.
#[cfg(unix)]
#[tokio::test]
async fn the_database_step_never_deletes_through_a_link() {
    let core = core().await;
    let (game, saves) = game(&core, "Game").await;
    write(saves.path(), "a.sav", b"doomed");
    let first = core
        .backups()
        .snapshot_create(game, None)
        .await
        .expect("snapshot");
    let doomed = sha(b"doomed");
    let shard = blob_file(&core, &doomed)
        .await
        .parent()
        .expect("shard")
        .to_path_buf();
    // The shard folder becomes a link to a folder outside that holds a file of the same name.
    let outside = super::tempdir().expect("tempdir");
    std::fs::write(outside.path().join(&doomed), b"outside").expect("write");
    std::fs::remove_dir_all(&shard).expect("rm");
    std::os::unix::fs::symlink(outside.path(), &shard).expect("symlink");

    core.backups()
        .snapshot_delete_unconfirmed(first.snapshot.id)
        .await
        .expect("delete");
    core.backups().gc_db().await;
    assert!(!has_row(&core, &doomed).await, "the row goes");
    assert_eq!(
        std::fs::read(outside.path().join(&doomed)).expect("read"),
        b"outside"
    );
}

/// Game A's snapshot holds `content`; it is deleted, so its blob has no reference left. Game B's
/// save folder holds the same content.
async fn unreferenced_blob_and_a_game_that_reuses_it(
    core: &Core,
    content: &[u8],
) -> (GameId, [tempfile::TempDir; 2]) {
    let (a, saves_a) = game(core, "A").await;
    let (b, saves_b) = game(core, "B").await;
    write(saves_a.path(), "s.sav", content);
    write(saves_b.path(), "s.sav", content);
    let created = core
        .backups()
        .snapshot_create(a, None)
        .await
        .expect("snapshot");
    core.backups()
        .snapshot_delete_unconfirmed(created.snapshot.id)
        .await
        .expect("delete");
    assert!(has_row(core, &sha(content)).await);
    (b, [saves_a, saves_b])
}

#[tokio::test]
async fn gc_waits_for_a_snapshot_that_decided_to_reuse_a_blob() {
    let core = core().await;
    let (b, _saves) = unreferenced_blob_and_a_game_that_reuses_it(&core, b"reused").await;
    let hook = PauseHook {
        reached: Arc::new(Notify::new()),
        resume: Arc::new(Notify::new()),
    };
    core.backups().set_pause_before_insert(Some(hook.clone()));
    let snapshot = {
        let core = core.clone();
        tokio::spawn(async move { core.backups().snapshot_create(b, None).await })
    };
    // The snapshot saw the row, reused the blob and holds the lock.
    hook.reached.notified().await;
    core.backups().set_pause_before_insert(None);
    let gc = {
        let core = core.clone();
        tokio::spawn(async move { core.backups().gc_db().await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!gc.is_finished(), "GC waits for the root lock");
    assert!(blob_file(&core, &sha(b"reused")).await.is_file());
    hook.resume.notify_one();
    snapshot.await.expect("join").expect("snapshot");
    gc.await.expect("join");
    assert!(has_row(&core, &sha(b"reused")).await);
    assert_every_file_has_its_blob(&core).await;
}

#[tokio::test]
async fn a_snapshot_after_gc_writes_the_blob_again() {
    let core = core().await;
    let (b, _saves) = unreferenced_blob_and_a_game_that_reuses_it(&core, b"again").await;
    // GC holds the lock first; the snapshot queues behind it.
    let Acquired::Run(guard) = core
        .backups()
        .lock()
        .acquire(OperationKey::global(OperationKind::Gc), Admission::Join)
        .await
        .expect("lock")
    else {
        panic!("joined")
    };
    let snapshot = {
        let core = core.clone();
        tokio::spawn(async move { core.backups().snapshot_create(b, None).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !snapshot.is_finished(),
        "the snapshot waits for the root lock"
    );
    core.backups().gc_db_locked(&guard).await.expect("gc");
    assert!(!has_row(&core, &sha(b"again")).await);
    assert!(!blob_file(&core, &sha(b"again")).await.exists());
    drop(guard);
    snapshot.await.expect("join").expect("snapshot");
    assert!(has_row(&core, &sha(b"again")).await);
    assert_every_file_has_its_blob(&core).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gc_and_snapshots_that_reuse_blobs_never_lose_a_blob() {
    let core = core().await;
    for round in 0..20_u32 {
        let content = format!("round {round}");
        let (b, _saves) =
            unreferenced_blob_and_a_game_that_reuses_it(&core, content.as_bytes()).await;
        let (snapshot, ()) = tokio::join!(
            core.backups().snapshot_create(b, None),
            core.backups().gc_db()
        );
        snapshot.expect("snapshot");
        assert_every_file_has_its_blob(&core).await;
        core.backups().gc_db().await;
        assert_every_file_has_its_blob(&core).await;
    }
}
