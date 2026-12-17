//! The config: defaults, the patch and its checks, clear, and soft-deleted games.

use serde_json::json;

use super::*;
use crate::backups::config::check_globs;
use crate::backups::{BackupConfig, BackupConfigPatch, KeepRule};
use crate::db::testing::insert_game;

fn config() -> BackupConfig {
    BackupConfig::new(GameId::generate(), "/saves".to_owned(), 1)
}

#[track_caller]
fn refused(patch: BackupConfigPatch, field: &str) {
    let mut config = config();
    let before = config.clone();
    let error = config.apply(patch, Platform::Unix).expect_err("refused");
    assert_eq!(error.code(), "validation.invalid");
    let payload = crate::error::ErrorPayload::from(&error);
    assert_eq!(payload.details, Some(json!({ "field": field })), "{error}");
    assert_eq!(config, before, "a refused patch changes nothing");
}

fn patch(value: serde_json::Value) -> BackupConfigPatch {
    serde_json::from_value(value).expect("patch")
}

#[test]
fn a_new_config_has_the_defaults() {
    let config = config();
    assert_eq!(config.include_globs, None);
    assert_eq!(config.exclude_globs, None);
    assert!(!config.auto_enabled);
    assert_eq!(config.min_session_minutes, 60);
    assert_eq!(config.auto_keep_last, None);
    assert_eq!(config.auto_keep_days, Some(30));
    assert_eq!(config.auto_keep_rule, KeepRule::Or);
    assert_eq!(config.manual_keep_last, None);
    assert_eq!(config.manual_keep_days, None);
    assert_eq!(config.manual_keep_rule, KeepRule::Or);
}

#[test]
fn an_absent_field_stays_and_null_clears() {
    let mut config = config();
    config
        .apply(
            patch(json!({ "auto_keep_last": 5, "include_globs": ["*.sav"] })),
            Platform::Unix,
        )
        .expect("set");
    assert_eq!(config.auto_keep_last, Some(5));
    // Absent: unchanged.
    config
        .apply(patch(json!({})), Platform::Unix)
        .expect("empty");
    assert_eq!(config.auto_keep_last, Some(5));
    assert_eq!(config.auto_keep_days, Some(30));
    // Null: cleared.
    config
        .apply(
            patch(json!({ "auto_keep_last": null, "auto_keep_days": null, "include_globs": null })),
            Platform::Unix,
        )
        .expect("clear");
    assert_eq!(config.auto_keep_last, None);
    assert_eq!(config.auto_keep_days, None);
    assert_eq!(config.include_globs, None);
    // An empty list is stored as no list.
    config
        .apply(patch(json!({ "exclude_globs": [] })), Platform::Unix)
        .expect("empty list");
    assert_eq!(config.exclude_globs, None);
}

#[test]
fn ranges_are_checked() {
    for (field, good, bad) in [
        ("min_session_minutes", vec![0, 1440], vec![-1, 1441]),
        ("auto_keep_last", vec![1, 1000], vec![0, 1001, -5]),
        ("manual_keep_last", vec![1, 1000], vec![0, 1001]),
        ("auto_keep_days", vec![1, 3650], vec![0, 3651]),
        ("manual_keep_days", vec![1, 3650], vec![0, 3651]),
    ] {
        for value in good {
            let mut config = config();
            config
                .apply(patch(json!({ field: value })), Platform::Unix)
                .unwrap_or_else(|e| panic!("{field} = {value}: {e}"));
        }
        for value in bad {
            refused(patch(json!({ field: value })), field);
        }
    }
    // A bad field anywhere refuses the whole patch.
    refused(
        patch(json!({ "auto_enabled": true, "auto_keep_days": 0 })),
        "auto_keep_days",
    );
}

#[test]
fn rules_and_booleans_are_typed() {
    let mut config = config();
    config
        .apply(
            patch(
                json!({ "auto_keep_rule": "and", "manual_keep_rule": "and", "auto_enabled": true }),
            ),
            Platform::Unix,
        )
        .expect("set");
    assert_eq!(config.auto_keep_rule, KeepRule::And);
    assert_eq!(config.manual_keep_rule, KeepRule::And);
    assert!(config.auto_enabled);
    for bad in [
        json!({ "auto_keep_rule": "xor" }),
        json!({ "auto_enabled": "yes" }),
        json!({ "min_session_minutes": 1.5 }),
        json!({ "include_globs": "*.sav" }),
    ] {
        assert!(
            serde_json::from_value::<BackupConfigPatch>(bad.clone()).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn globs_follow_the_rules() {
    let ok = |globs: &[&str]| {
        check_globs(
            "include_globs",
            Some(globs.iter().map(|g| (*g).to_owned()).collect()),
            Platform::Unix,
        )
    };
    for good in [
        &["*.sav"][..],
        &["saves/**", "profile_?.dat", "{a,b}/*.json", "[abc].txt"],
        &["a/b/c", ".hidden", "..data", "x..y/z"],
    ] {
        assert!(ok(good).is_ok(), "{good:?}");
    }
    let long = "a".repeat(257);
    let max = "a".repeat(256);
    assert!(ok(&[max.as_str()]).is_ok());
    let too_many: Vec<String> = (0..33).map(|i| format!("{i}.sav")).collect();
    let refs: Vec<&str> = too_many.iter().map(String::as_str).collect();
    assert!(ok(&refs[..32]).is_ok());
    for bad in [
        &[""][..],
        &[long.as_str()],
        &refs,
        &["/etc/*"],
        &["C:*.sav"],
        &["c:/saves"],
        &[r"saves\*.sav"],
        &["../*"],
        &["saves/../../x"],
        &["a/.."],
        &["a\u{0}b"],
        &["a\nb"],
        &["\u{202e}vas.*"],
        &["[unclosed"],
        &["{a,b"],
    ] {
        let error = ok(bad).expect_err(&format!("{bad:?}"));
        assert_eq!(error.code(), "validation.invalid", "{bad:?}");
    }
}

#[test]
fn the_scope_matches_relative_paths() {
    let mut config = config();
    config
        .apply(
            patch(json!({
                "include_globs": ["saves/**", "*.cfg"],
                "exclude_globs": ["**/*.tmp", "saves/cache/**"],
            })),
            Platform::Unix,
        )
        .expect("globs");
    let scope = config.scope(Platform::Unix).expect("scope");
    assert!(scope.contains("saves/slot1.sav"));
    assert!(scope.contains("saves/deep/slot2.sav"));
    assert!(scope.contains("game.cfg"));
    // `*` does not cross a `/`.
    assert!(!scope.contains("sub/game.cfg"));
    assert!(!scope.contains("other.sav"));
    assert!(!scope.contains("saves/slot1.tmp"));
    assert!(!scope.contains("saves/cache/x"));
    // Case: exact on Linux, ignored on Windows.
    assert!(!scope.contains("SAVES/slot1.sav"));
    let windows = config.scope(Platform::Windows).expect("scope");
    assert!(windows.contains("SAVES/Slot1.SAV"));
    assert!(!windows.contains("Saves/X.TMP"));

    // No include globs: every file; no exclude globs: none left out.
    let all = super::super::BackupConfig::new(GameId::generate(), "/s".to_owned(), 0)
        .scope(Platform::Unix)
        .expect("scope");
    assert!(all.contains("anything/at/all"));
}

#[tokio::test]
async fn update_and_clear_through_the_service() {
    let core = core().await;
    let game = insert_game(&core, "Game").await;
    let dir = super::tempdir().expect("tempdir");

    // No config yet.
    assert_eq!(core.backups().config_get(game).await.expect("get"), None);
    let error = core
        .backups()
        .config_update_unconfirmed(game, patch(json!({ "auto_enabled": true })))
        .await
        .expect_err("no config");
    assert_eq!(error.code(), "backups.no_config");

    let mut rx = core.events().subscribe();
    let created = pick(&core, game, dir.path()).await.expect("pick");
    assert_eq!(changed(&mut rx), [game]);
    let updated = core
        .backups()
        .config_update_unconfirmed(
            game,
            patch(json!({
                "auto_enabled": true,
                "min_session_minutes": 0,
                "include_globs": ["*.sav"],
                "manual_keep_last": 3,
                "manual_keep_rule": "and",
            })),
        )
        .await
        .expect("update");
    assert_eq!(changed(&mut rx), [game]);
    assert!(updated.auto_enabled);
    assert_eq!(updated.min_session_minutes, 0);
    assert_eq!(updated.include_globs, Some(vec!["*.sav".to_owned()]));
    assert_eq!(updated.manual_keep_last, Some(3));
    assert_eq!(updated.manual_keep_rule, KeepRule::And);
    assert_eq!(updated.save_path, created.save_path);
    assert_eq!(updated.created_at, created.created_at);
    assert!(updated.updated_at.is_some());
    assert_eq!(
        core.backups().config_get(game).await.expect("get"),
        Some(updated.clone())
    );

    // A refused update changes nothing and emits nothing.
    let error = core
        .backups()
        .config_update_unconfirmed(
            game,
            patch(json!({ "auto_enabled": false, "auto_keep_last": 0 })),
        )
        .await
        .expect_err("range");
    assert_eq!(error.code(), "validation.invalid");
    assert!(changed(&mut rx).is_empty());
    assert_eq!(
        core.backups().config_get(game).await.expect("get"),
        Some(updated)
    );

    core.backups().config_clear(game).await.expect("clear");
    assert_eq!(changed(&mut rx), [game]);
    assert_eq!(core.backups().config_get(game).await.expect("get"), None);
    // Clearing again changes nothing.
    core.backups()
        .config_clear(game)
        .await
        .expect("clear again");
    assert!(changed(&mut rx).is_empty());
}

#[tokio::test]
async fn a_soft_deleted_or_unknown_game_is_not_found() {
    let core = core().await;
    let game = insert_game(&core, "Game").await;
    let dir = super::tempdir().expect("tempdir");
    pick(&core, game, dir.path()).await.expect("pick");
    core.games().delete(game).await.expect("delete");
    let mut rx = core.events().subscribe();
    for other in [game, GameId::generate()] {
        let backups = core.backups();
        let errors = [
            backups.config_get(other).await.map(|_| ()),
            backups
                .config_update_unconfirmed(other, patch(json!({ "auto_enabled": true })))
                .await
                .map(|_| ()),
            backups.config_clear(other).await,
            pick(&core, other, dir.path()).await.map(|_| ()),
        ];
        for result in errors {
            assert_eq!(result.expect_err("not found").code(), "game.not_found");
        }
    }
    assert!(changed(&mut rx).is_empty());
    // The config of the deleted game stays.
    let kept: i64 =
        sqlx::query_scalar("SELECT count(*) FROM game_backup_config WHERE game_id = ?1")
            .bind(game)
            .fetch_one(core.pool())
            .await
            .expect("count");
    assert_eq!(kept, 1);
}

#[test]
fn the_patch_serializes_only_what_it_sets() {
    let patch = BackupConfigPatch {
        auto_keep_last: Some(None),
        auto_enabled: Some(true),
        ..BackupConfigPatch::default()
    };
    assert_eq!(
        serde_json::to_value(&patch).unwrap_or_default(),
        json!({ "auto_keep_last": null, "auto_enabled": true })
    );
}
