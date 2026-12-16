//! Tests of Locate…: the start folder of the picker, and moving a launch config to a picked file.

use super::*;

/// Writes a launchable file `<dir>/<sub>/<name>`, and its folders. Returns its path as the picker
/// would.
fn exe_in(dir: &TempDir, sub: &str, name: &str) -> String {
    let folder = dir.path().join(sub);
    std::fs::create_dir_all(&folder).expect("create folder");
    let path = folder.join(name);
    std::fs::write(&path, b"").expect("write file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    path_text(&path)
}

/// The path with symbolic links resolved on Linux, as the default matchers hold it.
fn real(path: &str) -> String {
    if cfg!(target_os = "linux") {
        path_text(&std::fs::canonicalize(path).expect("canonicalize"))
    } else {
        path.to_owned()
    }
}

fn folder_of(path: &str) -> String {
    path_text(
        std::path::Path::new(path)
            .parent()
            .expect("a file has a folder"),
    )
}

/// Adds a game from `<dir>/<sub>/<name>`.
async fn game_in(core: &Core, dir: &TempDir, sub: &str, name: &str) -> GameDetail {
    core.games()
        .create_from_path(&exe_in(dir, sub, name))
        .await
        .expect("create game")
}

fn configs(core: &Core) -> &LaunchConfigs {
    core.games().launch_configs()
}

/// Writes the target column directly, as a hostile page cannot over IPC but an old version or a
/// bug could have left it.
async fn set_target(core: &Core, config: LaunchConfigId, target: &str) {
    sqlx::query("UPDATE game_launch_config SET target = ?2 WHERE id = ?1")
        .bind(config)
        .bind(target)
        .execute(core.pool())
        .await
        .expect("update");
}

async fn is_confirmed(core: &Core, game: GameId, config: LaunchConfigId) -> bool {
    load_for_launch(core.pool(), game, Some(config))
        .await
        .expect("load")
        .is_confirmed()
}

fn suggestion(
    matcher: &Matcher,
    old: impl Into<String>,
    new: impl Into<String>,
) -> MatcherSuggestion {
    MatcherSuggestion {
        matcher_id: matcher.id,
        kind: matcher.kind,
        old_value: old.into(),
        new_value: new.into(),
    }
}

fn matcher_of(game: &GameDetail, kind: MatcherKind) -> &Matcher {
    game.matchers
        .iter()
        .find(|m| m.kind == kind)
        .unwrap_or_else(|| panic!("the game has no {kind:?} matcher"))
}

// The start folder of the picker

#[tokio::test]
async fn the_picker_starts_in_the_folder_of_a_missing_file() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "games", "Game.exe").await;
    let config = &game.launch_configs[0];
    std::fs::remove_file(&config.target).expect("delete the file");

    let start = configs(&core)
        .nearest_existing_folder(config.id)
        .await
        .expect("nearest");
    assert_eq!(start, Some(dir.path().join("games")));
}

#[tokio::test]
async fn the_picker_starts_in_the_nearest_parent_that_exists() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "games", "Game.exe").await;
    let config = game.launch_configs[0].id;
    // Only `games` exists of this chain.
    let target = dir.path().join("games/a/b/c/Game.exe");
    set_target(&core, config, &path_text(&target)).await;

    let start = configs(&core)
        .nearest_existing_folder(config)
        .await
        .expect("nearest");
    assert_eq!(start, Some(dir.path().join("games")));

    // A file in the chain is no folder: the walk goes on above it.
    std::fs::write(dir.path().join("games/a"), b"").expect("write a file named a");
    let start = configs(&core)
        .nearest_existing_folder(config)
        .await
        .expect("nearest");
    assert_eq!(start, Some(dir.path().join("games")));
}

#[tokio::test]
async fn the_picker_starts_in_the_folder_of_a_target_that_still_exists() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "games", "Game.exe").await;
    let start = configs(&core)
        .nearest_existing_folder(game.launch_configs[0].id)
        .await
        .expect("nearest");
    assert_eq!(start, Some(dir.path().join("games")));
}

#[tokio::test]
async fn a_target_that_fails_the_text_checks_is_never_touched() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "games", "Game.exe").await;
    let config = game.launch_configs[0].id;
    let existing = path_text(&dir.path().join("games"));
    // The first one would find `src` relative to the folder of the tests, which exists; the
    // others would find `games`, which exists. None of them may be read.
    let targets = [
        "src/missing.exe".to_owned(),
        r"\\server\share\Game.exe".to_owned(),
        "//server/share\u{0}/Game.exe".to_owned(),
        format!("{existing}/\u{202e}x/Game.exe"),
        format!("{existing}/\u{200b}/Game.exe"),
        format!("{existing}/line\nbreak/Game.exe"),
        String::new(),
    ];
    for target in targets {
        set_target(&core, config, &target).await;
        let start = configs(&core)
            .nearest_existing_folder(config)
            .await
            .expect("nearest");
        assert_eq!(start, None, "{target:?}");
    }
}

#[tokio::test]
async fn only_a_program_has_a_start_folder_and_the_config_must_exist() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "games", "Game.exe").await;
    let link = configs(&core)
        .create(game.id, new_uri("Steam", "steam://rungameid/1"))
        .await
        .expect("create a link");

    let error = configs(&core)
        .nearest_existing_folder(link.id)
        .await
        .expect_err("a link");
    assert_eq!(error.code(), "validation.invalid");
    let error = configs(&core)
        .nearest_existing_folder(LaunchConfigId::generate())
        .await
        .expect_err("unknown");
    assert_eq!(error.code(), "launch_config.not_found");

    core.games().delete(game.id).await.expect("delete game");
    let error = configs(&core)
        .nearest_existing_folder(game.launch_configs[0].id)
        .await
        .expect_err("deleted game");
    assert_eq!(error.code(), "launch_config.not_found");
}

// Moving a launch config to the picked file

#[tokio::test]
async fn relocate_points_the_config_at_the_new_file_and_sends_one_event() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "old", "Game.exe").await;
    let config = game.launch_configs[0].clone();
    std::fs::remove_dir_all(dir.path().join("old")).expect("move the game away");
    let picked = exe_in(&dir, "new", "Game.exe");
    let mut rx = core.events().subscribe();

    let relocated = configs(&core)
        .relocate(config.id, &picked)
        .await
        .expect("relocate");

    let new = &relocated.config;
    assert_eq!(new.id, config.id);
    assert_eq!(new.game_id, game.id);
    assert_eq!(new.name, config.name);
    assert_eq!(new.kind, LaunchKind::Executable);
    assert_eq!(new.target, picked, "stored as picked");
    assert_eq!(
        new.working_directory.as_deref(),
        Some(folder_of(&picked).as_str()),
        "the working directory was the old folder, so it moves"
    );
    assert!(new.is_default);
    assert_eq!(drain(&mut rx), changed(&[game.id]));

    // What was returned is what is stored, and the config is confirmed: the next launch does not
    // ask (ADR 0018).
    let stored = core.games().get(game.id).await.expect("get");
    assert_eq!(stored.launch_configs.as_slice(), std::slice::from_ref(new));
    assert!(is_confirmed(&core, game.id, config.id).await);

    // The duplicate check now sees the new target, and no longer the old one.
    let error = core
        .games()
        .create_from_path(&picked)
        .await
        .expect_err("the new target is taken");
    assert_eq!(error.code(), "game.conflict");
    std::fs::create_dir_all(dir.path().join("old")).expect("mkdir");
    let again = exe_in(&dir, "old", "Game.exe");
    core.games()
        .create_from_path(&again)
        .await
        .expect("the old target is free again");
}

#[tokio::test]
async fn the_folder_matcher_follows_a_file_that_moved_to_another_folder() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "old", "Game.exe").await;
    let old_folder = matcher_of(&game, MatcherKind::ExeFolder).clone();
    let picked = exe_in(&dir, "new", "Game.exe");

    let relocated = configs(&core)
        .relocate(game.launch_configs[0].id, &picked)
        .await
        .expect("relocate");

    // The name is the same, so only the folder is offered. Nothing is applied.
    assert_eq!(
        relocated.suggestions,
        [suggestion(
            &old_folder,
            &old_folder.value,
            real(&folder_of(&picked))
        )]
    );
    let stored = core.games().get(game.id).await.expect("get");
    assert_eq!(stored.matchers, game.matchers);
}

#[tokio::test]
async fn the_name_matcher_follows_a_renamed_file() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "game", "Game.exe").await;
    let name = matcher_of(&game, MatcherKind::ExeName).clone();
    let picked = exe_in(&dir, "game", "Game2.exe");

    let relocated = configs(&core)
        .relocate(game.launch_configs[0].id, &picked)
        .await
        .expect("relocate");

    // The folder did not change, so only the name is offered.
    assert_eq!(
        relocated.suggestions,
        [suggestion(&name, "Game.exe", "Game2.exe")]
    );
    assert_eq!(
        relocated.config.working_directory.as_deref(),
        Some(folder_of(&picked).as_str())
    );
}

#[tokio::test]
async fn name_and_folder_are_both_offered_when_both_changed() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "old", "Game.exe").await;
    let picked = exe_in(&dir, "new", "Renamed.exe");

    let relocated = configs(&core)
        .relocate(game.launch_configs[0].id, &picked)
        .await
        .expect("relocate");

    assert_eq!(
        relocated.suggestions,
        [
            suggestion(
                matcher_of(&game, MatcherKind::ExeName),
                "Game.exe",
                "Renamed.exe"
            ),
            suggestion(
                matcher_of(&game, MatcherKind::ExeFolder),
                &matcher_of(&game, MatcherKind::ExeFolder).value,
                real(&folder_of(&picked))
            ),
        ]
    );
}

#[tokio::test]
async fn the_path_matcher_of_a_game_in_a_shared_folder_follows_the_file() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let _first = game_in(&core, &dir, "shared", "Game.exe").await;
    let second = game_in(&core, &dir, "shared", "GameMultiplayer.exe").await;
    let path = matcher_of(&second, MatcherKind::ExePath).clone();
    assert_eq!(path.value, real(&second.launch_configs[0].target));
    let picked = exe_in(&dir, "elsewhere", "GameMultiplayer.exe");

    let relocated = configs(&core)
        .relocate(second.launch_configs[0].id, &picked)
        .await
        .expect("relocate");

    assert_eq!(
        relocated.suggestions,
        [suggestion(&path, &path.value, real(&picked))]
    );
}

#[tokio::test]
async fn nothing_is_offered_when_the_file_is_where_it_was() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "game", "Game.exe").await;
    let config = &game.launch_configs[0];

    // The file is back (a drive that was not connected): the same path is no duplicate of itself.
    let relocated = configs(&core)
        .relocate(config.id, &config.target)
        .await
        .expect("relocate");
    assert_eq!(relocated.suggestions, []);
    assert_eq!(relocated.config.target, config.target);
}

#[tokio::test]
async fn matchers_that_the_user_changed_or_that_are_not_about_the_file_are_left_alone() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game_name_only(&core, &dir, "Game").await;
    let matchers = core.games().matchers();
    for (kind, value) in [
        (MatcherKind::ExeName, "Launcher.exe".to_owned()),
        (MatcherKind::CmdlineContains, "Game.exe".to_owned()),
        (MatcherKind::ExeFolder, absolute("else")),
    ] {
        matchers
            .create(game.id, new_matcher(kind, &value))
            .await
            .expect("matcher");
    }
    let picked = exe_in(&dir, "new", "Renamed.exe");

    let relocated = configs(&core)
        .relocate(game.launch_configs[0].id, &picked)
        .await
        .expect("relocate");

    // Only the matcher that held the old file name is offered.
    assert_eq!(
        relocated.suggestions,
        [suggestion(
            matcher_of(&game, MatcherKind::ExeName),
            "Game.exe",
            "Renamed.exe"
        )]
    );
}

#[tokio::test]
async fn a_folder_that_is_too_broad_is_not_offered() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "old", "Game.exe").await;
    // The top of a Wine prefix's C: drive: every program of the prefix would match.
    let picked = exe_in(&dir, "pfx/drive_c", "Game.exe");

    let relocated = configs(&core)
        .relocate(game.launch_configs[0].id, &picked)
        .await
        .expect("relocate");

    assert_eq!(relocated.suggestions, []);
    assert_eq!(relocated.config.target, picked, "the config still moves");

    // The name is still offered when it changed.
    let picked = exe_in(&dir, "pfx/drive_c", "Other.exe");
    let relocated = configs(&core)
        .relocate(game.launch_configs[0].id, &picked)
        .await
        .expect("relocate");
    assert_eq!(
        relocated.suggestions,
        [suggestion(
            matcher_of(&game, MatcherKind::ExeName),
            "Game.exe",
            "Other.exe"
        )]
    );
}

#[tokio::test]
async fn another_games_folder_is_not_offered() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "old", "Game.exe").await;
    let _other = game_in(&core, &dir, "taken", "Other.exe").await;
    // Both games would count the time of either one (ADR 0016).
    let picked = exe_in(&dir, "taken", "Game.exe");

    let relocated = configs(&core)
        .relocate(game.launch_configs[0].id, &picked)
        .await
        .expect("relocate");
    assert_eq!(relocated.suggestions, []);
}

#[tokio::test]
async fn a_value_the_game_already_has_is_not_offered() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "game", "Game.exe").await;
    core.games()
        .matchers()
        .create(game.id, new_matcher(MatcherKind::ExeName, "Game2.exe"))
        .await
        .expect("matcher");
    let picked = exe_in(&dir, "game", "Game2.exe");

    // `processes_update` would refuse the rename as a conflict.
    let relocated = configs(&core)
        .relocate(game.launch_configs[0].id, &picked)
        .await
        .expect("relocate");
    assert_eq!(relocated.suggestions, []);
}

#[tokio::test]
async fn a_name_that_cannot_be_a_matcher_is_not_offered() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "game", "Game.exe").await;
    // Surrounding spaces: a matcher value is trimmed, so it would never match the process. The
    // config can still start the file.
    let picked = exe_in(&dir, "game", " Spaced .exe");

    let relocated = configs(&core)
        .relocate(game.launch_configs[0].id, &picked)
        .await
        .expect("relocate");
    assert_eq!(relocated.suggestions, []);
    assert_eq!(relocated.config.target, picked);
}

// The working directory

#[tokio::test]
async fn the_working_directory_moves_only_when_it_was_the_old_folder() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "old", "Game.exe").await;
    let config = game.launch_configs[0].id;
    let custom = path_text(dir.path());

    // A folder of the user's own stays.
    configs(&core)
        .update(
            config,
            LaunchConfigPatch {
                working_directory: Some(custom.clone()),
                ..LaunchConfigPatch::default()
            },
        )
        .await
        .expect("update");
    let picked = exe_in(&dir, "new", "Game.exe");
    let relocated = configs(&core)
        .relocate(config, &picked)
        .await
        .expect("relocate");
    assert_eq!(
        relocated.config.working_directory.as_deref(),
        Some(custom.as_str())
    );

    // An empty one stays empty: the launcher uses the program's folder then.
    configs(&core)
        .update(
            config,
            LaunchConfigPatch {
                working_directory: Some(String::new()),
                ..LaunchConfigPatch::default()
            },
        )
        .await
        .expect("update");
    let picked = exe_in(&dir, "newer", "Game.exe");
    let relocated = configs(&core)
        .relocate(config, &picked)
        .await
        .expect("relocate");
    assert_eq!(relocated.config.working_directory, None);

    // The old folder, written with a trailing separator, is still the old folder.
    let old_folder = folder_of(&picked);
    configs(&core)
        .update(
            config,
            LaunchConfigPatch {
                working_directory: Some(format!("{old_folder}{}", std::path::MAIN_SEPARATOR)),
                ..LaunchConfigPatch::default()
            },
        )
        .await
        .expect("update");
    let picked = exe_in(&dir, "newest", "Game.exe");
    let relocated = configs(&core)
        .relocate(config, &picked)
        .await
        .expect("relocate");
    assert_eq!(
        relocated.config.working_directory.as_deref(),
        Some(folder_of(&picked).as_str())
    );
}

#[tokio::test]
async fn the_arguments_stay() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "old", "Game.exe").await;
    let config = game.launch_configs[0].id;
    configs(&core)
        .update(
            config,
            LaunchConfigPatch {
                launch_arguments: Some("-windowed -w \"My Game\"".to_owned()),
                ..LaunchConfigPatch::default()
            },
        )
        .await
        .expect("update");
    let picked = exe_in(&dir, "new", "Game.exe");
    let relocated = configs(&core)
        .relocate(config, &picked)
        .await
        .expect("relocate");
    assert_eq!(
        relocated.config.launch_arguments.as_deref(),
        Some("-windowed -w \"My Game\"")
    );
}

// The confirmation (ADR 0018)

#[tokio::test]
async fn a_confirmed_config_stays_confirmed_after_locate() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "old", "Game.exe").await;
    let config = game.launch_configs[0].id;
    assert!(is_confirmed(&core, game.id, config).await);

    // Also with arguments that the user approved in the launcher's native dialog.
    configs(&core)
        .update(
            config,
            LaunchConfigPatch {
                launch_arguments: Some("-ok".to_owned()),
                ..LaunchConfigPatch::default()
            },
        )
        .await
        .expect("update");
    assert!(
        !is_confirmed(&core, game.id, config).await,
        "the edit voids it"
    );
    let stored = load_for_launch(core.pool(), game.id, Some(config))
        .await
        .expect("load");
    assert!(
        store_confirmation(core.pool(), &stored)
            .await
            .expect("approve")
    );
    assert!(is_confirmed(&core, game.id, config).await);

    let picked = exe_in(&dir, "new", "Game.exe");
    configs(&core)
        .relocate(config, &picked)
        .await
        .expect("relocate");
    assert!(is_confirmed(&core, game.id, config).await);
}

#[tokio::test]
async fn a_config_from_the_page_with_nothing_but_a_program_is_confirmed_after_locate() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "game", "Game.exe").await;
    let old = path_text(&dir.path().join("gone/Game.exe"));
    let config = configs(&core)
        .create(game.id, new_executable("Typed", &old))
        .await
        .expect("create");
    assert!(!is_confirmed(&core, game.id, config.id).await);

    let picked = exe_in(&dir, "new", "Typed.exe");
    configs(&core)
        .relocate(config.id, &picked)
        .await
        .expect("relocate");
    assert!(is_confirmed(&core, game.id, config.id).await);
}

#[tokio::test]
async fn arguments_or_a_folder_from_the_page_stay_unconfirmed() {
    // A hostile page stores arguments on a config whose program is missing, and waits for the user
    // to locate the real game. The user chose the program, not the arguments.
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "game", "Game.exe").await;
    let old = path_text(&dir.path().join("gone/Game.exe"));
    let elsewhere = path_text(dir.path());

    let with_arguments = NewLaunchConfig {
        launch_arguments: Some("-load http://example.invalid/x".to_owned()),
        ..new_executable("Arguments", &old)
    };
    let with_folder = NewLaunchConfig {
        working_directory: Some(elsewhere),
        ..new_executable("Folder", &old)
    };
    for (n, new) in [with_arguments, with_folder].into_iter().enumerate() {
        let config = configs(&core).create(game.id, new).await.expect("create");
        // A file for each config: two configs may not start one file.
        let picked = exe_in(&dir, "new", &format!("Real{n}.exe"));
        let relocated = configs(&core)
            .relocate(config.id, &picked)
            .await
            .expect("relocate");
        assert_eq!(relocated.config.target, picked);
        assert!(
            !is_confirmed(&core, game.id, config.id).await,
            "{}",
            config.name
        );
        // A second pick changes nothing about that.
        configs(&core)
            .relocate(config.id, &picked)
            .await
            .expect("relocate again");
        assert!(!is_confirmed(&core, game.id, config.id).await);
    }
}

#[tokio::test]
async fn a_confirmation_for_other_fields_does_not_carry_over() {
    // A hash for fields that the config no longer has is no confirmation of the current ones.
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "game", "Game.exe").await;
    let config = game.launch_configs[0].id;
    sqlx::query("UPDATE game_launch_config SET launch_arguments = '--evil'")
        .execute(core.pool())
        .await
        .expect("set arguments");
    assert!(!is_confirmed(&core, game.id, config).await);

    let picked = exe_in(&dir, "new", "Game.exe");
    configs(&core)
        .relocate(config, &picked)
        .await
        .expect("relocate");
    assert!(!is_confirmed(&core, game.id, config).await);
}

// What is refused

#[tokio::test]
async fn a_picked_file_gets_the_checks_of_add_game_and_nothing_changes_when_it_fails() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "game", "Game.exe").await;
    let config = game.launch_configs[0].id;
    std::fs::create_dir_all(dir.path().join("folder.exe")).expect("a folder named like a program");
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut refused = vec![
        String::new(),
        "relative/Game.exe".to_owned(),
        absolute("missing/Game.exe"),
        path_text(&dir.path().join("folder.exe")),
        path_text(&dir.path().join("game")),
        format!("{}/\u{202e}Game.exe", dir.path().display()),
    ];
    #[cfg(unix)]
    refused.push(plain_file(&dir, "plain.txt"));
    let mut rx = core.events().subscribe();

    for path in &refused {
        let error = configs(&core)
            .relocate(config, path)
            .await
            .expect_err("refused");
        assert_eq!(error.code(), "validation.invalid", "{path:?}");
        assert_eq!(field_of(&error).as_deref(), Some("path"), "{path:?}");
    }
    assert_eq!(drain(&mut rx), Vec::new());
    assert_eq!(
        core.games().get(game.id).await.expect("get").launch_configs,
        game.launch_configs
    );
}

#[tokio::test]
async fn a_picked_path_that_fails_the_text_checks_is_refused_although_the_file_exists() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "game", "Game.exe").await;
    // A real file: only the text check can refuse it, and it runs before the file system is read.
    let file = exe_in(&dir, "zero\u{200b}width", "Real.exe");
    assert!(std::fs::metadata(&file).is_ok());
    let error = configs(&core)
        .relocate(game.launch_configs[0].id, &file)
        .await
        .expect_err("refused as text");
    assert_eq!(error.code(), "validation.invalid");
    assert_eq!(field_of(&error).as_deref(), Some("path"));
}

#[tokio::test]
async fn only_a_program_can_be_relocated_and_the_config_must_exist() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "game", "Game.exe").await;
    let link = configs(&core)
        .create(game.id, new_uri("Steam", "steam://rungameid/1"))
        .await
        .expect("create a link");
    let picked = exe_in(&dir, "new", "Game.exe");
    let mut rx = core.events().subscribe();

    let error = configs(&core)
        .relocate(link.id, &picked)
        .await
        .expect_err("a link");
    assert_eq!(error.code(), "validation.invalid");
    let error = configs(&core)
        .relocate(LaunchConfigId::generate(), &picked)
        .await
        .expect_err("unknown");
    assert_eq!(error.code(), "launch_config.not_found");

    core.games().delete(game.id).await.expect("delete game");
    drain(&mut rx);
    let error = configs(&core)
        .relocate(game.launch_configs[0].id, &picked)
        .await
        .expect_err("deleted game");
    assert_eq!(error.code(), "launch_config.not_found");
    assert_eq!(drain(&mut rx), Vec::new());
}

#[tokio::test]
async fn a_file_that_another_config_starts_is_a_conflict() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let first = game_in(&core, &dir, "first", "Game.exe").await;
    let second = game_in(&core, &dir, "second", "Game.exe").await;
    let mut rx = core.events().subscribe();

    // Another game starts it.
    let error = configs(&core)
        .relocate(second.launch_configs[0].id, &first.launch_configs[0].target)
        .await
        .expect_err("conflict");
    assert_eq!(error.code(), "game.conflict");
    assert_eq!(id_of(&error), Some(first.id.to_string()));

    // So does another config of the same game, and the path need not be written the same way.
    let other = configs(&core)
        .create(second.id, new_executable("Other", &absolute("Other.exe")))
        .await
        .expect("create");
    drain(&mut rx);
    let dotted = format!("{}/./Game.exe", folder_of(&second.launch_configs[0].target));
    let error = configs(&core)
        .relocate(other.id, &dotted)
        .await
        .expect_err("conflict");
    assert_eq!(error.code(), "game.conflict");
    assert_eq!(id_of(&error), Some(second.id.to_string()));

    assert_eq!(drain(&mut rx), Vec::new());
    assert_eq!(
        core.games()
            .get(second.id)
            .await
            .expect("get")
            .launch_configs[1]
            .target,
        absolute("Other.exe"),
        "the failed change left the config as it was"
    );

    // A deleted game does not hold its file.
    core.games().delete(first.id).await.expect("delete");
    configs(&core)
        .relocate(second.launch_configs[0].id, &first.launch_configs[0].target)
        .await
        .expect("the file is free");
}

#[tokio::test]
async fn a_stored_target_that_fails_the_text_checks_can_be_replaced() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "game", "Game.exe").await;
    let config = game.launch_configs[0].id;
    set_target(&core, config, r"\\server\share\Game.exe").await;
    let picked = exe_in(&dir, "new", "Game.exe");

    let relocated = configs(&core)
        .relocate(config, &picked)
        .await
        .expect("relocate");
    assert_eq!(relocated.config.target, picked);
    // The old target is no path that the matchers could hold, so nothing is offered from it.
    assert_eq!(relocated.suggestions, []);
}

// Symbolic links (Linux)

#[cfg(target_os = "linux")]
#[tokio::test]
async fn matchers_hold_resolved_paths_and_so_do_the_suggestions() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let base = std::fs::canonicalize(dir.path()).expect("canonicalize");
    for side in ["old", "new"] {
        std::fs::create_dir(base.join(format!("real_{side}"))).expect("mkdir");
        std::os::unix::fs::symlink(
            base.join(format!("real_{side}")),
            base.join(format!("link_{side}")),
        )
        .expect("symlink");
    }
    let game = core
        .games()
        .create_from_path(&exe_in(&dir, "link_old/sub", "Game.exe"))
        .await
        .expect("create");
    let folder = matcher_of(&game, MatcherKind::ExeFolder).clone();
    let old_real = path_text(&base.join("real_old/sub"));
    assert_eq!(folder.value, old_real, "the matcher has the link resolved");

    // The game is gone with its folder. The link above the folder still points at the parent, and
    // the suggestion finds the matcher that has the resolved path.
    std::fs::remove_dir_all(base.join("real_old/sub")).expect("delete the game");
    let picked = exe_in(&dir, "link_new/sub", "Game.exe");

    let relocated = configs(&core)
        .relocate(game.launch_configs[0].id, &picked)
        .await
        .expect("relocate");
    assert_eq!(relocated.config.target, picked, "kept as picked");
    assert_eq!(
        relocated.suggestions,
        [suggestion(
            &folder,
            old_real,
            path_text(&base.join("real_new/sub"))
        )]
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_picker_does_not_follow_a_link_into_a_missing_folder() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_in(&core, &dir, "game", "Game.exe").await;
    let config = game.launch_configs[0].id;
    // A dangling link in the chain is no folder: the walk goes on above it.
    std::os::unix::fs::symlink(dir.path().join("nowhere"), dir.path().join("dangling"))
        .expect("symlink");
    let target = dir.path().join("dangling/Game.exe");
    set_target(&core, config, &path_text(&target)).await;

    let start = configs(&core)
        .nearest_existing_folder(config)
        .await
        .expect("nearest");
    assert_eq!(start, Some(dir.path().to_path_buf()));
}
