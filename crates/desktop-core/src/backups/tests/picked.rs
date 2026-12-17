//! The save folder from the native picker: the typed-path checks, links, and the save path check.

use serde_json::json;

use super::*;
use crate::backups::ROOT_DIR_KEY;
use crate::db::testing::insert_game;
use crate::error::ErrorPayload;

#[track_caller]
fn assert_field(error: &crate::error::CoreError, field: &str) {
    assert_eq!(error.code(), "validation.invalid", "{error}");
    assert_eq!(
        ErrorPayload::from(error).details,
        Some(json!({ "field": field }))
    );
}

#[track_caller]
fn assert_reason(error: &crate::error::CoreError, reason: &str) {
    assert_eq!(error.code(), "backups.save_path_rejected", "{error}");
    let payload = ErrorPayload::from(error);
    assert_eq!(payload.details, Some(json!({ "reason": reason })));
    assert!(
        !payload.message.contains(std::path::MAIN_SEPARATOR),
        "{}",
        payload.message
    );
}

async fn config_count(core: &Core) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM game_backup_config")
        .fetch_one(core.pool())
        .await
        .expect("count")
}

#[tokio::test]
async fn the_first_pick_creates_the_config_and_the_next_changes_only_the_path() {
    let core = core().await;
    let game = insert_game(&core, "Game").await;
    let first = tempfile::tempdir().expect("tempdir");
    let second = tempfile::tempdir().expect("tempdir");
    let mut rx = core.events().subscribe();

    let created = pick(&core, game, first.path()).await.expect("pick");
    assert_eq!(created.save_path, first.path().to_str().expect("utf-8"));
    assert_eq!(created.game_id, game);
    assert_eq!(created.min_session_minutes, 60);
    assert_eq!(created.auto_keep_days, Some(30));
    assert_eq!(created.updated_at, None);
    assert_eq!(changed(&mut rx), [game]);

    core.backups()
        .config_update(
            game,
            serde_json::from_value(json!({ "auto_enabled": true })).expect("patch"),
        )
        .await
        .expect("update");
    let moved = pick(&core, game, second.path()).await.expect("pick again");
    assert_eq!(moved.save_path, second.path().to_str().expect("utf-8"));
    assert!(moved.auto_enabled, "the other fields stay");
    assert_eq!(moved.created_at, created.created_at);
    assert!(moved.updated_at.is_some());
    assert_eq!(changed(&mut rx), [game, game]);
}

#[tokio::test]
async fn typed_path_checks_refuse_bad_text() {
    let core = core().await;
    let game = insert_game(&core, "Game").await;
    let dir = tempfile::tempdir().expect("tempdir");
    let with_control = dir.path().join("a\u{202e}b");
    for path in [
        Path::new("relative/saves").to_owned(),
        Path::new("").to_owned(),
        with_control,
    ] {
        let error = pick(&core, game, &path).await.expect_err("refused");
        assert_field(&error, "save_path");
    }
    // `..` passes the text checks, and the save path check refuses it.
    let climbing = dir.path().join("..").join("x");
    let error = pick(&core, game, &climbing).await.expect_err("refused");
    assert_field(&error, "save_path");
    assert_eq!(config_count(&core).await, 0);
}

#[cfg(unix)]
#[tokio::test]
async fn a_path_that_is_not_unicode_is_refused() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let core = core().await;
    let game = insert_game(&core, "Game").await;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(OsStr::from_bytes(b"save\xff"));
    let error = pick(&core, game, &path).await.expect_err("refused");
    assert_field(&error, "save_path");
}

#[cfg(unix)]
#[tokio::test]
async fn a_picked_link_is_refused() {
    let core = core().await;
    let game = insert_game(&core, "Game").await;
    let dir = tempfile::tempdir().expect("tempdir");
    let target = dir.path().join("target");
    std::fs::create_dir(&target).expect("mkdir");
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");
    let error = pick(&core, game, &link).await.expect_err("link");
    assert_field(&error, "save_path");
    // A link to a folder that does not exist, too.
    let dangling = dir.path().join("dangling");
    std::os::unix::fs::symlink(dir.path().join("missing"), &dangling).expect("symlink");
    let error = pick(&core, game, &dangling).await.expect_err("link");
    assert_field(&error, "save_path");
    assert_eq!(config_count(&core).await, 0);
    // The folder itself is fine.
    pick(&core, game, &target).await.expect("target");
}

#[tokio::test]
async fn the_save_path_check_runs_with_the_cores_folders() {
    let core = core().await;
    let game = insert_game(&core, "Game").await;
    let data = core.backups().data_folder().to_owned();

    let root = if cfg!(windows) { r"C:\" } else { "/" };
    let error = pick(&core, game, Path::new(root)).await.expect_err("root");
    assert_reason(&error, "root");

    let home = known().home.expect("home");
    let error = pick(&core, game, Path::new(&home)).await.expect_err("home");
    assert_reason(&error, "home");

    for path in [
        data.clone(),
        data.join("backups"),
        data.join("backups").join("blobs"),
    ] {
        let error = pick(&core, game, &path).await.expect_err("gtt data");
        assert_reason(&error, "gtt_data");
    }

    // A root the user chose counts too, even while it is missing.
    let dir = tempfile::tempdir().expect("tempdir");
    let chosen = dir.path().join("my-backups");
    sqlx::query("INSERT INTO application_settings (key, value) VALUES (?1, ?2)")
        .bind(ROOT_DIR_KEY)
        .bind(json!(chosen.to_str().expect("utf-8")).to_string())
        .execute(core.pool())
        .await
        .expect("root");
    let error = pick(&core, game, &chosen.join("blobs"))
        .await
        .expect_err("inside the chosen root");
    assert_reason(&error, "gtt_data");
    let error = pick(&core, game, dir.path())
        .await
        .expect_err("contains the chosen root");
    assert_reason(&error, "gtt_data");
    assert_eq!(config_count(&core).await, 0);
}
