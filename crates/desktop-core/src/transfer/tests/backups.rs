//! Version 2 of the format and the import review (ADR 0031): backup configs in a file, the save
//! path check on them, the review's text, the reviewed set, and the replace import that keeps the
//! games with snapshots (ADR 0028).

use sqlx::SqlitePool;

use super::*;
use crate::backups::save_path::SavePathContext;
use crate::games::validate::Platform;

/// A valid, empty version 2 file.
fn base_v2() -> Value {
    let mut file = base();
    file["version"] = json!(2);
    file
}

fn backup(game: u128, save_path: &str) -> Value {
    json!({
        "game_id": uid(game),
        "save_path": save_path,
        "include_globs": ["*.sav"],
        "exclude_globs": null,
        "auto_enabled": true,
        "min_session_minutes": 15,
        "auto_keep_last": 10,
        "auto_keep_days": null,
        "auto_keep_rule": "and",
        "manual_keep_last": null,
        "manual_keep_days": 90,
        "manual_keep_rule": "or",
        "created_at": 2_000,
        "updated_at": 3_000,
    })
}

/// The config of a game, as the database holds it.
async fn config_of(core: &Core, game: GameId) -> Option<crate::backups::BackupConfig> {
    let mut conn = core.pool().acquire().await.expect("conn");
    crate::backups::load_config(&mut conn, game)
        .await
        .expect("config")
}

async fn store(core: &Core, game: GameId, save_path: &str) {
    let config = crate::backups::BackupConfig::new(game, save_path.to_owned(), 5_000);
    let mut conn = core.pool().acquire().await.expect("conn");
    crate::backups::store_config(&mut conn, &config)
        .await
        .expect("store");
}

/// A snapshot row of a game, without files: enough for the foreign key.
async fn insert_snapshot(core: &Core, n: u128, game: GameId) {
    sqlx::query(
        "INSERT INTO backup_snapshot (id, game_id, trigger, file_count, total_size, created_at)
         VALUES (?1, ?2, 'manual', 0, 0, 1000)",
    )
    .bind(Uuid::from_u128(n))
    .bind(game)
    .execute(core.pool())
    .await
    .expect("snapshot");
}

/// Answers yes, after running SQL on the database while the dialog is "open": as a script could.
struct Meddler {
    pool: SqlitePool,
    sql: Vec<&'static str>,
    asked: Mutex<Vec<ImportConfirmRequest>>,
}

impl ImportConfirmer for Meddler {
    async fn confirm(&self, request: &ImportConfirmRequest) -> Confirmation {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request.clone());
        for sql in &self.sql {
            sqlx::query(*sql).execute(&self.pool).await.expect("meddle");
        }
        Confirmation::Approved
    }
}

#[tokio::test]
async fn a_version_1_file_still_imports() {
    let core = core().await;
    let mut file = base();
    push(&mut file, "games", game(1, "Hades"));
    push(
        &mut file,
        "launch_configs",
        config(2, 1, &absolute("hades.exe")),
    );
    let summary = imported(&core, &file, ImportMode::Merge).await;
    assert_eq!(summary.games.new, 1);
    assert_eq!(summary.launch_configs.new, 1);
    assert_eq!(summary.backup_configs, ImportCounts::default());
}

#[tokio::test]
async fn a_version_2_file_round_trips_its_backup_configs() {
    let source = core().await;
    insert_game(&source, game_id(1), "Hades").await;
    insert_game(&source, game_id(2), "Celeste").await;
    let mut config = crate::backups::BackupConfig::new(game_id(1), "/games/hades/saves".into(), 7);
    config.include_globs = Some(vec!["*.sav".to_owned(), "profiles/**".to_owned()]);
    config.auto_enabled = true;
    config.auto_keep_last = Some(4);
    config.auto_keep_rule = crate::backups::KeepRule::And;
    config.manual_keep_days = Some(12);
    config.updated_at = Some(9);
    {
        let mut conn = source.pool().acquire().await.expect("conn");
        crate::backups::store_config(&mut conn, &config)
            .await
            .expect("store");
    }
    let export = source.transfer().export().await.expect("export");
    let file: Value = serde_json::from_str(&export.text).expect("json");
    assert_eq!(file["version"], 2);
    assert_eq!(file["backup_configs"].as_array().map(Vec::len), Some(1));
    assert_eq!(file["backup_configs"][0]["save_path"], "/games/hades/saves");
    // Nothing of the snapshots or the root.
    assert!(!export.text.contains("snapshot"));
    assert!(!export.text.contains("root_dir"));

    let target = core().await;
    let answer = Answer::yes();
    let outcome = target
        .transfer()
        .import_bytes(export.text.clone().into_bytes(), ImportMode::Merge, &answer)
        .await
        .expect("import");
    let ImportOutcome::Imported(summary) = outcome else {
        panic!("declined");
    };
    assert_eq!(summary.backup_configs.new, 1);
    assert_eq!(config_of(&target, game_id(1)).await, Some(config.clone()));
    assert_eq!(config_of(&target, game_id(2)).await, None);
    assert!(
        answer.asked()[0]
            .message
            .contains("Save folders that the import adds or changes (1):\n  /games/hades/saves"),
        "{}",
        answer.asked()[0].message
    );

    // Again: unchanged, and nothing is listed in the review.
    let answer = Answer::yes();
    let outcome = target
        .transfer()
        .import_bytes(export.text.into_bytes(), ImportMode::Merge, &answer)
        .await
        .expect("import");
    let ImportOutcome::Imported(summary) = outcome else {
        panic!("declined");
    };
    assert_eq!(summary.backup_configs.unchanged, 1);
    assert!(!answer.asked()[0].message.contains("Save folders"));
    assert!(!answer.asked()[0].message.contains("Programs"));
}

#[tokio::test]
async fn merge_lets_the_file_win_and_skips_the_config_of_a_skipped_game() {
    let core = core().await;
    insert_game(&core, game_id(1), "Hades").await;
    store(&core, game_id(1), "/games/old").await;
    // Game 9 has the SGDB ID that game 2 of the file has: game 2 is skipped, and its config.
    insert_game(&core, game_id(9), "Other").await;
    sqlx::query("UPDATE game SET sgdb_id = 5 WHERE id = ?1")
        .bind(game_id(9))
        .execute(core.pool())
        .await
        .expect("sgdb");
    let mut file = base_v2();
    push(&mut file, "games", game(1, "Hades"));
    let mut taken = game(2, "Celeste");
    taken["sgdb_id"] = json!(5);
    push(&mut file, "games", taken);
    push(&mut file, "backup_configs", backup(1, "/games/new"));
    push(&mut file, "backup_configs", backup(2, "/games/celeste"));
    let summary = imported(&core, &file, ImportMode::Merge).await;
    assert_eq!(summary.backup_configs.changed, 1);
    assert_eq!(summary.backup_configs.skipped, 1);
    assert!(summary.skipped.contains(&SkippedEntry {
        kind: ImportKind::BackupConfig,
        id: Uuid::from_u128(2),
        reason: SkipReason::GameSkipped,
    }));
    let config = config_of(&core, game_id(1)).await.expect("config");
    assert_eq!(config.save_path, "/games/new");
    assert_eq!(config.min_session_minutes, 15);
    assert_eq!(config.created_at, 2_000);
    assert_eq!(config_of(&core, game_id(2)).await, None);
}

#[tokio::test]
async fn hostile_save_paths_drop_their_config_and_the_game_still_imports() {
    let core = core().await;
    let data_folder = core.backups().data_folder().to_string_lossy().into_owned();
    let paths = [
        "/home/player".to_owned(),
        "/".to_owned(),
        r"C:\Windows".to_owned(),
        r"\\server\share\saves".to_owned(),
        "saves/relative".to_owned(),
        "/games/a\nb".to_owned(),
        "/games/\u{202e}evas".to_owned(),
        "/games/zero\u{200b}width".to_owned(),
        format!("{data_folder}/saves"),
        "/mnt".to_owned(),
        "/usr/share/game".to_owned(),
        "/games/x/../../etc".to_owned(),
    ];
    let mut file = base_v2();
    for (n, path) in (1_u128..).zip(&paths) {
        push(&mut file, "games", game(n, &format!("Game {n}")));
        push(&mut file, "backup_configs", backup(n, path));
    }
    // A folder that does not exist is fine.
    push(&mut file, "games", game(100, "Fine"));
    push(&mut file, "backup_configs", backup(100, "/nowhere/at/all"));
    let answer = Answer::yes();
    let outcome = core
        .transfer()
        .import_bytes(bytes(&file), ImportMode::Merge, &answer)
        .await
        .expect("import");
    let ImportOutcome::Imported(summary) = outcome else {
        panic!("declined");
    };
    assert_eq!(
        summary.games.new,
        u32::try_from(paths.len()).expect("few") + 1
    );
    assert_eq!(summary.backup_configs.new, 1);
    assert_eq!(
        summary.backup_configs_dropped_total,
        u32::try_from(paths.len()).expect("few")
    );
    let reasons: Vec<ConfigDropReason> = summary
        .backup_configs_dropped
        .iter()
        .map(|d| d.reason)
        .collect();
    use ConfigDropReason as R;
    assert_eq!(
        reasons,
        vec![
            R::Home,
            R::Root,
            R::InvalidPath,
            R::InvalidPath,
            R::InvalidPath,
            R::InvalidPath,
            R::InvalidPath,
            R::InvalidPath,
            // With the Unix rules, the data folder of a Windows test run is no absolute path.
            if cfg!(windows) {
                R::InvalidPath
            } else {
                R::GttData
            },
            R::SharedFolder,
            R::SystemFolder,
            R::InvalidPath,
        ]
    );
    for n in 1..=u128::try_from(paths.len()).expect("few") {
        assert_eq!(config_of(&core, game_id(n)).await, None, "game {n}");
    }
    assert!(config_of(&core, game_id(100)).await.is_some());
    let message = &answer.asked()[0].message;
    assert!(message.contains("left out, because their save folder is not allowed: 12"));
    assert!(message.contains("  /nowhere/at/all"));
    for path in paths.iter().filter(|p| p.len() > 1) {
        assert!(!message.contains(path.as_str()), "{path:?} in {message}");
    }
    assert!(!message.contains('\u{202e}') && !message.contains('\u{200b}'));
}

#[test]
fn windows_save_paths_get_the_windows_rules() {
    let context = SavePathContext::new(
        review::test_known_folders(Platform::Windows),
        r"C:\Users\player\AppData\Roaming\gtt".to_owned(),
        r"E:\gtt-backups".to_owned(),
    );
    use ConfigDropReason as R;
    for (path, reason) in [
        (r"C:\Users\player", Some(R::Home)),
        (r"C:\", Some(R::Root)),
        (r"D:\", Some(R::Root)),
        (r"c:\windows\system32", Some(R::SystemFolder)),
        (r"\\server\share\saves", Some(R::InvalidPath)),
        (r"\\?\C:\saves", Some(R::InvalidPath)),
        (r"saves", Some(R::InvalidPath)),
        (r"C:saves", Some(R::InvalidPath)),
        (r"C:\Users\player\Documents", Some(R::UserFolder)),
        (r"C:\Program Files", Some(R::SharedFolder)),
        (r"E:\gtt-backups\x", Some(R::GttData)),
        (r"C:\Users\player\AppData\Roaming\gtt", Some(R::GttData)),
        (r"C:\Users\player\Saved Games\Hades", None),
        (r"D:\Games\Hades\saves", None),
        // Names that Windows reads as other names.
        (r"C:\Users\player\Documents.", Some(R::InvalidPath)),
        (r"C:\Users.", Some(R::InvalidPath)),
        (r"C:\ ", Some(R::InvalidPath)),
        (r"C:\Users\player\DOCUME~1", Some(R::InvalidPath)),
    ] {
        assert_eq!(
            review::check_imported_save_path(path, &context).err(),
            reason,
            "{path}"
        );
    }
}

#[test]
fn a_config_value_out_of_range_refuses_the_file() {
    for (field, value) in [
        ("min_session_minutes", json!(1441)),
        ("min_session_minutes", json!(-1)),
        ("auto_keep_last", json!(0)),
        ("auto_keep_days", json!(3651)),
        ("manual_keep_last", json!(1001)),
        ("auto_keep_rule", json!("xor")),
        ("include_globs", json!(["/abs"])),
        ("include_globs", json!(["../up"])),
        ("exclude_globs", json!(["a\u{202e}b"])),
        ("include_globs", json!(vec!["*"; 33])),
        ("save_path", json!(5)),
        ("created_at", json!(-1)),
    ] {
        let mut file = base_v2();
        push(&mut file, "games", game(1, "Hades"));
        let mut entry = backup(1, "/games/saves");
        entry[field] = value.clone();
        push(&mut file, "backup_configs", entry);
        let error = refused(&file);
        assert_eq!(
            field_of(&error).as_deref(),
            Some(field),
            "{field} = {value}"
        );
    }
    // An unknown field, and two configs for one game.
    let mut file = base_v2();
    let mut entry = backup(1, "/games/saves");
    entry["cloud_sync"] = json!(true);
    push(&mut file, "backup_configs", entry);
    assert_eq!(field_of(&refused(&file)).as_deref(), Some("cloud_sync"));
    let mut file = base_v2();
    push(&mut file, "backup_configs", backup(1, "/games/a"));
    push(&mut file, "backup_configs", backup(1, "/games/b"));
    assert_eq!(field_of(&refused(&file)).as_deref(), Some("game_id"));
    // More configs than games can have.
    let mut file = base_v2();
    file["backup_configs"] = Value::Array(vec![json!(0); MAX_GAMES + 1]);
    let error = refused(&file);
    assert!(error.to_string().contains("5000"), "{error}");
}

#[tokio::test]
async fn a_config_for_a_game_nowhere_refuses_the_file() {
    let core = core().await;
    let mut file = base_v2();
    push(&mut file, "backup_configs", backup(1, "/games/saves"));
    let error = import(&core, &file, ImportMode::Merge)
        .await
        .expect_err("no game");
    assert_eq!(field_of(&error).as_deref(), Some("game_id"));
    // Also when the config is dropped.
    let mut file = base_v2();
    push(&mut file, "backup_configs", backup(1, "/"));
    let error = import(&core, &file, ImportMode::Merge)
        .await
        .expect_err("no game");
    assert_eq!(field_of(&error).as_deref(), Some("game_id"));
}

#[tokio::test]
async fn the_review_lists_programs_addresses_and_save_folders_that_change() {
    let core = core().await;
    insert_game(&core, game_id(1), "Hades").await;
    let mut file = base_v2();
    push(&mut file, "games", game(1, "Hades"));
    let mut with_args = config(10, 1, &absolute("hades.exe"));
    with_args["launch_arguments"] = json!("-windowed");
    push(&mut file, "launch_configs", with_args);
    push(
        &mut file,
        "launch_configs",
        uri_config(11, 1, "steam://rungameid/1145360"),
    );
    push(&mut file, "backup_configs", backup(1, "/games/hades"));
    let answer = Answer::no();
    core.transfer()
        .import_bytes(bytes(&file), ImportMode::Merge, &answer)
        .await
        .expect("import");
    let message = &answer.asked()[0].message;
    assert!(
        message.contains(&format!(
            "Programs that the import adds or changes (1):\n  {}\n    arguments: -windowed",
            absolute("hades.exe")
        )),
        "{message}"
    );
    assert!(message.contains(
        "Addresses (URIs) that the import adds or changes (1):\n  steam: steam://rungameid/1145360"
    ));
    assert!(message.contains("Save folders that the import adds or changes (1):\n  /games/hades"));
    // No game name.
    assert!(!message.contains("Hades\n") && !message.contains(": Hades"));
}

#[tokio::test]
async fn the_review_shows_at_most_15_programs_and_cuts_long_ones() {
    let core = core().await;
    let mut file = base_v2();
    push(&mut file, "games", game(1, "Hades"));
    let long = absolute(&format!("{}.exe", "x".repeat(300)));
    push(&mut file, "launch_configs", config(100, 1, &long));
    for n in 0..15 {
        push(
            &mut file,
            "launch_configs",
            config(200 + n, 1, &absolute(&format!("p{n}.exe"))),
        );
    }
    let answer = Answer::no();
    core.transfer()
        .import_bytes(bytes(&file), ImportMode::Merge, &answer)
        .await
        .expect("import");
    let message = &answer.asked()[0].message;
    assert!(
        message.contains("Programs that the import adds or changes (16):"),
        "{message}"
    );
    assert!(message.contains("  and 1 more"));
    assert!(!message.contains(&long));
    let cut = message
        .lines()
        .find(|l| l.contains('…'))
        .expect("a cut line");
    assert_eq!(
        cut.trim_start().chars().count(),
        review::MAX_REVIEW_LINE_CHARS
    );
}

/// The database changes while the review is open: a launch config and a backup config that
/// were unchanged (so not in the review) are deleted. The second plan would add them, so they
/// are skipped as not reviewed, and nothing unreviewed is written.
#[tokio::test]
async fn the_import_never_writes_what_the_review_did_not_show() {
    let core = core().await;
    let mut file = base_v2();
    push(&mut file, "games", game(1, "Hades"));
    push(
        &mut file,
        "launch_configs",
        config(10, 1, &absolute("hades.exe")),
    );
    push(&mut file, "backup_configs", backup(1, "/games/hades"));
    imported(&core, &file, ImportMode::Merge).await;

    let meddler = Meddler {
        pool: core.pool().clone(),
        sql: vec![
            "DELETE FROM game_launch_config",
            "DELETE FROM game_backup_config",
        ],
        asked: Mutex::new(Vec::new()),
    };
    let outcome = core
        .transfer()
        .import_bytes(bytes(&file), ImportMode::Merge, &meddler)
        .await
        .expect("import");
    let ImportOutcome::Imported(summary) = outcome else {
        panic!("declined");
    };
    let asked = meddler
        .asked
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert!(
        !asked[0].message.contains("Programs"),
        "{}",
        asked[0].message
    );
    assert!(!asked[0].message.contains("Save folders"));
    assert_eq!(count(&core, "game_launch_config").await, 0);
    assert_eq!(config_of(&core, game_id(1)).await, None);
    for (kind, id) in [
        (ImportKind::LaunchConfig, Uuid::from_u128(10)),
        (ImportKind::BackupConfig, Uuid::from_u128(1)),
    ] {
        assert!(
            summary.skipped.contains(&SkippedEntry {
                kind,
                id,
                reason: SkipReason::NotReviewed,
            }),
            "{summary:#?}"
        );
    }
}

/// A reviewed entry is the owner with its value: the second plan cannot move a reviewed path to
/// another config, or a changed path in.
#[tokio::test]
async fn a_change_between_the_plans_cannot_add_an_unreviewed_path() {
    let core = core().await;
    insert_game(&core, game_id(1), "Hades").await;
    store(&core, game_id(1), "/games/hades").await;
    let mut file = base_v2();
    push(&mut file, "games", game(1, "Hades"));
    push(&mut file, "games", game(2, "Celeste"));
    push(&mut file, "backup_configs", backup(1, "/games/hades"));
    push(&mut file, "backup_configs", backup(2, "/games/celeste"));
    // While the review is open, game 1's config gets another path: the file's path is then a
    // change that the review did not show.
    let meddler = Meddler {
        pool: core.pool().clone(),
        sql: vec!["UPDATE game_backup_config SET save_path = '/games/other'"],
        asked: Mutex::new(Vec::new()),
    };
    let outcome = core
        .transfer()
        .import_bytes(bytes(&file), ImportMode::Merge, &meddler)
        .await
        .expect("import");
    let ImportOutcome::Imported(summary) = outcome else {
        panic!("declined");
    };
    let message = meddler.asked.lock().unwrap_or_else(PoisonError::into_inner)[0]
        .message
        .clone();
    assert!(message.contains("(1):\n  /games/celeste"), "{message}");
    assert_eq!(
        config_of(&core, game_id(1))
            .await
            .map(|c| c.save_path)
            .as_deref(),
        Some("/games/other")
    );
    assert_eq!(
        config_of(&core, game_id(2))
            .await
            .map(|c| c.save_path)
            .as_deref(),
        Some("/games/celeste")
    );
    assert_eq!(summary.backup_configs.new, 1);
    assert_eq!(summary.backup_configs.skipped, 1);
}

#[tokio::test]
async fn replace_keeps_the_games_that_have_snapshots() {
    let core = core().await;
    // Game 1: snapshots, not in the file. Its legacy key and SGDB ID go to game 3 of the file.
    insert_game(&core, game_id(1), "Hades").await;
    let key = Uuid::from_u128(77);
    sqlx::query("UPDATE game SET legacy_key = ?2, sgdb_id = 42 WHERE id = ?1")
        .bind(game_id(1))
        .bind(key)
        .execute(core.pool())
        .await
        .expect("keys");
    store(&core, game_id(1), "/games/hades").await;
    insert_snapshot(&core, 500, game_id(1)).await;
    insert_session(
        &core,
        SessionId::from_uuid(Uuid::from_u128(600)),
        game_id(1),
        NOW - 2 * HOUR,
        Some(NOW - HOUR),
    )
    .await;
    // Game 2: snapshots, and in the file without a config: the file's row and no config.
    insert_game(&core, game_id(2), "Celeste").await;
    store(&core, game_id(2), "/games/celeste").await;
    insert_snapshot(&core, 501, game_id(2)).await;
    // Game 4: no snapshots: deleted.
    insert_game(&core, game_id(4), "Gone").await;
    store(&core, game_id(4), "/games/gone").await;

    let mut file = base_v2();
    push(&mut file, "games", game(2, "Celeste (file)"));
    let mut claimer = game(3, "Hades again");
    claimer["legacy_key"] = json!(key.hyphenated().to_string());
    claimer["sgdb_id"] = json!(42);
    push(&mut file, "games", claimer);
    push(&mut file, "backup_configs", backup(3, "/games/hades2"));

    let answer = Answer::yes();
    let outcome = core
        .transfer()
        .import_bytes(bytes(&file), ImportMode::Replace, &answer)
        .await
        .expect("import");
    let ImportOutcome::Imported(summary) = outcome else {
        panic!("declined");
    };
    let message = &answer.asked()[0].message;
    assert!(
        message.contains("Kept for their save backups: 1 games"),
        "{message}"
    );
    let deleted = summary.deleted.expect("replace");
    assert_eq!(deleted.games_kept_for_backups, 1);
    assert_eq!(deleted.games, 2);
    assert_eq!(
        summary.kept_for_backups,
        vec![KeptForBackups {
            game_id: game_id(1),
            legacy_key_cleared: true,
            sgdb_id_cleared: true,
        }]
    );

    let row: (bool, Option<Uuid>, Option<i64>) =
        sqlx::query_as("SELECT is_deleted, legacy_key, sgdb_id FROM game WHERE id = ?1")
            .bind(game_id(1))
            .fetch_one(core.pool())
            .await
            .expect("kept game");
    assert_eq!(row, (true, None, None));
    assert_eq!(
        config_of(&core, game_id(1))
            .await
            .map(|c| c.save_path)
            .as_deref(),
        Some("/games/hades")
    );
    let celeste: (String, bool) = sqlx::query_as("SELECT name, is_deleted FROM game WHERE id = ?1")
        .bind(game_id(2))
        .fetch_one(core.pool())
        .await
        .expect("replaced game");
    assert_eq!(celeste, ("Celeste (file)".to_owned(), false));
    assert_eq!(config_of(&core, game_id(2)).await, None);
    assert!(config_of(&core, game_id(3)).await.is_some());
    let gone: Option<i64> = sqlx::query_scalar("SELECT 1 FROM game WHERE id = ?1")
        .bind(game_id(4))
        .fetch_optional(core.pool())
        .await
        .expect("gone");
    assert_eq!(gone, None);
    let snapshots: i64 = sqlx::query_scalar("SELECT count(*) FROM backup_snapshot")
        .fetch_one(core.pool())
        .await
        .expect("snapshots");
    assert_eq!(snapshots, 2);
    assert_eq!(count(&core, "game_session").await, 0);
}

/// An imported save path that exists is checked on its resolved form too: a link cannot hide
/// GTT's data folder or the home folder. A path that does not exist is checked as text only.
#[cfg(unix)]
#[test]
fn an_existing_imported_save_path_is_checked_on_its_resolved_form() {
    let dir = tempfile::tempdir().expect("tempdir");
    let base = std::fs::canonicalize(dir.path()).expect("canonicalize");
    let text = |path: &std::path::Path| path.to_str().expect("utf-8").to_owned();
    let data = base.join("data");
    let home = base.join("home");
    std::fs::create_dir_all(&data).expect("mkdir");
    std::fs::create_dir_all(home.join("Games/saves")).expect("mkdir");
    let links = base.join("links");
    std::fs::create_dir_all(&links).expect("mkdir");
    std::os::unix::fs::symlink(&data, links.join("to-data")).expect("symlink");
    std::os::unix::fs::symlink(&home, links.join("to-home")).expect("symlink");
    let context = SavePathContext::new(
        crate::backups::save_path::KnownFolders {
            platform: Platform::Unix,
            home: Some(text(&home)),
            user_folders: Vec::new(),
            windows_folder: None,
            shared_folders: Vec::new(),
        },
        text(&data),
        text(&base.join("backups")),
    )
    .with_resolved();
    use ConfigDropReason as R;
    for (path, reason) in [
        (links.join("to-data"), Some(R::GttData)),
        (links.join("to-home"), Some(R::Home)),
        (links.join("to-home/Games/saves"), None),
        (links.join("to-data/missing"), None),
    ] {
        assert_eq!(
            review::check_imported_save_path(&text(&path), &context).err(),
            reason,
            "{}",
            path.display()
        );
    }
}
