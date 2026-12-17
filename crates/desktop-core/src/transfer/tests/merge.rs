//! Merge: rows matched by ID, the file wins for the fields it carries (ADR 0024 § Merge).

use super::*;
use crate::games::{NewLaunchConfig, NewMatcher};
use crate::themes::{DARK_ID, LIGHT_ID};
use crate::tracker::UnwrittenSession;

async fn add_config(
    core: &Core,
    game: GameId,
    name: &str,
    target: &str,
) -> crate::games::LaunchConfig {
    core.games()
        .launch_configs()
        .create(
            game,
            NewLaunchConfig {
                name: name.to_owned(),
                kind: LaunchKind::Executable,
                target: target.to_owned(),
                launch_arguments: None,
                working_directory: None,
            },
        )
        .await
        .expect("config")
}

/// A file entry for a config as it is in the database.
fn config_entry(config: &crate::games::LaunchConfig) -> Value {
    json!({
        "id": config.id,
        "game_id": config.game_id,
        "name": config.name,
        "kind": config.kind,
        "target": config.target,
        "launch_arguments": config.launch_arguments,
        "working_directory": config.working_directory,
        "is_default": false,
        "created_at": 1_000,
        "updated_at": null,
    })
}

#[tokio::test]
async fn new_games_are_added_and_existing_ones_take_the_files_fields() {
    let core = core().await;
    let existing = game_id(1);
    insert_game(&core, existing, "Old name").await;
    sqlx::query("UPDATE game SET icon_path = ?2 WHERE id = ?1")
        .bind(existing)
        .bind(format!("{existing}/icon.0123abcd.png"))
        .execute(core.pool())
        .await
        .expect("icon");
    let mut file = base();
    let mut changed = game(1, "New name");
    changed["imported_seconds"] = json!(7200);
    changed["sgdb_id"] = json!(5);
    changed["legacy_key"] = json!(uid(99));
    push(&mut file, "games", changed);
    push(&mut file, "games", game(2, "Brand new"));
    let mut events = core.events().subscribe();
    let summary = imported(&core, &file, ImportMode::Merge).await;
    assert_eq!(summary.games.new, 1);
    assert_eq!(summary.games.changed, 1);

    let row: (String, i64, Option<i64>, Option<Uuid>, Option<String>) = sqlx::query_as(
        "SELECT name, imported_seconds, sgdb_id, legacy_key, icon_path FROM game WHERE id = ?1",
    )
    .bind(existing)
    .fetch_one(core.pool())
    .await
    .expect("game");
    assert_eq!(row.0, "New name");
    assert_eq!(row.1, 7200);
    assert_eq!(row.2, Some(5));
    assert_eq!(row.3, Some(Uuid::from_u128(99)));
    // Its images stay.
    assert_eq!(row.4, Some(format!("{existing}/icon.0123abcd.png")));
    let detail = core.games().get(game_id(2)).await.expect("new game");
    assert_eq!(detail.name, "Brand new");
    assert_eq!(detail.icon_file, None);
    assert_totals_add_up(&core).await;

    let changed: Vec<Vec<GameId>> = drain(&mut events)
        .into_iter()
        .filter_map(|e| match e {
            CoreEvent::GamesChanged(c) => Some(c.game_ids),
            _ => None,
        })
        .collect();
    assert_eq!(changed, vec![vec![game_id(1), game_id(2)]]);
}

#[tokio::test]
async fn a_game_whose_legacy_key_or_sgdb_id_belongs_to_another_is_skipped_with_all_it_has() {
    let core = core().await;
    let owner = game_id(1);
    insert_game(&core, owner, "Owner").await;
    sqlx::query("UPDATE game SET sgdb_id = 5, legacy_key = ?2 WHERE id = ?1")
        .bind(owner)
        .bind(Uuid::from_u128(99))
        .execute(core.pool())
        .await
        .expect("keys");
    let mut file = base();
    let mut by_sgdb = game(10, "Copy by SGDB");
    by_sgdb["sgdb_id"] = json!(5);
    let mut by_legacy = game(11, "Copy by legacy key");
    by_legacy["legacy_key"] = json!(uid(99));
    by_legacy["imported_seconds"] = json!(1_000_000);
    push(&mut file, "games", by_sgdb);
    push(&mut file, "games", by_legacy);
    push(
        &mut file,
        "launch_configs",
        config(20, 11, &absolute("a.exe")),
    );
    push(&mut file, "processes", process(30, 11, "exe_name", "a.exe"));
    push(
        &mut file,
        "sessions",
        session(40, 11, NOW - 2 * HOUR, NOW - HOUR),
    );
    let summary = imported(&core, &file, ImportMode::Merge).await;
    assert_eq!(summary.games.skipped, 2);
    assert_eq!(summary.launch_configs.skipped, 1);
    assert_eq!(summary.matchers.skipped, 1);
    assert_eq!(summary.sessions.skipped, 1);
    let reasons: Vec<(ImportKind, SkipReason)> =
        summary.skipped.iter().map(|s| (s.kind, s.reason)).collect();
    assert_eq!(
        reasons,
        vec![
            (ImportKind::Game, SkipReason::SgdbIdTaken),
            (ImportKind::Game, SkipReason::LegacyKeyTaken),
            (ImportKind::LaunchConfig, SkipReason::GameSkipped),
            (ImportKind::Matcher, SkipReason::GameSkipped),
            (ImportKind::Session, SkipReason::GameSkipped),
        ]
    );
    assert_eq!(count(&core, "game").await, 1);
    assert_eq!(count(&core, "game_session").await, 0);
}

#[tokio::test]
async fn launch_configs_keep_their_confirmation_only_when_unchanged() {
    let core = core().await;
    let hades = game_id(1);
    insert_game(&core, hades, "Hades").await;
    let kept = add_config(&core, hades, "Kept", &absolute("kept.exe")).await;
    let edited = add_config(&core, hades, "Edited", &absolute("edited.exe")).await;
    let renamed = add_config(&core, hades, "Renamed", &absolute("renamed.exe")).await;
    for config in [&kept, &edited, &renamed] {
        confirm_config(&core, config).await;
    }
    let other = game_id(2);
    insert_game(&core, other, "Other").await;
    let foreign = add_config(&core, other, "Foreign", &absolute("foreign.exe")).await;

    let mut file = base();
    push(&mut file, "launch_configs", config_entry(&kept));
    let mut entry = config_entry(&edited);
    entry["launch_arguments"] = json!("--evil");
    push(&mut file, "launch_configs", entry);
    let mut entry = config_entry(&renamed);
    entry["name"] = json!("New name");
    push(&mut file, "launch_configs", entry);
    // The ID of another game's config: skipped.
    let mut entry = config_entry(&foreign);
    entry["game_id"] = json!(uid(1));
    entry["target"] = json!(absolute("planted.exe"));
    push(&mut file, "launch_configs", entry);
    // A new one, made the default by the file.
    let mut new = config(50, 1, &absolute("new.exe"));
    new["is_default"] = json!(true);
    push(&mut file, "launch_configs", new);

    let summary = imported(&core, &file, ImportMode::Merge).await;
    assert_eq!(summary.launch_configs.unchanged, 1);
    assert_eq!(summary.launch_configs.changed, 2);
    assert_eq!(summary.launch_configs.new, 1);
    assert_eq!(summary.launch_configs.skipped, 1);
    assert_eq!(summary.unconfirmed_launch_configs, 3);
    assert_eq!(summary.skipped[0].reason, SkipReason::OtherGame);

    assert!(confirmed_hash(&core, kept.id).await.is_some());
    assert!(confirmed_hash(&core, edited.id).await.is_none());
    assert!(confirmed_hash(&core, renamed.id).await.is_none());
    let new_id = LaunchConfigId::from_uuid(Uuid::from_u128(50));
    assert!(confirmed_hash(&core, new_id).await.is_none());
    // The foreign config is untouched, and still the other game's.
    assert!(confirmed_hash(&core, foreign.id).await.is_none());
    let configs = core
        .games()
        .launch_configs()
        .list(other)
        .await
        .expect("list");
    assert_eq!(configs[0].target, absolute("foreign.exe"));

    let configs = core
        .games()
        .launch_configs()
        .list(hades)
        .await
        .expect("list");
    let defaults: Vec<LaunchConfigId> = configs
        .iter()
        .filter(|c| c.is_default)
        .map(|c| c.id)
        .collect();
    assert_eq!(defaults, vec![new_id]);
    let edited_now = configs.iter().find(|c| c.id == edited.id).expect("edited");
    assert_eq!(edited_now.launch_arguments.as_deref(), Some("--evil"));
}

#[tokio::test]
async fn matchers_merge_by_id_and_skip_duplicates() {
    let core = core().await;
    let hades = game_id(1);
    insert_game(&core, hades, "Hades").await;
    let matchers = core.games().matchers();
    let existing = matchers
        .create(
            hades,
            NewMatcher {
                kind: MatcherKind::ExeName,
                value: "Hades.exe".to_owned(),
            },
        )
        .await
        .expect("matcher");
    let mut file = base();
    // Same kind and value under a new ID: a duplicate.
    push(
        &mut file,
        "processes",
        process(10, 1, "exe_name", "Hades.exe"),
    );
    // The existing one, changed.
    push(
        &mut file,
        "processes",
        json!({ "id": existing.id, "game_id": uid(1), "match_kind": "exe_name", "value": "Hades2.exe" }),
    );
    push(
        &mut file,
        "processes",
        process(11, 1, "cmdline_contains", "  --hades  "),
    );
    let summary = imported(&core, &file, ImportMode::Merge).await;
    assert_eq!(summary.matchers.skipped, 1);
    assert_eq!(summary.matchers.changed, 1);
    assert_eq!(summary.matchers.new, 1);
    assert_eq!(summary.skipped[0].reason, SkipReason::DuplicateMatcher);
    let list = matchers.list(hades).await.expect("list");
    let values: Vec<&str> = list.iter().map(|m| m.value.as_str()).collect();
    // Oldest first: the file's ID sorts before the one made now.
    assert_eq!(values, vec!["--hades", "Hades2.exe"]);
}

#[tokio::test]
async fn sessions_that_exist_or_overlap_are_skipped() {
    let core = core().await;
    let hades = game_id(1);
    insert_game(&core, hades, "Hades").await;
    let present = SessionId::from_uuid(Uuid::from_u128(10));
    insert_session(&core, present, hades, NOW - 10 * HOUR, Some(NOW - 9 * HOUR)).await;
    // A running session from NOW - 2 h.
    insert_session(
        &core,
        SessionId::from_uuid(Uuid::from_u128(11)),
        hades,
        NOW - 2 * HOUR,
        None,
    )
    .await;
    // An unwritten session of the tracker on another game, from NOW - 5 h to NOW - 4 h.
    let other = game_id(2);
    insert_game(&core, other, "Other").await;
    core.sessions().unwritten().lock().push(UnwrittenSession {
        session_id: SessionId::generate(),
        game_id: other,
        started_at: NOW - 5 * HOUR,
        ended_at: Some(NOW - 4 * HOUR),
    });

    let mut file = base();
    // Same ID, other values: skipped as present.
    push(
        &mut file,
        "sessions",
        session(10, 1, NOW - 30 * HOUR, NOW - 29 * HOUR),
    );
    // Overlaps the row that is present.
    push(
        &mut file,
        "sessions",
        session(20, 1, NOW - 9 * HOUR - 1, NOW - 8 * HOUR),
    );
    // Touches it: half-open, so no overlap.
    push(
        &mut file,
        "sessions",
        session(21, 1, NOW - 9 * HOUR, NOW - 8 * HOUR),
    );
    // Overlaps the running session.
    push(
        &mut file,
        "sessions",
        session(22, 1, NOW - 3 * HOUR, NOW - HOUR),
    );
    // Overlaps the unwritten session.
    push(
        &mut file,
        "sessions",
        session(23, 2, NOW - 6 * HOUR, NOW - 4 * HOUR - 1),
    );
    // Two that overlap each other: both imported (not checked against each other).
    push(
        &mut file,
        "sessions",
        session(24, 2, NOW - 30 * HOUR, NOW - 28 * HOUR),
    );
    push(
        &mut file,
        "sessions",
        session(25, 2, NOW - 29 * HOUR, NOW - 27 * HOUR),
    );

    let summary = imported(&core, &file, ImportMode::Merge).await;
    let reasons: Vec<(String, SkipReason)> = summary
        .skipped
        .iter()
        .map(|s| (s.id.to_string(), s.reason))
        .collect();
    assert_eq!(
        reasons,
        vec![
            (uid(10), SkipReason::AlreadyPresent),
            (uid(20), SkipReason::Overlap),
            (uid(22), SkipReason::Overlap),
            (uid(23), SkipReason::Overlap),
        ]
    );
    assert_eq!(summary.sessions.new, 3);
    let present_row: i64 = sqlx::query_scalar("SELECT started_at FROM game_session WHERE id = ?1")
        .bind(present)
        .fetch_one(core.pool())
        .await
        .expect("present");
    assert_eq!(present_row, NOW - 10 * HOUR);
    let imported_row: (i64, Option<i64>) =
        sqlx::query_as("SELECT ended_at, last_activity_at FROM game_session WHERE id = ?1")
            .bind(SessionId::from_uuid(Uuid::from_u128(21)))
            .fetch_one(core.pool())
            .await
            .expect("imported");
    assert_eq!(imported_row, (NOW - 8 * HOUR, Some(NOW - 8 * HOUR)));
    assert_totals_add_up(&core).await;
}

#[tokio::test]
async fn sessions_out_of_the_clouds_bounds_are_skipped_and_listed() {
    let core = core().await;
    let mut file = base();
    push(&mut file, "games", game(1, "Hades"));
    push(
        &mut file,
        "sessions",
        session(10, 1, NOW - HOUR, NOW - 2 * HOUR),
    );
    push(
        &mut file,
        "sessions",
        session(11, 1, 946_684_799_999, 946_684_800_001),
    );
    push(
        &mut file,
        "sessions",
        session(12, 1, NOW - 200 * HOUR, NOW - 30 * HOUR),
    );
    push(&mut file, "sessions", session(13, 1, NOW, NOW + 6 * 60_000));
    push(&mut file, "sessions", session(14, 1, i64::MIN, i64::MAX));
    push(&mut file, "sessions", session(15, 1, i64::MAX, i64::MAX));
    push(&mut file, "sessions", session(16, 1, -5, 10));
    push(&mut file, "sessions", session(17, 1, NOW - HOUR, NOW));
    push(&mut file, "sessions", session(18, 1, NOW - HOUR, NOW + 1));
    let summary = imported(&core, &file, ImportMode::Merge).await;
    let reasons: Vec<SkipReason> = summary.skipped.iter().map(|s| s.reason).collect();
    assert_eq!(
        reasons,
        vec![
            SkipReason::EndsBeforeStart,
            SkipReason::StartsBefore2000,
            SkipReason::LongerThan7Days,
            SkipReason::EndsInFuture,
            SkipReason::StartsBefore2000,
            SkipReason::EndsInFuture,
            SkipReason::StartsBefore2000,
            SkipReason::EndsInFuture,
        ]
    );
    assert_eq!(summary.sessions.new, 1);
    assert_totals_add_up(&core).await;
}

#[tokio::test]
async fn themes_merge_by_id_and_get_a_number_for_a_taken_name() {
    let core = core().await;
    let dark = core.themes().get(DARK_ID).await.expect("dark").document;
    let mine = core.themes().create("Night", &dark).await.expect("theme");
    let mut file = base();
    // A new theme with a taken name, one with a built-in's name, one with a built-in's ID.
    push(&mut file, "themes", theme(10, "night"));
    push(&mut file, "themes", theme(11, "Dark"));
    let mut builtin = theme(12, "Fake light");
    builtin["id"] = json!(LIGHT_ID);
    push(&mut file, "themes", builtin);
    // The existing one, renamed.
    let mut renamed = theme(13, "Night renamed");
    renamed["id"] = json!(mine.id);
    push(&mut file, "themes", renamed);
    let summary = imported(&core, &file, ImportMode::Merge).await;
    assert_eq!(summary.themes.new, 2);
    assert_eq!(summary.themes.changed, 1);
    assert_eq!(summary.themes.skipped, 1);
    assert_eq!(summary.skipped[0].reason, SkipReason::BuiltinTheme);
    assert!(summary.theme_repairs_total > 0);
    assert!(summary.theme_repairs.len() <= MAX_REPAIRS);

    let names: Vec<String> = core
        .themes()
        .list()
        .await
        .expect("list")
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(
        names,
        vec!["Dark", "Light", "Dark (2)", "night (2)", "Night renamed"]
    );
    let light = core.themes().get(LIGHT_ID).await.expect("light");
    assert_eq!(light.name, "Light");
}

#[tokio::test]
async fn settings_from_the_file_are_set_and_others_skipped() {
    let core = core().await;
    let mut events = core.events().subscribe();
    let mut file = base();
    file["settings"] = json!({
        "ui.layout": "vertical",
        "ui.reduced_motion": false,
        "startup.launch_on_login": true,
        "legacy.imported_at": 5,
        "some.future_key\u{202e}": "x",
    });
    let summary = imported(&core, &file, ImportMode::Merge).await;
    assert_eq!(summary.settings_changed, vec!["ui.layout".to_owned()]);
    assert_eq!(summary.settings_skipped_total, 3);
    assert_eq!(
        summary.settings_skipped,
        vec![
            "legacy.imported_at".to_owned(),
            "some.future_key?".to_owned(),
            "startup.launch_on_login".to_owned(),
        ]
    );
    let all = core.settings().get_all().await.expect("settings");
    assert_eq!(all["ui.layout"], "vertical");
    assert_eq!(all["startup.launch_on_login"], false);
    let internal: Option<String> = sqlx::query_scalar(
        "SELECT value FROM application_settings WHERE key = 'legacy.imported_at'",
    )
    .fetch_optional(core.pool())
    .await
    .expect("internal");
    assert_eq!(internal, None);
    let keys: Vec<Vec<String>> = drain(&mut events)
        .into_iter()
        .filter_map(|e| match e {
            CoreEvent::SettingsChanged(c) => Some(c.keys),
            _ => None,
        })
        .collect();
    assert_eq!(keys, vec![vec!["ui.layout".to_owned()]]);
}

#[tokio::test]
async fn references_may_name_a_game_of_the_database() {
    let core = core().await;
    insert_game(&core, game_id(1), "Hades").await;
    let mut file = base();
    push(
        &mut file,
        "launch_configs",
        config(10, 1, &absolute("h.exe")),
    );
    push(
        &mut file,
        "sessions",
        session(11, 1, NOW - 2 * HOUR, NOW - HOUR),
    );
    let summary = imported(&core, &file, ImportMode::Merge).await;
    assert_eq!(summary.launch_configs.new, 1);
    assert_eq!(summary.sessions.new, 1);
    // The only config of the game becomes its default.
    let configs = core
        .games()
        .launch_configs()
        .list(game_id(1))
        .await
        .expect("list");
    assert!(configs[0].is_default);

    // A game that is neither in the file nor in the database refuses the file.
    let mut file = base();
    push(
        &mut file,
        "sessions",
        session(12, 77, NOW - 2 * HOUR, NOW - HOUR),
    );
    let error = import(&core, &file, ImportMode::Merge)
        .await
        .expect_err("unknown game");
    assert_eq!(field_of(&error).as_deref(), Some("game_id"));
    let details = payload(&error).details.expect("details");
    assert_eq!(details["array"], "sessions");
    assert_eq!(details["index"], 0);
}

#[tokio::test]
async fn caps_count_the_database_and_the_file_together() {
    let core = core().await;
    let hades = game_id(1);
    insert_game(&core, hades, "Hades").await;
    for i in 0..15 {
        add_config(
            &core,
            hades,
            &format!("c{i}"),
            &absolute(&format!("c{i}.exe")),
        )
        .await;
    }
    let mut file = base();
    push(
        &mut file,
        "launch_configs",
        config(100, 1, &absolute("x.exe")),
    );
    imported(&core, &file, ImportMode::Merge).await;
    let mut file = base();
    push(
        &mut file,
        "launch_configs",
        config(101, 1, &absolute("y.exe")),
    );
    let error = import(&core, &file, ImportMode::Merge)
        .await
        .expect_err("over the cap");
    assert_eq!(error.code(), "transfer.invalid_file");

    let mut file = base();
    for g in 0..3_u128 {
        push(&mut file, "games", game(200 + g, &format!("G{g}")));
        for m in 0..22_u128 {
            push(
                &mut file,
                "processes",
                process(
                    1_000 + g * 100 + m,
                    200 + g,
                    "cmdline_contains",
                    &format!("--flag-{g}-{m}"),
                ),
            );
        }
    }
    let error = import(&core, &file, ImportMode::Merge)
        .await
        .expect_err("cmdline cap");
    assert_eq!(error.code(), "transfer.invalid_file");
    assert_eq!(
        payload(&error).details.expect("details")["array"],
        "processes"
    );

    let mut file = base();
    push(&mut file, "games", game(300, "Many"));
    for m in 0..33_u128 {
        push(
            &mut file,
            "processes",
            process(2_000 + m, 300, "exe_name", &format!("m{m}.exe")),
        );
    }
    let error = import(&core, &file, ImportMode::Merge)
        .await
        .expect_err("matcher cap");
    assert_eq!(payload(&error).details.expect("details")["index"], 32);
    assert_eq!(count(&core, "game").await, 1);
}

#[tokio::test]
async fn a_second_import_while_one_runs_is_declined() {
    let core = core().await;
    let _busy = core.transfer().inner.busy.try_lock().expect("lock");
    let outcome = import(&core, &base(), ImportMode::Merge)
        .await
        .expect("import");
    assert_eq!(outcome, ImportOutcome::Declined);
}

#[tokio::test]
async fn new_games_never_read_an_icon_from_an_imported_program() {
    // The imported config is unconfirmed, and the file cannot carry an icon source: the image
    // pipeline must not read the target (ADR 0018, ADR 0020).
    let images = tempfile::tempdir().expect("tempdir");
    let core = Core::open_temporary_with_images(images.path())
        .await
        .expect("open");
    core.sessions().use_clocks(Arc::new(FakeClocks::new(NOW)));
    let program = images.path().join("planted.exe");
    std::fs::write(&program, b"MZ not really a program").expect("write");
    let mut file = base();
    push(&mut file, "games", game(1, "Planted"));
    let mut entry = config(2, 1, program.to_str().expect("utf-8"));
    entry["is_default"] = json!(true);
    push(&mut file, "launch_configs", entry);
    imported(&core, &file, ImportMode::Merge).await;

    let icon_source: Option<String> =
        sqlx::query_scalar("SELECT icon_source FROM game WHERE id = ?1")
            .bind(game_id(1))
            .fetch_one(core.pool())
            .await
            .expect("game");
    assert_eq!(icon_source, None);
    let outcome = core
        .assets()
        .populate_new_game(game_id(1), None)
        .await
        .expect("populate");
    assert!(!outcome.icon_updated && !outcome.hero_updated);
    let error = core
        .assets()
        .refresh(game_id(1), crate::assets::RefreshMode::IconFromExe)
        .await
        .expect_err("unconfirmed");
    assert_eq!(error.code(), "assets.no_image");
    assert!(!images.path().join(uid(1)).exists());
}
