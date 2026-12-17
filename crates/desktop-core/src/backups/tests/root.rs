//! The backups root: internal state, the default, and a missing root.

use serde_json::json;

use super::*;
use crate::backups::ROOT_DIR_KEY;
use crate::db::testing::insert_game;

async fn store_root(core: &Core, value: &serde_json::Value) {
    sqlx::query(
        "INSERT INTO application_settings (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
    )
    .bind(ROOT_DIR_KEY)
    .bind(value.to_string())
    .execute(core.pool())
    .await
    .expect("store root");
}

#[tokio::test]
async fn the_default_root_is_in_the_data_folder_and_is_not_created() {
    let core = core().await;
    let data = core.backups().data_folder().to_owned();
    let root = core.backups().root().await.expect("root");
    assert_eq!(root.path, data.join("backups"));
    assert!(root.is_default);
    assert_eq!(root.blobs(), data.join("backups").join("blobs"));
    assert!(
        !root.blobs().exists(),
        "nothing is created before a snapshot"
    );

    let info = core.backups().root_get().await.expect("get");
    assert_eq!(
        info,
        crate::backups::BackupsRootInfo {
            path: data.join("backups").to_str().expect("utf-8").to_owned(),
            is_default: true,
            available: true,
        }
    );
}

#[tokio::test]
async fn a_chosen_root_is_used_while_it_exists() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    store_root(&core, &json!(dir.path().to_str().expect("utf-8"))).await;
    let root = core.backups().root().await.expect("root");
    assert_eq!(root.path, dir.path());
    assert!(!root.is_default);
    let info = core.backups().root_get().await.expect("get");
    assert!(!info.is_default);
    assert!(info.available);

    // Unplugged: unavailable, and nothing is created in its place.
    let missing = dir.path().join("unplugged");
    store_root(&core, &json!(missing.to_str().expect("utf-8"))).await;
    let error = core.backups().root().await.expect_err("missing");
    assert_eq!(error.code(), "backups.root_unavailable");
    assert!(
        !crate::error::ErrorPayload::from(&error)
            .message
            .contains(std::path::MAIN_SEPARATOR)
    );
    assert!(!missing.exists());
    let info = core.backups().root_get().await.expect("get");
    assert!(!info.is_default);
    assert!(!info.available);
    assert_eq!(info.path, missing.to_str().expect("utf-8"));

    // A file is no root either.
    let file = dir.path().join("file");
    std::fs::write(&file, b"x").expect("write");
    store_root(&core, &json!(file.to_str().expect("utf-8"))).await;
    let error = core.backups().root().await.expect_err("file");
    assert_eq!(error.code(), "backups.root_unavailable");

    // When the drive is back, it works again without a restart.
    std::fs::create_dir(&missing).expect("plug in");
    store_root(&core, &json!(missing.to_str().expect("utf-8"))).await;
    assert_eq!(core.backups().root().await.expect("back").path, missing);
}

#[tokio::test]
async fn a_damaged_stored_root_falls_back_to_the_default() {
    let core = core().await;
    for value in [json!(42), json!("relative/path"), json!(["a"])] {
        store_root(&core, &value).await;
        let root = core.backups().root().await.expect("root");
        assert!(root.is_default, "{value}");
    }
}

#[tokio::test]
async fn the_root_is_internal_state_not_a_setting() {
    let core = core().await;
    insert_game(&core, "Game").await;
    let dir = tempfile::tempdir().expect("tempdir");
    store_root(&core, &json!(dir.path().to_str().expect("utf-8"))).await;

    let all = core.settings().get_all().await.expect("all");
    assert!(!all.contains_key(ROOT_DIR_KEY));
    let error = core
        .settings()
        .set(ROOT_DIR_KEY, json!("/elsewhere"))
        .await
        .expect_err("not a setting");
    assert_eq!(error.code(), "settings.unknown_key");
    assert_eq!(core.backups().root().await.expect("root").path, dir.path());

    let export = core.transfer().export().await.expect("export");
    assert!(!export.text.contains(ROOT_DIR_KEY), "{}", export.text);
    assert!(!export.text.contains("root_dir"));
}
