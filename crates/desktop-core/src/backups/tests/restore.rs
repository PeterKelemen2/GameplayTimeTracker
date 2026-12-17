//! Restores ([ADR 0028] § Restore): the plan, the native confirmation and its text, the
//! "game runs" checks, the `pre_restore` snapshot, and above all the safety of every write and
//! delete: links, junctions, unsafe stored paths and refused save folders.
//!
//! [ADR 0028]: ../../../../../docs/decisions/0028-save-snapshots-and-restore.md

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use jiff::tz::TimeZone;
use serde_json::json;

use super::*;
use crate::backups::{
    BackupConfirmRequest, BackupConfirmer, RESTORE_TMP_SUFFIX, RestoreConfirmInfo, RestoreOutcome,
    RestoreSummary, SnapshotCreated, SnapshotTrigger, restore_confirm_request,
};
use crate::db::testing::insert_game;
use crate::error::CoreResult;
use crate::events::{BackupOperation, BackupProgress};
use crate::ids::{SessionId, SnapshotId};
use crate::launcher::Confirmation;
use crate::tracker::UnwrittenSession;

type Action = Pin<Box<dyn Future<Output = ()> + Send>>;

/// The native dialog of a test: it records each request, runs `during` while it is "open", and
/// answers `answer`.
struct Dialog {
    answer: Confirmation,
    asked: Mutex<Vec<BackupConfirmRequest>>,
    during: Mutex<Option<Action>>,
}

impl Dialog {
    fn approving() -> Self {
        Self::answering(Confirmation::Approved)
    }

    fn answering(answer: Confirmation) -> Self {
        Self {
            answer,
            asked: Mutex::default(),
            during: Mutex::default(),
        }
    }

    /// Runs `action` while the dialog is open.
    fn during(self, action: impl Future<Output = ()> + Send + 'static) -> Self {
        *self.during.lock().expect("lock") = Some(Box::pin(action));
        self
    }

    fn asked(&self) -> Vec<BackupConfirmRequest> {
        self.asked.lock().expect("lock").clone()
    }
}

impl BackupConfirmer for Dialog {
    async fn confirm(&self, request: &BackupConfirmRequest) -> Confirmation {
        self.asked.lock().expect("lock").push(request.clone());
        let action = self.during.lock().expect("lock").take();
        if let Some(action) = action {
            action.await;
        }
        self.answer
    }
}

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

fn read(folder: &Path, relative: &str) -> Option<Vec<u8>> {
    std::fs::read(folder.join(relative)).ok()
}

async fn snapshot(core: &Core, game: GameId) -> SnapshotCreated {
    core.backups()
        .snapshot_create(game, None)
        .await
        .expect("snapshot")
}

async fn restore(
    core: &Core,
    id: SnapshotId,
    exact: bool,
    dialog: &Dialog,
) -> CoreResult<RestoreOutcome> {
    core.backups()
        .restore_with(id, exact, dialog, known())
        .await
}

fn restored(outcome: RestoreOutcome) -> RestoreSummary {
    match outcome {
        RestoreOutcome::Restored(summary) => summary,
        RestoreOutcome::Declined => panic!("declined"),
    }
}

async fn snapshots_of(core: &Core, game: GameId) -> Vec<crate::backups::Snapshot> {
    core.backups().snapshots_list(game).await.expect("list")
}

async fn pre_restore_count(core: &Core, game: GameId) -> usize {
    snapshots_of(core, game)
        .await
        .iter()
        .filter(|s| s.trigger == SnapshotTrigger::PreRestore)
        .count()
}

/// Writes a stored column of every row of `backup_snapshot_file` with `relative_path = from`, as
/// an old version, a damaged database or an import could have left it.
async fn set_row_path(core: &Core, id: SnapshotId, from: &str, to: &str) {
    let done = sqlx::query(
        "UPDATE backup_snapshot_file SET relative_path = ?3
         WHERE snapshot_id = ?1 AND relative_path = ?2",
    )
    .bind(id)
    .bind(from)
    .bind(to)
    .execute(core.pool())
    .await
    .expect("update");
    assert_eq!(done.rows_affected(), 1);
}

/// Writes the stored save path directly, bypassing the picker's checks.
async fn set_save_path(core: &Core, game: GameId, path: &str) {
    sqlx::query("UPDATE game_backup_config SET save_path = ?2 WHERE game_id = ?1")
        .bind(game)
        .bind(path)
        .execute(core.pool())
        .await
        .expect("update");
}

fn text(path: &Path) -> String {
    path.to_str().expect("utf-8").to_owned()
}

fn code(result: CoreResult<RestoreOutcome>) -> String {
    result.expect_err("refused").code()
}

fn detail(error: &crate::error::CoreError, key: &str) -> Option<serde_json::Value> {
    crate::error::ErrorPayload::from(error)
        .details
        .and_then(|d| d.get(key).cloned())
}

/// The names in `folder`, sorted.
fn names(folder: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(folder)
        .expect("read dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    found.sort();
    found
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).expect("symlink");
}

// ---------------------------------------------------------------------------------------------
// The happy paths
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_restore_writes_the_snapshot_back_and_keeps_other_files() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot1.sav", b"one");
    write(saves.path(), "deep/er/slot2.sav", b"two");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;

    write(saves.path(), "slot1.sav", b"changed");
    std::fs::remove_dir_all(saves.path().join("deep")).expect("rm");
    write(saves.path(), "new.sav", b"new");

    let dialog = Dialog::approving();
    let summary = restored(
        restore(&core, taken.snapshot.id, false, &dialog)
            .await
            .expect("restore"),
    );
    assert_eq!(summary.files_written, 2);
    assert_eq!(summary.files_deleted, 0);
    assert!(summary.links_left.is_empty());
    assert_eq!(
        read(saves.path(), "slot1.sav").as_deref(),
        Some(&b"one"[..])
    );
    assert_eq!(
        read(saves.path(), "deep/er/slot2.sav").as_deref(),
        Some(&b"two"[..])
    );
    // Not exact: a file that the snapshot does not hold stays.
    assert_eq!(read(saves.path(), "new.sav").as_deref(), Some(&b"new"[..]));
    // No `.tmp` file stays behind.
    assert_eq!(names(saves.path()), ["deep", "new.sav", "slot1.sav"]);

    let asked = dialog.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].approve, "Restore");
    assert!(asked[0].message.contains("Files to write: 2 (6 bytes)"));
    assert!(!asked[0].message.contains("Files to delete"));

    // The restored file has the snapshot's time.
    let row_mtime = core
        .backups()
        .snapshot_files(taken.snapshot.id, None)
        .await
        .expect("files")
        .into_iter()
        .find(|f| f.relative_path == "slot1.sav")
        .expect("row")
        .mtime;
    let metadata = std::fs::metadata(saves.path().join("slot1.sav")).expect("metadata");
    assert_eq!(super::super::folder::mtime_ms(&metadata), row_mtime);

    // The pre-restore snapshot holds the files as they were.
    let pre = summary
        .pre_restore_snapshot_id
        .expect("pre-restore snapshot");
    let snapshots = snapshots_of(&core, game).await;
    let pre_row = snapshots.iter().find(|s| s.id == pre).expect("listed");
    assert_eq!(pre_row.trigger, SnapshotTrigger::PreRestore);
    assert_eq!(pre_row.file_count, 2);
}

#[tokio::test]
async fn restoring_the_pre_restore_snapshot_brings_the_files_back() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot.sav", b"old");
    let game = game_with(&core, saves.path(), json!({})).await;
    let old = snapshot(&core, game).await;
    write(saves.path(), "slot.sav", b"current");
    write(saves.path(), "extra.sav", b"extra");

    let summary = restored(
        restore(&core, old.snapshot.id, true, &Dialog::approving())
            .await
            .expect("restore"),
    );
    assert_eq!(read(saves.path(), "slot.sav").as_deref(), Some(&b"old"[..]));
    assert_eq!(read(saves.path(), "extra.sav"), None);
    assert_eq!(summary.files_deleted, 1);

    let undo = summary.pre_restore_snapshot_id.expect("pre-restore");
    restored(
        restore(&core, undo, true, &Dialog::approving())
            .await
            .expect("undo"),
    );
    assert_eq!(
        read(saves.path(), "slot.sav").as_deref(),
        Some(&b"current"[..])
    );
    assert_eq!(
        read(saves.path(), "extra.sav").as_deref(),
        Some(&b"extra"[..])
    );
}

#[tokio::test]
async fn declining_writes_nothing_and_makes_no_pre_restore_snapshot() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot.sav", b"old");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;
    write(saves.path(), "slot.sav", b"current");
    write(saves.path(), "extra.sav", b"extra");

    for exact in [false, true] {
        let dialog = Dialog::answering(Confirmation::Declined);
        let outcome = restore(&core, taken.snapshot.id, exact, &dialog)
            .await
            .expect("declined");
        assert_eq!(outcome, RestoreOutcome::Declined);
        assert_eq!(dialog.asked().len(), 1);
    }
    assert_eq!(
        read(saves.path(), "slot.sav").as_deref(),
        Some(&b"current"[..])
    );
    assert_eq!(
        read(saves.path(), "extra.sav").as_deref(),
        Some(&b"extra"[..])
    );
    assert_eq!(pre_restore_count(&core, game).await, 0);
    assert!(!core.backups().restoring().contains(game));
}

#[tokio::test]
async fn a_restore_sends_progress_and_marks_the_game_while_it_runs() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "a.sav", b"aa");
    write(saves.path(), "b.sav", b"bbb");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;
    let mut rx = core.events().subscribe();

    let marked = Arc::new(Mutex::new(None));
    let dialog = {
        let core = core.clone();
        let marked = Arc::clone(&marked);
        Dialog::approving().during(async move {
            *marked.lock().expect("lock") = Some(core.backups().restoring().contains(game));
        })
    };
    restored(
        restore(&core, taken.snapshot.id, false, &dialog)
            .await
            .expect("restore"),
    );
    assert_eq!(*marked.lock().expect("lock"), Some(true));
    assert!(!core.backups().restoring().contains(game));

    let mut last = None;
    while let Ok(event) = rx.try_recv() {
        if let crate::events::CoreEvent::BackupProgress(progress) = event
            && progress.operation == BackupOperation::Restore
        {
            last = Some(progress);
        }
    }
    assert_eq!(
        last,
        Some(BackupProgress {
            game_id: Some(game),
            operation: BackupOperation::Restore,
            done_files: 2,
            total_files: 2,
            done_bytes: 5,
            total_bytes: 5,
            finished: true,
        })
    );
}

#[tokio::test]
async fn a_missing_save_folder_is_created_but_not_its_parent() {
    let core = core().await;
    let base = super::tempdir().expect("tempdir");
    let saves = base.path().join("saves");
    write(&saves, "sub/a.sav", b"a");
    let game = game_with(&core, &saves, json!({})).await;
    let taken = snapshot(&core, game).await;

    std::fs::remove_dir_all(&saves).expect("rm");
    let summary = restored(
        restore(&core, taken.snapshot.id, false, &Dialog::approving())
            .await
            .expect("restore"),
    );
    assert_eq!(read(&saves, "sub/a.sav").as_deref(), Some(&b"a"[..]));
    // Nothing to undo: no pre-restore snapshot.
    assert_eq!(summary.pre_restore_snapshot_id, None);

    let deeper = base.path().join("gone/saves");
    set_save_path(&core, game, &text(&deeper)).await;
    let dialog = Dialog::approving();
    assert_eq!(
        code(restore(&core, taken.snapshot.id, false, &dialog).await),
        "backups.save_path_missing"
    );
    assert!(dialog.asked().is_empty());
    assert!(!base.path().join("gone").exists());
}

#[tokio::test]
async fn a_soft_deleted_games_snapshot_can_be_restored() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "a.sav", b"a");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;
    core.games().delete(game).await.expect("delete");
    std::fs::remove_file(saves.path().join("a.sav")).expect("rm");
    restored(
        restore(&core, taken.snapshot.id, false, &Dialog::approving())
            .await
            .expect("restore"),
    );
    assert_eq!(read(saves.path(), "a.sav").as_deref(), Some(&b"a"[..]));
}

#[tokio::test]
async fn the_preview_counts_and_lists_what_an_exact_restore_deletes() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "a.sav", b"aaaa");
    write(saves.path(), "notes.txt", b"n");
    let game = game_with(
        &core,
        saves.path(),
        json!({ "include_globs": ["**/*.sav"] }),
    )
    .await;
    let taken = snapshot(&core, game).await;
    write(saves.path(), "b.sav", b"b");
    write(saves.path(), "sub/c.sav", b"c");

    let preview = core
        .backups()
        .restore_preview_with(taken.snapshot.id, true, known())
        .await
        .expect("preview");
    assert_eq!(preview.write_count, 1);
    assert_eq!(preview.write_bytes, 4);
    assert_eq!(preview.delete_count, 2);
    assert_eq!(preview.delete_paths, ["b.sav", "sub/c.sav"]);

    let not_exact = core
        .backups()
        .restore_preview_with(taken.snapshot.id, false, known())
        .await
        .expect("preview");
    assert_eq!(not_exact.delete_count, 0);
    assert!(not_exact.delete_paths.is_empty());
    // The preview changed nothing.
    assert!(saves.path().join("b.sav").exists());
    assert_eq!(pre_restore_count(&core, game).await, 0);
}

#[tokio::test]
async fn failures_before_the_dialog() {
    let core = core().await;
    let error = core
        .backups()
        .restore_with(SnapshotId::generate(), false, &Dialog::approving(), known())
        .await
        .expect_err("unknown");
    assert_eq!(error.code(), "backups.snapshot_not_found");

    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "a.sav", b"a");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;
    core.backups().config_clear(game).await.expect("clear");
    let dialog = Dialog::approving();
    assert_eq!(
        code(restore(&core, taken.snapshot.id, false, &dialog).await),
        "backups.no_config"
    );
    assert!(dialog.asked().is_empty());
}

#[tokio::test]
async fn a_second_restore_of_the_game_is_busy_while_the_first_one_asks() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "a.sav", b"a");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;
    let second = Arc::new(Mutex::new(None));
    let dialog = {
        let core = core.clone();
        let second = Arc::clone(&second);
        let id = taken.snapshot.id;
        Dialog::answering(Confirmation::Declined).during(async move {
            let result = core
                .backups()
                .restore_with(id, false, &Dialog::approving(), known())
                .await;
            *second.lock().expect("lock") = Some(result.map_err(|e| e.code()));
        })
    };
    restore(&core, taken.snapshot.id, false, &dialog)
        .await
        .expect("declined");
    assert_eq!(
        second.lock().expect("lock").clone(),
        Some(Err("backups.busy".to_owned()))
    );
}

// ---------------------------------------------------------------------------------------------
// The game must not run
// ---------------------------------------------------------------------------------------------

async fn insert_running_session(core: &Core, game: GameId) {
    sqlx::query(
        "INSERT INTO game_session (id, game_id, local_user_id, started_at, ended_at, created_at)
         VALUES (?1, ?2, ?3, 0, NULL, 0)",
    )
    .bind(SessionId::generate())
    .bind(game)
    .bind(core.local_user_id())
    .execute(core.pool())
    .await
    .expect("session");
}

#[tokio::test]
async fn a_restore_is_refused_while_the_game_runs() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "a.sav", b"a");
    let game = game_with(&core, saves.path(), json!({})).await;
    let other = insert_game(&core, "Other").await;
    let taken = snapshot(&core, game).await;
    write(saves.path(), "a.sav", b"current");

    // Another game's session does not count.
    insert_running_session(&core, other).await;
    let declined = Dialog::answering(Confirmation::Declined);
    restore(&core, taken.snapshot.id, false, &declined)
        .await
        .expect("other game runs");

    insert_running_session(&core, game).await;
    let dialog = Dialog::approving();
    assert_eq!(
        code(restore(&core, taken.snapshot.id, true, &dialog).await),
        "backups.game_running"
    );
    assert!(dialog.asked().is_empty());
    assert_eq!(
        read(saves.path(), "a.sav").as_deref(),
        Some(&b"current"[..])
    );
    assert_eq!(pre_restore_count(&core, game).await, 0);
}

#[tokio::test]
async fn a_session_that_the_tracker_has_not_written_counts_as_running() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "a.sav", b"a");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;
    core.sessions().unwritten().lock().push(UnwrittenSession {
        session_id: SessionId::generate(),
        game_id: game,
        started_at: 0,
        ended_at: Some(1000),
    });
    let dialog = Dialog::approving();
    assert_eq!(
        code(restore(&core, taken.snapshot.id, false, &dialog).await),
        "backups.game_running"
    );
    assert!(dialog.asked().is_empty());
}

#[tokio::test]
async fn a_game_started_while_the_dialog_is_open_stops_the_restore() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "a.sav", b"a");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;
    write(saves.path(), "a.sav", b"current");
    let dialog = {
        let core = core.clone();
        Dialog::approving().during(async move { insert_running_session(&core, game).await })
    };
    assert_eq!(
        code(restore(&core, taken.snapshot.id, false, &dialog).await),
        "backups.game_running"
    );
    assert_eq!(
        read(saves.path(), "a.sav").as_deref(),
        Some(&b"current"[..])
    );
    assert_eq!(pre_restore_count(&core, game).await, 0);
}

// ---------------------------------------------------------------------------------------------
// Stored relative paths that break the rules
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn unsafe_stored_paths_are_refused_before_any_write() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "a.sav", b"a");
    write(saves.path(), "z.sav", b"z");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;
    write(saves.path(), "a.sav", b"current");
    let id = taken.snapshot.id;

    let unsafe_paths = [
        "CON",
        "con",
        "nul.txt",
        "sub/COM1",
        "COM1.sav",
        "LPT9.log",
        "aux",
        "a:b",
        "slot.sav:stream",
        "C:/Windows/evil.dll",
        "C:evil",
        "..",
        "../escape.sav",
        "sub/../../escape.sav",
        "/etc/passwd",
        "/abs.sav",
        "\\\\server\\share\\x",
        "sub\\..\\x",
        "a\\b",
        "trailing.",
        "trailing ",
        "sub./x",
        "sub /x",
        "a//b",
        "a/",
        "a\nb",
        "a\u{0}b",
    ];
    let mut current = "z.sav".to_owned();
    for bad in unsafe_paths {
        set_row_path(&core, id, &current, bad).await;
        current = bad.to_owned();
        for exact in [false, true] {
            let dialog = Dialog::approving();
            let result = restore(&core, id, exact, &dialog).await;
            assert_eq!(code(result), "backups.unsafe_path", "{bad:?}");
            assert!(dialog.asked().is_empty(), "{bad:?}: no dialog");
        }
    }
    // Nothing was written, nothing deleted, and no pre-restore snapshot was made.
    assert_eq!(
        read(saves.path(), "a.sav").as_deref(),
        Some(&b"current"[..])
    );
    assert_eq!(names(saves.path()), ["a.sav", "z.sav"]);
    assert_eq!(pre_restore_count(&core, game).await, 0);
    // Outside the save folder: nothing named like the bad paths appeared.
    let parent = saves.path().parent().expect("parent");
    assert!(!parent.join("escape.sav").exists());
}

// ---------------------------------------------------------------------------------------------
// A damaged blob
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_corrupt_blob_stops_the_restore_and_names_the_pre_restore_snapshot() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "a.sav", b"first");
    write(saves.path(), "b.sav", b"second");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;
    write(saves.path(), "a.sav", b"current a");
    write(saves.path(), "b.sav", b"current b");

    let rows = core
        .backups()
        .snapshot_files(taken.snapshot.id, None)
        .await
        .expect("files");
    let b = rows.iter().find(|r| r.relative_path == "b.sav").expect("b");
    let root = core.backups().root().await.expect("root").path;
    let blob = root.join("blobs").join(&b.sha256[..2]).join(&b.sha256);
    std::fs::write(&blob, b"tampered").expect("tamper");

    let error = restore(&core, taken.snapshot.id, false, &Dialog::approving())
        .await
        .expect_err("corrupt");
    assert_eq!(error.code(), "backups.blob_corrupt");
    let pre = detail(&error, "pre_restore_snapshot_id")
        .and_then(|v| v.as_str().map(str::to_owned))
        .expect("names the pre-restore snapshot");
    // `a.sav` comes first and was written; `b.sav` was not replaced by the tampered bytes.
    assert_eq!(read(saves.path(), "a.sav").as_deref(), Some(&b"first"[..]));
    assert_eq!(
        read(saves.path(), "b.sav").as_deref(),
        Some(&b"current b"[..])
    );
    assert!(
        !saves
            .path()
            .join(format!("b.sav{RESTORE_TMP_SUFFIX}"))
            .exists()
    );

    // The named snapshot is the pre-restore one, and brings the files back.
    let snapshots = snapshots_of(&core, game).await;
    let pre_row = snapshots
        .iter()
        .find(|s| s.id.to_string() == pre)
        .expect("listed");
    assert_eq!(pre_row.trigger, SnapshotTrigger::PreRestore);
    restored(
        restore(&core, pre_row.id, false, &Dialog::approving())
            .await
            .expect("undo"),
    );
    assert_eq!(
        read(saves.path(), "a.sav").as_deref(),
        Some(&b"current a"[..])
    );
}

#[tokio::test]
async fn quitting_stops_a_restore_between_two_files() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "a.sav", b"a");
    write(saves.path(), "b.sav", b"b");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;
    write(saves.path(), "a.sav", b"current a");
    write(saves.path(), "b.sav", b"current b");
    let backups = core.backups().clone();
    core.backups()
        .set_before_write(Some(Arc::new(move |path: &str| {
            if path == "a.sav" {
                backups.stop();
            }
        })));
    let error = restore(&core, taken.snapshot.id, false, &Dialog::approving())
        .await
        .expect_err("stopped");
    assert_eq!(error.code(), "backups.write_failed");
    assert!(detail(&error, "pre_restore_snapshot_id").is_some_and(|v| v.is_string()));
    assert_eq!(read(saves.path(), "a.sav").as_deref(), Some(&b"a"[..]));
    assert_eq!(
        read(saves.path(), "b.sav").as_deref(),
        Some(&b"current b"[..])
    );
}

// ---------------------------------------------------------------------------------------------
// Links in the save folder (Unix)
// ---------------------------------------------------------------------------------------------

/// A folder outside the save folder, with a file the tests check stays unchanged.
#[cfg(unix)]
fn outside() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = super::tempdir().expect("tempdir");
    let file = dir.path().join("precious.txt");
    std::fs::write(&file, b"precious").expect("write");
    (dir, file)
}

#[cfg(unix)]
fn assert_outside_untouched(dir: &Path) {
    assert_eq!(names(dir), ["precious.txt"]);
    assert_eq!(
        std::fs::read(dir.join("precious.txt")).expect("read"),
        b"precious"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_to_an_outside_folder_in_a_snapshot_path_is_refused() {
    let core = core().await;
    let (outside, _) = outside();
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "sub/precious.txt", b"from the snapshot");
    write(saves.path(), "sub/new.sav", b"new");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;

    // `sub` becomes a link to a folder outside the save folder.
    std::fs::remove_dir_all(saves.path().join("sub")).expect("rm");
    symlink(outside.path(), &saves.path().join("sub"));

    for exact in [false, true] {
        let error = restore(&core, taken.snapshot.id, exact, &Dialog::approving())
            .await
            .expect_err("refused");
        assert_eq!(error.code(), "backups.unsafe_path");
        assert_outside_untouched(outside.path());
    }
    // The link is left in place.
    assert!(
        std::fs::symlink_metadata(saves.path().join("sub"))
            .expect("link")
            .file_type()
            .is_symlink()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_as_an_intermediate_folder_deep_in_a_path_is_refused() {
    let core = core().await;
    let (outside, _) = outside();
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "a/b/c/slot.sav", b"slot");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;

    std::fs::remove_dir_all(saves.path().join("a/b")).expect("rm");
    symlink(outside.path(), &saves.path().join("a/b"));
    let error = restore(&core, taken.snapshot.id, false, &Dialog::approving())
        .await
        .expect_err("refused");
    assert_eq!(error.code(), "backups.unsafe_path");
    assert_outside_untouched(outside.path());
    assert!(!outside.path().join("c").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_at_the_final_file_name_is_refused_and_not_replaced() {
    let core = core().await;
    let (outside, precious) = outside();
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot.sav", b"from the snapshot");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;

    std::fs::remove_file(saves.path().join("slot.sav")).expect("rm");
    symlink(&precious, &saves.path().join("slot.sav"));
    for exact in [false, true] {
        let error = restore(&core, taken.snapshot.id, exact, &Dialog::approving())
            .await
            .expect_err("refused");
        assert_eq!(error.code(), "backups.unsafe_path");
        assert_outside_untouched(outside.path());
        assert!(
            std::fs::symlink_metadata(saves.path().join("slot.sav"))
                .expect("link")
                .file_type()
                .is_symlink(),
            "the link is not replaced"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_stale_tmp_file_that_is_a_link_is_refused_and_a_regular_one_replaced() {
    let core = core().await;
    let (outside, precious) = outside();
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot.sav", b"from the snapshot");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;
    let tmp = saves.path().join(format!("slot.sav{RESTORE_TMP_SUFFIX}"));

    symlink(&precious, &tmp);
    let error = restore(&core, taken.snapshot.id, false, &Dialog::approving())
        .await
        .expect_err("refused");
    assert_eq!(error.code(), "backups.unsafe_path");
    assert_outside_untouched(outside.path());
    assert!(
        std::fs::symlink_metadata(&tmp)
            .expect("link")
            .file_type()
            .is_symlink()
    );

    // A regular `.tmp` file from a crashed restore is replaced.
    std::fs::remove_file(&tmp).expect("rm");
    std::fs::write(&tmp, b"half written").expect("write");
    write(saves.path(), "slot.sav", b"current");
    restored(
        restore(&core, taken.snapshot.id, false, &Dialog::approving())
            .await
            .expect("restore"),
    );
    assert_eq!(
        read(saves.path(), "slot.sav").as_deref(),
        Some(&b"from the snapshot"[..])
    );
    assert!(!tmp.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn a_folder_swapped_for_a_link_while_the_dialog_is_open_is_refused() {
    let core = core().await;
    let (outside, _) = outside();
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "sub/slot.sav", b"slot");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;

    // Between the plan and the writes: the dialog is open.
    let sub = saves.path().join("sub");
    let target = outside.path().to_path_buf();
    let dialog = Dialog::approving().during(async move {
        std::fs::remove_dir_all(&sub).expect("rm");
        std::os::unix::fs::symlink(&target, &sub).expect("symlink");
    });
    let error = restore(&core, taken.snapshot.id, false, &dialog)
        .await
        .expect_err("refused");
    assert_eq!(error.code(), "backups.unsafe_path");
    assert_outside_untouched(outside.path());
}

#[cfg(unix)]
#[tokio::test]
async fn a_folder_swapped_for_a_link_during_the_writes_never_redirects_them() {
    let core = core().await;
    let (outside, _) = outside();
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "sub/a.sav", b"a");
    write(saves.path(), "sub/b.sav", b"b");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;

    // After `sub` was opened for `sub/a.sav`, it is moved away and a link to the outside folder
    // takes its name. The restore writes through the handle it holds, never through the name.
    let sub = saves.path().join("sub");
    let moved = saves.path().join("moved");
    let target = outside.path().to_path_buf();
    core.backups()
        .set_before_write(Some(Arc::new(move |path: &str| {
            if path == "sub/b.sav" {
                std::fs::rename(&sub, &moved).expect("move");
                std::os::unix::fs::symlink(&target, &sub).expect("symlink");
            }
        })));
    restored(
        restore(&core, taken.snapshot.id, false, &Dialog::approving())
            .await
            .expect("restore"),
    );
    assert_outside_untouched(outside.path());
    assert_eq!(
        read(saves.path(), "moved/b.sav").as_deref(),
        Some(&b"b"[..])
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_save_folder_that_is_a_link_is_refused() {
    let core = core().await;
    let (outside, _) = outside();
    let base = super::tempdir().expect("tempdir");
    let saves = base.path().join("saves");
    write(&saves, "slot.sav", b"slot");
    let game = game_with(&core, &saves, json!({})).await;
    let taken = snapshot(&core, game).await;
    std::fs::remove_dir_all(&saves).expect("rm");
    symlink(outside.path(), &saves);
    let error = restore(&core, taken.snapshot.id, false, &Dialog::approving())
        .await
        .expect_err("refused");
    assert_eq!(error.code(), "backups.unsafe_path");
    assert_outside_untouched(outside.path());
}

#[tokio::test]
async fn a_folder_at_a_file_name_is_refused() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot.sav", b"slot");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;
    std::fs::remove_file(saves.path().join("slot.sav")).expect("rm");
    write(saves.path(), "slot.sav/inner.txt", b"inner");
    let error = restore(&core, taken.snapshot.id, false, &Dialog::approving())
        .await
        .expect_err("refused");
    assert_eq!(error.code(), "backups.unsafe_path");
    assert_eq!(
        read(saves.path(), "slot.sav/inner.txt").as_deref(),
        Some(&b"inner"[..])
    );
}

// ---------------------------------------------------------------------------------------------
// The exact restore
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn an_exact_restore_deletes_only_files_in_the_scope_that_the_snapshot_does_not_hold() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot.sav", b"slot");
    write(saves.path(), "notes.txt", b"out of the scope");
    let game = game_with(
        &core,
        saves.path(),
        json!({ "include_globs": ["**/*.sav"] }),
    )
    .await;
    let taken = snapshot(&core, game).await;

    write(saves.path(), "new.sav", b"new");
    write(saves.path(), "sub/deep/new2.sav", b"new2");
    write(saves.path(), "other.txt", b"also out of the scope");
    std::fs::create_dir(saves.path().join("empty")).expect("mkdir");

    let dialog = Dialog::approving();
    let summary = restored(
        restore(&core, taken.snapshot.id, true, &dialog)
            .await
            .expect("restore"),
    );
    assert_eq!(summary.files_written, 1);
    assert_eq!(summary.files_deleted, 2);
    assert!(summary.not_deleted.is_empty());
    assert_eq!(read(saves.path(), "new.sav"), None);
    assert_eq!(read(saves.path(), "sub/deep/new2.sav"), None);
    // Out of the scope: untouched. Folders, also empty ones: never deleted.
    assert!(saves.path().join("notes.txt").exists());
    assert!(saves.path().join("other.txt").exists());
    assert!(saves.path().join("sub/deep").is_dir());
    assert!(saves.path().join("empty").is_dir());

    let request = &dialog.asked()[0];
    assert_eq!(request.approve, "Restore and delete");
    assert!(request.message.contains("Files to delete: 2"));
    assert!(request.message.contains("    new.sav\n"));
    assert!(request.message.contains("    sub/deep/new2.sav\n"));
}

#[cfg(unix)]
#[tokio::test]
async fn an_exact_restore_never_deletes_or_follows_links() {
    let core = core().await;
    let (outside, precious) = outside();
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot.sav", b"slot");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;

    symlink(&precious, &saves.path().join("linked.sav"));
    symlink(outside.path(), &saves.path().join("linked-folder"));
    write(saves.path(), "gone.sav", b"gone");

    let summary = restored(
        restore(&core, taken.snapshot.id, true, &Dialog::approving())
            .await
            .expect("restore"),
    );
    assert_eq!(summary.files_deleted, 1);
    let mut links = summary.links_left.clone();
    links.sort();
    assert_eq!(links, ["linked-folder", "linked.sav"]);
    assert!(
        std::fs::symlink_metadata(saves.path().join("linked.sav"))
            .expect("link")
            .file_type()
            .is_symlink()
    );
    assert!(
        std::fs::symlink_metadata(saves.path().join("linked-folder"))
            .expect("link")
            .file_type()
            .is_symlink()
    );
    assert_outside_untouched(outside.path());
}

#[cfg(unix)]
#[tokio::test]
async fn a_file_to_delete_that_became_a_link_is_left_in_place() {
    let core = core().await;
    let (outside, precious) = outside();
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "a.sav", b"a");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;
    write(saves.path(), "zz.sav", b"to delete");
    // After the pre-restore snapshot and the writes, right before the deletes: `zz.sav` is
    // swapped for a link. The hook runs before each write; the last write is `a.sav`.
    let swapped = saves.path().join("zz.sav");
    core.backups()
        .set_before_write(Some(Arc::new(move |path: &str| {
            if path == "a.sav" {
                std::fs::remove_file(&swapped).expect("rm");
                std::os::unix::fs::symlink(&precious, &swapped).expect("symlink");
            }
        })));
    let summary = restored(
        restore(&core, taken.snapshot.id, true, &Dialog::approving())
            .await
            .expect("restore"),
    );
    assert_eq!(summary.files_deleted, 0);
    assert_eq!(summary.links_left, ["zz.sav"]);
    assert!(
        std::fs::symlink_metadata(saves.path().join("zz.sav"))
            .expect("link")
            .file_type()
            .is_symlink()
    );
    assert_outside_untouched(outside.path());
}

/// A game whose snapshot was taken of `saves`, then whose stored save path is set to `path`
/// directly, as an old version or an imported row could have it.
async fn exact_into(core: &Core, saves: &Path, path: &str) -> (GameId, SnapshotId) {
    let game = game_with(core, saves, json!({})).await;
    let taken = snapshot(core, game).await;
    set_save_path(core, game, path).await;
    (game, taken.snapshot.id)
}

async fn assert_exact_rejected(
    core: &Core,
    id: SnapshotId,
    known: crate::backups::save_path::KnownFolders,
    reason: &str,
) {
    let dialog = Dialog::approving();
    let error = core
        .backups()
        .restore_with(id, true, &dialog, known)
        .await
        .expect_err("rejected");
    assert_eq!(error.code(), "backups.save_path_rejected", "{reason}");
    assert_eq!(
        detail(&error, "reason").and_then(|v| v.as_str().map(str::to_owned)),
        Some(reason.to_owned())
    );
    assert!(dialog.asked().is_empty());
}

#[tokio::test]
async fn an_exact_restore_into_the_home_or_a_known_user_folder_is_refused() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot.sav", b"slot");
    let home = super::tempdir().expect("home");
    write(home.path(), "keep.sav", b"keep");
    std::fs::create_dir(home.path().join("Documents")).expect("mkdir");
    write(home.path(), "Documents/keep.sav", b"keep");

    let mut with_home = known();
    with_home.home = Some(text(home.path()));
    let (_, id) = exact_into(&core, saves.path(), &text(home.path())).await;
    assert_exact_rejected(&core, id, with_home.clone(), "home").await;

    let documents = home.path().join("Documents");
    let (_, id) = exact_into(&core, saves.path(), &text(&documents)).await;
    let mut with_documents = with_home.clone();
    with_documents.user_folders = vec![text(&documents)];
    assert_exact_rejected(&core, id, with_documents, "user_folder").await;

    // Nothing was deleted.
    assert!(home.path().join("keep.sav").exists());
    assert!(documents.join("keep.sav").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn an_exact_restore_into_the_file_system_root_or_etc_is_refused() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot.sav", b"slot");
    let (_, id) = exact_into(&core, saves.path(), "/").await;
    assert_exact_rejected(&core, id, known(), "root").await;
    let (_, id) = exact_into(&core, saves.path(), "/etc").await;
    assert_exact_rejected(&core, id, known(), "system_folder").await;
}

#[tokio::test]
async fn an_exact_restore_into_gtts_data_or_the_backups_root_is_refused() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot.sav", b"slot");
    let data = core.backups().data_folder().to_path_buf();
    let (game, id) = exact_into(&core, saves.path(), &text(&data)).await;
    assert_exact_rejected(&core, id, known(), "gtt_data").await;
    let root = core.backups().root().await.expect("root").path;
    set_save_path(&core, game, &text(&root)).await;
    assert_exact_rejected(&core, id, known(), "gtt_data").await;
    // Not exact either: no restore ever writes into GTT's own data.
    let error = restore(&core, id, false, &Dialog::approving())
        .await
        .expect_err("refused");
    assert_eq!(error.code(), "backups.save_path_rejected");
    // The database and the blobs are still there.
    assert!(!names(&data).is_empty());
    assert!(root.join("blobs").is_dir());
}

#[cfg(unix)]
#[tokio::test]
async fn an_exact_restore_through_a_link_to_the_home_folder_is_refused() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot.sav", b"slot");
    let base = super::tempdir().expect("base");
    let home = base.path().join("home/user");
    write(&home, "keep.sav", b"keep");
    let mut with_home = known();
    with_home.home = Some(text(&home));

    // The save path itself is a link to the home folder.
    let links = super::tempdir().expect("links");
    let link = links.path().join("saves");
    symlink(&home, &link);
    let (game, id) = exact_into(&core, saves.path(), &text(&link)).await;
    assert_exact_rejected(&core, id, with_home.clone(), "home").await;

    // A link above the save path resolves it to the home folder.
    let parent_link = links.path().join("users");
    symlink(&base.path().join("home"), &parent_link);
    set_save_path(&core, game, &text(&parent_link.join("user"))).await;
    assert_exact_rejected(&core, id, with_home, "home").await;
    assert!(home.join("keep.sav").exists());
}

/// A parent of the save folder swapped for a link while the dialog is open cannot redirect the
/// writes: the plan's folder handle no longer resolves to the checked path, and nothing is
/// written, not even the `pre_restore` snapshot.
#[cfg(unix)]
#[tokio::test]
async fn a_parent_swapped_for_a_link_during_the_dialog_is_refused() {
    let core = core().await;
    let (outside, _) = outside();
    let base = super::tempdir().expect("tempdir");
    let saves = base.path().join("game/saves");
    write(&saves, "slot.sav", b"slot");
    let game = game_with(&core, &saves, json!({})).await;
    let taken = snapshot(&core, game).await;
    write(&saves, "slot.sav", b"changed");

    let game_folder = base.path().join("game");
    let moved = base.path().join("game-moved");
    let target = outside.path().to_path_buf();
    let dialog = Dialog::approving().during(async move {
        std::fs::rename(&game_folder, &moved).expect("rename");
        // `<outside>/saves` would get the files if the writes followed the path.
        symlink(&target, &game_folder);
    });
    let error = restore(&core, taken.snapshot.id, false, &dialog)
        .await
        .expect_err("refused");
    assert_eq!(error.code(), "backups.unsafe_path");
    assert_outside_untouched(outside.path());
    assert_eq!(
        read(&base.path().join("game-moved/saves"), "slot.sav").as_deref(),
        Some(&b"changed"[..])
    );
    assert_eq!(pre_restore_count(&core, game).await, 0);
}

/// The same for a missing save folder: the plan holds its parent's handle, and only the last
/// component is created from it.
#[cfg(unix)]
#[tokio::test]
async fn a_missing_save_folder_whose_parent_is_swapped_during_the_dialog_is_refused() {
    let core = core().await;
    let (outside, _) = outside();
    let base = super::tempdir().expect("tempdir");
    let saves = base.path().join("game/saves");
    write(&saves, "slot.sav", b"slot");
    let game = game_with(&core, &saves, json!({})).await;
    let taken = snapshot(&core, game).await;
    std::fs::remove_dir_all(&saves).expect("rm");

    let game_folder = base.path().join("game");
    let moved = base.path().join("game-moved");
    let target = outside.path().to_path_buf();
    let dialog = Dialog::approving().during(async move {
        std::fs::rename(&game_folder, &moved).expect("rename");
        symlink(&target, &game_folder);
    });
    let error = restore(&core, taken.snapshot.id, false, &dialog)
        .await
        .expect_err("refused");
    assert_eq!(error.code(), "backups.unsafe_path");
    assert_outside_untouched(outside.path());
    assert!(names(&base.path().join("game-moved")).is_empty());

    // Without the swap, the missing save folder is created from its parent's handle.
    std::fs::remove_file(base.path().join("game")).expect("rm link");
    std::fs::rename(base.path().join("game-moved"), base.path().join("game")).expect("rename");
    restored(
        restore(&core, taken.snapshot.id, false, &Dialog::approving())
            .await
            .expect("restore"),
    );
    assert_eq!(read(&saves, "slot.sav").as_deref(), Some(&b"slot"[..]));
}

/// When a link in the stored path leads elsewhere, the dialog names the folder that the files
/// really go to.
#[cfg(unix)]
#[tokio::test]
async fn the_dialog_names_the_resolved_folder_of_a_linked_path() {
    let core = core().await;
    let dir = super::tempdir().expect("tempdir");
    let base = std::fs::canonicalize(dir.path()).expect("canonicalize");
    let real = base.join("real/saves");
    write(&real, "slot.sav", b"slot");
    let game = game_with(&core, &real, json!({})).await;
    let taken = snapshot(&core, game).await;
    symlink(&base.join("real"), &base.join("linked"));
    set_save_path(&core, game, &text(&base.join("linked/saves"))).await;

    let dialog = Dialog::answering(Confirmation::Declined);
    let outcome = restore(&core, taken.snapshot.id, false, &dialog)
        .await
        .expect("asked");
    assert_eq!(outcome, RestoreOutcome::Declined);
    let message = &dialog.asked()[0].message;
    assert!(
        message.contains(&format!(
            "Save folder: {}",
            text(&base.join("linked/saves"))
        )),
        "{message}"
    );
    assert!(
        message.contains(&format!("Through links, the files go to: {}", text(&real))),
        "{message}"
    );

    // A path without links names one folder only.
    set_save_path(&core, game, &text(&real)).await;
    let dialog = Dialog::answering(Confirmation::Declined);
    restore(&core, taken.snapshot.id, false, &dialog)
        .await
        .expect("asked");
    assert!(!dialog.asked()[0].message.contains("Through links"));
}

/// Every restore runs the full save path check, not only an exact one.
#[tokio::test]
async fn a_restore_that_is_not_exact_into_the_home_folder_is_refused() {
    let core = core().await;
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot.sav", b"slot");
    let home = super::tempdir().expect("home");
    let mut with_home = known();
    with_home.home = Some(text(home.path()));
    let (_, id) = exact_into(&core, saves.path(), &text(home.path())).await;
    let dialog = Dialog::approving();
    let error = core
        .backups()
        .restore_with(id, false, &dialog, with_home)
        .await
        .expect_err("rejected");
    assert_eq!(error.code(), "backups.save_path_rejected");
    assert!(dialog.asked().is_empty());
    assert!(names(home.path()).is_empty());
}

// ---------------------------------------------------------------------------------------------
// Windows: junctions
// ---------------------------------------------------------------------------------------------

/// Makes `link` a junction to `target` with `mklink /J`, which needs no privilege.
#[cfg(windows)]
fn junction(target: &Path, link: &Path) {
    let status = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .status()
        .expect("mklink");
    assert!(status.success(), "mklink /J failed");
}

#[cfg(windows)]
#[tokio::test]
async fn a_junction_inside_the_save_folder_is_refused() {
    let core = core().await;
    let outside = super::tempdir().expect("outside");
    std::fs::write(outside.path().join("precious.txt"), b"precious").expect("write");
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "sub/precious.txt", b"from the snapshot");
    write(saves.path(), "sub/new.sav", b"new");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;

    std::fs::remove_dir_all(saves.path().join("sub")).expect("rm");
    junction(outside.path(), &saves.path().join("sub"));
    for exact in [false, true] {
        let error = restore(&core, taken.snapshot.id, exact, &Dialog::approving())
            .await
            .expect_err("refused");
        assert_eq!(error.code(), "backups.unsafe_path");
        assert_eq!(names(outside.path()), ["precious.txt"]);
        assert_eq!(
            std::fs::read(outside.path().join("precious.txt")).expect("read"),
            b"precious"
        );
    }
}

#[cfg(windows)]
#[tokio::test]
async fn an_exact_restore_never_deletes_a_junction_or_what_it_points_to() {
    let core = core().await;
    let outside = super::tempdir().expect("outside");
    std::fs::write(outside.path().join("precious.sav"), b"precious").expect("write");
    let saves = super::tempdir().expect("tempdir");
    write(saves.path(), "slot.sav", b"slot");
    let game = game_with(&core, saves.path(), json!({})).await;
    let taken = snapshot(&core, game).await;
    junction(outside.path(), &saves.path().join("linked"));

    let summary = restored(
        restore(&core, taken.snapshot.id, true, &Dialog::approving())
            .await
            .expect("restore"),
    );
    assert_eq!(summary.files_deleted, 0);
    assert_eq!(summary.links_left, ["linked"]);
    assert!(outside.path().join("precious.sav").exists());
    assert!(saves.path().join("linked").exists());
}

// ---------------------------------------------------------------------------------------------
// The confirmation text
// ---------------------------------------------------------------------------------------------

fn info(deletes: Vec<String>) -> RestoreConfirmInfo {
    RestoreConfirmInfo {
        game_name: "Half-Life 2".to_owned(),
        trigger: SnapshotTrigger::Manual,
        created_at: 1_766_005_500_000,
        save_path: "/saves/hl2".to_owned(),
        resolved_path: None,
        write_count: 3,
        write_bytes: 1536,
        exact: true,
        deletes,
    }
}

#[test]
fn the_confirmation_names_everything_with_the_game_last() {
    let request = restore_confirm_request(&info(vec!["a.sav".to_owned()]), &TimeZone::UTC);
    assert_eq!(request.title, "Restore this snapshot?");
    assert_eq!(request.approve, "Restore and delete");
    assert_eq!(request.cancel, "Cancel");
    let lines: Vec<&str> = request.message.lines().collect();
    assert!(lines[0].contains("A snapshot of the current files is made first"));
    assert!(lines.contains(&"Taken: 2025-12-17 21:05"));
    assert!(lines.contains(&"Trigger: Manual"));
    assert!(lines.contains(&"Save folder: /saves/hl2"));
    assert!(lines.contains(&"Files to write: 3 (1.5 KB)"));
    assert!(lines.contains(&"Files to delete: 1"));
    assert!(lines.contains(&"    a.sav"));
    assert_eq!(lines.last(), Some(&"Game: Half-Life 2"));

    let mut not_exact = info(Vec::new());
    not_exact.exact = false;
    let request = restore_confirm_request(&not_exact, &TimeZone::UTC);
    assert_eq!(request.approve, "Restore");
    assert!(!request.message.contains("Files to delete"));
    assert!(!request.message.contains("deleted"));
    assert!(!request.message.contains("Through links"));
}

#[test]
fn the_confirmation_names_the_resolved_folder_when_it_differs() {
    let mut linked = info(Vec::new());
    linked.resolved_path = Some("/mnt/other/\u{202e}hl2".to_owned());
    let request = restore_confirm_request(&linked, &TimeZone::UTC);
    let lines: Vec<&str> = request.message.lines().collect();
    let at = lines
        .iter()
        .position(|l| *l == "Save folder: /saves/hl2")
        .expect("the stored folder");
    assert_eq!(
        lines[at + 1],
        "Through links, the files go to: /mnt/other/\\u{202e}hl2"
    );
    assert_eq!(lines.last(), Some(&"Game: Half-Life 2"));
}

#[test]
fn the_confirmation_names_at_most_15_deleted_files() {
    let deletes: Vec<String> = (0..40).map(|i| format!("file{i:02}.sav")).collect();
    let request = restore_confirm_request(&info(deletes), &TimeZone::UTC);
    let lines: Vec<&str> = request.message.lines().collect();
    let listed: Vec<&&str> = lines.iter().filter(|l| l.starts_with("    file")).collect();
    assert_eq!(listed.len(), 15);
    assert_eq!(*listed[0], "    file00.sav");
    assert_eq!(*listed[14], "    file14.sav");
    assert!(lines.contains(&"Files to delete: 40"));
    assert!(lines.contains(&"    and 25 more"));
    assert_eq!(lines.last(), Some(&"Game: Half-Life 2"));

    // Exactly 15: no "and 0 more".
    let deletes: Vec<String> = (0..15).map(|i| format!("file{i:02}.sav")).collect();
    let request = restore_confirm_request(&info(deletes), &TimeZone::UTC);
    assert!(!request.message.contains("more"));
}

#[test]
fn the_confirmation_escapes_control_and_bidi_characters_in_paths() {
    let mut shown = info(vec![
        "evil\nGame: Other game".to_owned(),
        "a\u{202e}vas.exe".to_owned(),
        "zero\u{200b}width\u{2028}sep\u{1b}[31m".to_owned(),
    ]);
    shown.save_path = "/saves/\u{202e}dlrow\r\nTrigger: Auto".to_owned();
    shown.game_name = "Game\nwith\u{202e}tricks".to_owned();
    let request = restore_confirm_request(&shown, &TimeZone::UTC);
    let message = &request.message;
    assert!(message.contains("    evil\\u{a}Game: Other game"));
    assert!(message.contains("    a\\u{202e}vas.exe"));
    assert!(message.contains("    zero\\u{200b}width\\u{2028}sep\\u{1b}[31m"));
    assert!(message.contains("Save folder: /saves/\\u{202e}dlrow\\u{d}\\u{a}Trigger: Auto"));
    for c in ['\u{202e}', '\u{200b}', '\u{2028}', '\u{1b}', '\r'] {
        assert!(!message.contains(c), "{c:?} is escaped");
    }
    // Only the real labelled lines start with a label.
    let lines: Vec<&str> = message.lines().collect();
    assert_eq!(lines.iter().filter(|l| l.starts_with("Game:")).count(), 1);
    assert_eq!(
        lines.iter().filter(|l| l.starts_with("Trigger:")).count(),
        1
    );
    assert_eq!(lines.last(), Some(&"Game: Game with\\u{202e}tricks"));
}

#[test]
fn sizes_are_shown_in_bytes_kb_mb_and_gb() {
    use crate::backups::confirm::size_text;
    assert_eq!(size_text(0), "0 bytes");
    assert_eq!(size_text(1), "1 byte");
    assert_eq!(size_text(1023), "1023 bytes");
    assert_eq!(size_text(1024), "1.0 KB");
    assert_eq!(size_text(5 * 1024 * 1024 + 512 * 1024), "5.5 MB");
    assert_eq!(size_text(3 * 1024 * 1024 * 1024), "3.0 GB");
}
