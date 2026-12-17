//! Export, then import into another core.

use super::*;
use crate::games::{NewLaunchConfig, NewMatcher};
use crate::secrets::SecretInput;
use crate::themes::DARK_ID;

/// Fills a core with one of everything an export carries, and things it must leave out.
async fn seed(core: &Core) -> (GameId, GameId) {
    let hades = game_id(1);
    let gone = game_id(2);
    insert_game(core, hades, "Hades").await;
    insert_game(core, gone, "Old game").await;
    sqlx::query(
        "UPDATE game SET sgdb_id = 42, imported_seconds = 3600, legacy_key = ?2,
                         created_at = 1000, updated_at = 2000,
                         icon_path = ?3, icon_source = '{\"theme\":{\"name\":\"x\"}}'
         WHERE id = ?1",
    )
    .bind(hades)
    .bind(Uuid::from_u128(77))
    .bind(format!("{hades}/icon.0123abcd.png"))
    .execute(core.pool())
    .await
    .expect("game fields");
    let configs = core.games().launch_configs();
    let exe = configs
        .create(
            hades,
            NewLaunchConfig {
                name: "Default".to_owned(),
                kind: LaunchKind::Executable,
                target: absolute("Hades.exe"),
                launch_arguments: Some("-w \"x y\"".to_owned()),
                working_directory: Some(absolute("")),
            },
        )
        .await
        .expect("config");
    confirm_config(core, &exe).await;
    configs
        .create(
            hades,
            NewLaunchConfig {
                name: "Steam".to_owned(),
                kind: LaunchKind::Uri,
                target: "steam://rungameid/1145360".to_owned(),
                launch_arguments: None,
                working_directory: None,
            },
        )
        .await
        .expect("uri config");
    let matchers = core.games().matchers();
    for (kind, value) in [
        (MatcherKind::ExeName, "Hades.exe"),
        (MatcherKind::CmdlineContains, "--hades-flag"),
    ] {
        matchers
            .create(
                hades,
                NewMatcher {
                    kind,
                    value: value.to_owned(),
                },
            )
            .await
            .expect("matcher");
    }
    configs
        .create(
            gone,
            NewLaunchConfig {
                name: "Default".to_owned(),
                kind: LaunchKind::Executable,
                target: absolute("Old.exe"),
                launch_arguments: None,
                working_directory: None,
            },
        )
        .await
        .expect("config");
    matchers
        .create(
            gone,
            NewMatcher {
                kind: MatcherKind::ExeName,
                value: "Old.exe".to_owned(),
            },
        )
        .await
        .expect("matcher");
    core.games().delete(gone).await.expect("delete");
    let mut n = 100;
    for (game, start, len, source) in [
        (hades, NOW - 30 * HOUR, HOUR, SessionSource::Tracked),
        (hades, NOW - 20 * HOUR, 2 * HOUR, SessionSource::Manual),
        (hades, NOW - 400 * HOUR, 3 * HOUR, SessionSource::Imported),
        (gone, NOW - 10 * HOUR, HOUR, SessionSource::Tracked),
    ] {
        n += 1;
        sqlx::query(
            "INSERT INTO game_session (id, game_id, local_user_id, started_at, ended_at,
                                       last_activity_at, source, visibility, created_at,
                                       updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, 'private', ?4, ?5)",
        )
        .bind(SessionId::from_uuid(Uuid::from_u128(n)))
        .bind(game)
        .bind(core.local_user_id())
        .bind(start)
        .bind(start + len)
        .bind(source)
        .execute(core.pool())
        .await
        .expect("session");
    }
    let dark = core.themes().get(DARK_ID).await.expect("dark");
    core.themes()
        .create("Night", &dark.document)
        .await
        .expect("theme");
    let settings = core.settings();
    settings
        .set("ui.layout", json!("compact"))
        .await
        .expect("set");
    settings
        .set("tracking.poll_interval_ms", json!(3000))
        .await
        .expect("set");
    (hades, gone)
}

#[tokio::test]
async fn export_then_replace_gives_the_same_data() {
    let source = core().await;
    seed(&source).await;
    let export = source.transfer().export().await.expect("export");

    let target = core().await;
    insert_game(&target, game_id(500), "Something else").await;
    target
        .settings()
        .set("stats.week_start", json!("sunday"))
        .await
        .expect("set");
    let file: Value = serde_json::from_str(&export.text).expect("json");
    let summary = imported(&target, &file, ImportMode::Replace).await;
    assert_eq!(summary.games.new, 2);
    assert_eq!(summary.sessions.new, 4);
    assert_eq!(summary.skipped_total, 0, "{:?}", summary.skipped);
    assert_eq!(summary.deleted.map(|d| d.games), Some(1));

    assert_eq!(snapshot(&target).await, snapshot(&source).await);
    assert_totals_add_up(&target).await;

    // Never imported: confirmations, image paths, the icon source.
    let confirmed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM game_launch_config WHERE confirmed_hash IS NOT NULL",
    )
    .fetch_one(target.pool())
    .await
    .expect("count");
    assert_eq!(confirmed, 0);
    let images: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM game
         WHERE icon_path IS NOT NULL OR hero_path IS NOT NULL OR icon_source IS NOT NULL",
    )
    .fetch_one(target.pool())
    .await
    .expect("count");
    assert_eq!(images, 0);
    // The target key is computed again.
    let keys: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM game_launch_config WHERE kind = 'executable' AND target_key IS NULL",
    )
    .fetch_one(target.pool())
    .await
    .expect("count");
    assert_eq!(keys, 0);
}

#[tokio::test]
async fn export_then_merge_into_the_same_core_changes_nothing() {
    let core = core().await;
    seed(&core).await;
    let before = snapshot(&core).await;
    let export = core.transfer().export().await.expect("export");
    let file: Value = serde_json::from_str(&export.text).expect("json");
    let mut events = core.events().subscribe();
    let summary = imported(&core, &file, ImportMode::Merge).await;
    assert_eq!(summary.games.unchanged, 2);
    assert_eq!(summary.launch_configs.unchanged, 3);
    assert_eq!(summary.matchers.unchanged, 3);
    assert_eq!(summary.sessions.skipped, 4);
    assert!(
        summary
            .skipped
            .iter()
            .all(|s| s.reason == SkipReason::AlreadyPresent)
    );
    assert_eq!(summary.themes.unchanged, 1);
    assert!(summary.settings_changed.is_empty());
    assert_eq!(summary.unconfirmed_launch_configs, 0);
    assert_eq!(snapshot(&core).await, before);
    // The confirmed config stays confirmed.
    let confirmed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM game_launch_config WHERE confirmed_hash IS NOT NULL",
    )
    .fetch_one(core.pool())
    .await
    .expect("count");
    assert_eq!(confirmed, 1);
    assert!(drain(&mut events).is_empty());
}

#[tokio::test]
async fn the_export_leaves_out_what_is_never_exported() {
    let core = core().await;
    let (hades, _) = seed(&core).await;
    insert_session(
        &core,
        SessionId::from_uuid(Uuid::from_u128(999)),
        hades,
        NOW - HOUR,
        None,
    )
    .await;
    core.settings()
        .set("startup.launch_on_login", json!(true))
        .await
        .expect("set");
    sqlx::query(
        "INSERT INTO application_settings (key, value) VALUES ('legacy.imported_at', '123')",
    )
    .execute(core.pool())
    .await
    .expect("internal state");
    let key = "0123456789abcdef0123456789abcdef";
    core.secrets()
        .set_sgdb_api_key(SecretInput::new(key.to_owned()))
        .await
        .expect("key");

    let export = core.transfer().export().await.expect("export");
    assert_eq!(export.running_sessions_left_out, 1);
    assert!(export.file_name.starts_with("gtt-export-"));
    let text = &export.text;
    for absent in [
        key,
        "confirmed_hash",
        "target_key",
        "icon_path",
        "hero_path",
        "icon_source",
        "0123abcd",
        "added_by_id",
        "local_user_id",
        "startup.launch_on_login",
        "legacy.imported_at",
        &uid(999),
        &DARK_ID.to_string(),
        "\"Dark\"",
        "\"Light\"",
    ] {
        assert!(!text.contains(absent), "{absent} is in the export");
    }
    assert!(!text.starts_with('\u{feff}'));

    let file: Value = serde_json::from_str(text).expect("json");
    let keys: Vec<&str> = file
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    let mut expected = format::TOP_FIELDS.to_vec();
    expected.sort_unstable();
    let mut keys_sorted = keys.clone();
    keys_sorted.sort_unstable();
    assert_eq!(keys_sorted, expected);
    assert_eq!(file["format"], "gtt-export");
    assert_eq!(file["version"], 1);
    assert_eq!(file["backup_configs"], json!([]));
    let hades = file["games"]
        .as_array()
        .and_then(|games| games.iter().find(|g| g["id"] == uid(1)))
        .expect("Hades is in the file");
    assert_eq!(hades["legacy_key"], uid(77));
    assert_eq!(hades["sgdb_id"], 42);
    assert_eq!(file["games"].as_array().map(Vec::len), Some(2));
    assert_eq!(file["themes"].as_array().map(Vec::len), Some(1));
    assert!(file["themes"][0]["document"].is_object());
    assert_eq!(file["settings"]["ui.layout"], "compact");
    assert_eq!(
        file["settings"].as_object().map(serde_json::Map::len),
        Some(REGISTRY.len() - 1)
    );
    // It imports again.
    checked(&file).expect("the export passes the import's checks");
}

#[tokio::test]
async fn the_export_carries_the_update_setting_and_the_app_version() {
    let core = core().await;
    core.settings()
        .set("updates.check_on_start", json!(false))
        .await
        .expect("set");
    let export = core.transfer().export().await.expect("export");
    let file: Value = serde_json::from_str(&export.text).expect("json");
    assert_eq!(file["settings"]["updates.check_on_start"], json!(false));
    assert_eq!(file["app_version"], json!(env!("CARGO_PKG_VERSION")));
}
