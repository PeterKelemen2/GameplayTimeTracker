//! Moving the backups root: the checks of the picked folder, the copy, a damaged blob, the
//! database write and moving back to the default.

use std::path::PathBuf;
use std::sync::Mutex;

use sha2::Digest as _;

use super::*;
use crate::backups::{
    BackupConfirmRequest, BackupConfirmer, BackupFailure, ROOT_DIR_KEY, RootChangeOutcome,
};
use crate::db::testing::insert_game;
use crate::error::CoreError;
use crate::events::{BackupOperation, BackupProgress};
use crate::launcher::Confirmation;

/// Answers every confirmation with `answer`, and keeps the requests.
struct Answer {
    answer: Confirmation,
    asked: Mutex<Vec<BackupConfirmRequest>>,
}

impl Answer {
    fn new(answer: Confirmation) -> Self {
        Self {
            answer,
            asked: Mutex::new(Vec::new()),
        }
    }
}

impl BackupConfirmer for Answer {
    async fn confirm(&self, request: &BackupConfirmRequest) -> Confirmation {
        self.asked.lock().expect("lock").push(request.clone());
        self.answer
    }
}

fn sha(content: &[u8]) -> String {
    crate::backups::blobs::hex(&sha2::Sha256::digest(content))
}

/// A game with a snapshot of two files.
async fn game_with_snapshot(core: &Core) -> (GameId, tempfile::TempDir) {
    let saves = super::tempdir().expect("tempdir");
    let game = insert_game(core, "Game").await;
    pick(core, game, saves.path()).await.expect("pick");
    std::fs::write(saves.path().join("a.sav"), b"alpha").expect("write");
    std::fs::write(saves.path().join("b.sav"), b"beta").expect("write");
    core.backups()
        .snapshot_create(game, None)
        .await
        .expect("snapshot");
    (game, saves)
}

async fn change(core: &Core, picked: &Path) -> crate::error::CoreResult<RootChangeOutcome> {
    core.backups()
        .root_change_with(picked, &Answer::new(Confirmation::Approved), &known())
        .await
}

/// The reason of a `backups.root_rejected`.
fn rejected_reason(error: &CoreError) -> String {
    match error {
        CoreError::Backup {
            failure: BackupFailure::RootRejected,
            details: Some(details),
            ..
        } => details["reason"].as_str().expect("reason").to_owned(),
        other => panic!("not root_rejected: {other:?}"),
    }
}

async fn stored_root(core: &Core) -> Option<String> {
    sqlx::query_scalar("SELECT value FROM application_settings WHERE key = ?1")
        .bind(ROOT_DIR_KEY)
        .fetch_optional(core.pool())
        .await
        .expect("read")
}

fn blob_in(root: &Path, content: &[u8]) -> PathBuf {
    let sha = sha(content);
    root.join("blobs").join(&sha[..2]).join(sha)
}

#[tokio::test]
async fn a_move_copies_every_blob_and_switches_the_root() {
    let core = core().await;
    let (game, saves) = game_with_snapshot(&core).await;
    let old = core.backups().root().await.expect("root");
    let target = super::tempdir().expect("tempdir");
    let mut rx = core.events().subscribe();
    let answer = Answer::new(Confirmation::Approved);
    let outcome = core
        .backups()
        .root_change_with(target.path(), &answer, &known())
        .await
        .expect("move");
    let RootChangeOutcome::Moved { root, left_behind } = outcome else {
        panic!("not moved: {outcome:?}");
    };
    assert_eq!(left_behind, 0);
    assert!(!root.is_default);
    assert_eq!(root.path, target.path().to_str().expect("utf-8"));
    let asked = answer.asked.lock().expect("lock").clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].approve, "Move");
    assert!(
        asked[0].message.lines().any(|l| l == "Files: 2"),
        "{}",
        asked[0].message
    );
    assert!(asked[0].message.lines().any(|l| l == "Size: 9 bytes"));

    for content in [&b"alpha"[..], b"beta"] {
        assert_eq!(
            std::fs::read(blob_in(target.path(), content)).expect("new blob"),
            content
        );
        assert!(
            !blob_in(&old.path, content).exists(),
            "the old blob is deleted"
        );
    }
    assert!(!old.blobs().exists(), "the old blobs folder is gone");
    assert!(old.path.is_dir(), "the old root folder stays");
    assert_eq!(
        stored_root(&core).await,
        Some(serde_json::json!(target.path().to_str().expect("utf-8")).to_string())
    );
    assert_eq!(
        core.backups().root().await.expect("root").path,
        target.path()
    );
    let progress: Vec<BackupProgress> = std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|event| match event {
            CoreEvent::BackupProgress(p) => Some(p),
            _ => None,
        })
        .collect();
    let last = progress.last().expect("progress");
    assert_eq!(last.operation, BackupOperation::Move);
    assert!(last.finished);
    assert_eq!((last.done_files, last.total_files), (2, 2));

    // Snapshots use the new root.
    std::fs::write(saves.path().join("c.sav"), b"gamma").expect("write");
    core.backups()
        .snapshot_create(game, None)
        .await
        .expect("snapshot");
    assert!(blob_in(target.path(), b"gamma").is_file());
}

#[tokio::test]
async fn a_declined_move_changes_nothing() {
    let core = core().await;
    game_with_snapshot(&core).await;
    let old = core.backups().root().await.expect("root");
    let target = super::tempdir().expect("tempdir");
    let outcome = core
        .backups()
        .root_change_with(
            target.path(),
            &Answer::new(Confirmation::Declined),
            &known(),
        )
        .await
        .expect("move");
    assert_eq!(outcome, RootChangeOutcome::Declined);
    assert!(!target.path().join("blobs").exists());
    assert!(blob_in(&old.path, b"alpha").is_file());
    assert_eq!(stored_root(&core).await, None);
}

#[tokio::test]
async fn a_damaged_blob_stops_the_move_and_the_copies_are_deleted() {
    let core = core().await;
    game_with_snapshot(&core).await;
    let old = core.backups().root().await.expect("root");
    // Damage one blob of the old store.
    let damaged = blob_in(&old.path, b"beta");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&damaged, std::fs::Permissions::from_mode(0o600)).expect("mode");
    }
    std::fs::write(&damaged, b"not beta").expect("damage");
    let target = super::tempdir().expect("tempdir");
    let error = change(&core, target.path()).await.expect_err("damaged");
    assert_eq!(error.code(), "backups.move_failed");
    match &error {
        CoreError::Backup {
            details: Some(details),
            ..
        } => assert_eq!(details["reason"], "blob_corrupt"),
        other => panic!("{other:?}"),
    }
    assert!(
        !target.path().join("blobs").exists(),
        "the copies are deleted"
    );
    assert!(
        blob_in(&old.path, b"alpha").is_file(),
        "the old store stays"
    );
    assert_eq!(stored_root(&core).await, None, "the old root stays in use");
    assert!(core.backups().root().await.expect("root").is_default);
}

#[tokio::test]
async fn a_target_with_a_blob_store_is_refused() {
    let core = core().await;
    game_with_snapshot(&core).await;
    let target = super::tempdir().expect("tempdir");
    std::fs::create_dir(target.path().join("blobs")).expect("mkdir");
    std::fs::write(target.path().join("blobs").join("x"), b"x").expect("write");
    let error = change(&core, target.path()).await.expect_err("refused");
    assert_eq!(rejected_reason(&error), "blobs_not_empty");

    // An empty `blobs/` is fine.
    std::fs::remove_file(target.path().join("blobs").join("x")).expect("rm");
    change(&core, target.path()).await.expect("move");
}

#[tokio::test]
async fn a_target_inside_or_around_the_current_root_is_refused() {
    let core = core().await;
    game_with_snapshot(&core).await;
    let old = core.backups().root().await.expect("root");
    let inside = old.path.join("inside");
    std::fs::create_dir(&inside).expect("mkdir");
    let error = change(&core, &inside).await.expect_err("inside");
    assert_eq!(rejected_reason(&error), "current_root");
    let error = change(&core, &old.path).await.expect_err("same");
    assert_eq!(rejected_reason(&error), "current_root");
    // The data folder contains the default root.
    let error = change(&core, core.backups().data_folder())
        .await
        .expect_err("around");
    assert_eq!(rejected_reason(&error), "current_root");
}

#[tokio::test]
async fn a_target_inside_the_data_folder_is_refused() {
    let core = core().await;
    game_with_snapshot(&core).await;
    let target = super::tempdir().expect("tempdir");
    change(&core, target.path()).await.expect("move away");
    let other = core.backups().data_folder().join("other");
    std::fs::create_dir(&other).expect("mkdir");
    let error = change(&core, &other).await.expect_err("in data");
    assert_eq!(rejected_reason(&error), "gtt_data");
}

#[tokio::test]
async fn a_target_around_or_inside_a_save_folder_is_refused() {
    let core = core().await;
    let parent = super::tempdir().expect("tempdir");
    let saves = parent.path().join("saves");
    std::fs::create_dir(&saves).expect("mkdir");
    let game = insert_game(&core, "Game").await;
    pick(&core, game, &saves).await.expect("pick");
    let error = change(&core, parent.path()).await.expect_err("around");
    assert_eq!(rejected_reason(&error), "save_path");
    let error = change(&core, &saves).await.expect_err("same");
    assert_eq!(rejected_reason(&error), "save_path");
    let inside = saves.join("inside");
    std::fs::create_dir(&inside).expect("mkdir");
    let error = change(&core, &inside).await.expect_err("inside");
    assert_eq!(rejected_reason(&error), "save_path");
}

#[tokio::test]
async fn a_root_or_a_missing_folder_is_refused() {
    let core = core().await;
    let root = if cfg!(windows) { r"C:\" } else { "/" };
    let error = change(&core, Path::new(root)).await.expect_err("root");
    assert_eq!(rejected_reason(&error), "root");
    let gone = super::tempdir().expect("tempdir").path().join("gone");
    let error = change(&core, &gone).await.expect_err("missing");
    assert_eq!(rejected_reason(&error), "not_folder");
    let error = change(&core, Path::new("relative"))
        .await
        .expect_err("relative");
    assert_eq!(rejected_reason(&error), "invalid_path");
}

#[cfg(unix)]
#[tokio::test]
async fn a_linked_target_is_refused() {
    let core = core().await;
    let real = super::tempdir().expect("tempdir");
    let links = super::tempdir().expect("tempdir");
    let link = links.path().join("link");
    std::os::unix::fs::symlink(real.path(), &link).expect("symlink");
    let error = change(&core, &link).await.expect_err("link");
    assert_eq!(rejected_reason(&error), "link");
}

#[tokio::test]
async fn moving_back_to_the_default_root_removes_the_row() {
    let core = core().await;
    let (game, _saves) = game_with_snapshot(&core).await;
    let default = core.backups().root().await.expect("root").path;
    let target = super::tempdir().expect("tempdir");
    change(&core, target.path()).await.expect("move away");
    assert!(stored_root(&core).await.is_some());

    let outcome = change(&core, &default).await.expect("move back");
    let RootChangeOutcome::Moved { root, .. } = outcome else {
        panic!("not moved");
    };
    assert!(root.is_default);
    assert_eq!(stored_root(&core).await, None);
    assert!(blob_in(&default, b"alpha").is_file());
    assert!(!target.path().join("blobs").exists());
    assert!(target.path().is_dir(), "the old root folder stays");
    // Every snapshot still has its blobs.
    let files = core.backups().snapshots_list(game).await.expect("list");
    assert_eq!(files.len(), 1);
}

/// The clean-up of the old root deletes through folder handles: a `<aa>/` folder swapped for a
/// link is never entered, and the file of that name outside stays.
#[cfg(unix)]
#[test]
fn the_old_store_is_never_deleted_through_a_link() {
    let old = super::tempdir().expect("tempdir");
    let outside = super::tempdir().expect("tempdir");
    let linked = sha(b"linked");
    let plain = sha(b"plain");
    let blobs = old.path().join("blobs");
    std::fs::create_dir_all(blobs.join(&plain[..2])).expect("mkdir");
    std::fs::write(blobs.join(&plain[..2]).join(&plain), b"plain").expect("write");
    std::fs::write(outside.path().join(&linked), b"outside").expect("write");
    if !blobs.join(&linked[..2]).exists() {
        std::os::unix::fs::symlink(outside.path(), blobs.join(&linked[..2])).expect("symlink");
    }
    let root = crate::backups::BackupsRoot {
        path: old.path().to_path_buf(),
        is_default: false,
    };
    let left =
        crate::backups::root_move::delete_old(&root, &[(linked.clone(), 6), (plain.clone(), 5)]);
    assert_eq!(left, 1, "the linked blob is left behind");
    assert_eq!(
        std::fs::read(outside.path().join(&linked)).expect("read"),
        b"outside"
    );
    assert!(
        !blobs.join(&plain[..2]).exists(),
        "the plain blob and its folder go"
    );
    assert!(
        std::fs::symlink_metadata(blobs.join(&linked[..2])).is_ok(),
        "the link stays"
    );
}
