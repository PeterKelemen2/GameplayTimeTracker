//! Tests of `Games`: create from a path, list, get, update, delete and `active_matchers`.

use super::*;

fn rename(name: &str) -> GamePatch {
    GamePatch {
        name: Some(name.to_owned()),
    }
}

#[tokio::test]
async fn create_from_path_builds_the_game_its_default_config_and_its_matchers() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = exe(&dir, "Hollow Knight.exe");
    let mut rx = core.events().subscribe();

    let game = core.games().create_from_path(&path).await.expect("create");

    assert_eq!(game.name, "Hollow Knight");
    assert_eq!(game.total_seconds, 0);
    assert_eq!(game.last_played_at, None);
    assert_eq!(game.launch_configs.len(), 1);
    let config = &game.launch_configs[0];
    assert_eq!(config.game_id, game.id);
    assert_eq!(config.name, "Default");
    assert_eq!(config.kind, LaunchKind::Executable);
    assert_eq!(config.target, path);
    assert_eq!(config.launch_arguments, None);
    assert_eq!(
        config.working_directory.as_deref(),
        dir.path().to_str(),
        "the working directory is the file's folder"
    );
    assert!(config.is_default);
    assert_eq!(game.matchers.len(), 2);
    let matcher = &game.matchers[0];
    assert_eq!(matcher.game_id, game.id);
    assert_eq!(matcher.kind, MatcherKind::ExeName);
    assert_eq!(matcher.value, "Hollow Knight.exe", "the extension is kept");
    let folder = &game.matchers[1];
    assert_eq!(folder.kind, MatcherKind::ExeFolder, "ADR 0015");
    assert_eq!(Some(folder.value.as_str()), real_dir(&dir).as_deref());
    assert_eq!(game.no_folder_reason, None);
    assert_eq!(drain(&mut rx), changed(&[game.id]));

    // What was returned is what is stored.
    assert_eq!(core.games().get(game.id).await.expect("get"), game);

    // The game belongs to the local user, and the row has its timestamps.
    let (added_by, created_at, updated_at): (crate::ids::LocalUserId, i64, Option<i64>) =
        sqlx::query_as("SELECT added_by_id, created_at, updated_at FROM game WHERE id = ?1")
            .bind(game.id)
            .fetch_one(core.pool())
            .await
            .expect("row");
    assert_eq!(added_by, core.local_user_id());
    assert_eq!(created_at, game.created_at);
    assert_eq!(updated_at, Some(created_at));
    assert!(created_at > 0);
}

#[tokio::test]
async fn the_name_is_the_trimmed_file_stem() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    // Only the last extension goes; spaces around the stem go too.
    let game = core
        .games()
        .create_from_path(&exe(&dir, "Game.v2.exe"))
        .await
        .expect("create");
    assert_eq!(game.name, "Game.v2");
    let game = core
        .games()
        .create_from_path(&exe(&dir, "Padded  .exe"))
        .await
        .expect("create");
    assert_eq!(game.name, "Padded");
    assert_eq!(game.matchers[0].value, "Padded  .exe");
}

#[tokio::test]
async fn a_file_name_that_cannot_match_its_process_is_refused() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    // Surrounding spaces would be trimmed from the matcher, which then never matches.
    let error = core
        .games()
        .create_from_path(&exe(&dir, " Lead.exe"))
        .await
        .expect_err("a leading space");
    assert_eq!(error.code(), "validation.invalid");
    assert_eq!(field_of(&error).as_deref(), Some("path"));
    // Linux allows a backslash in a file name; a matcher cannot have one.
    #[cfg(unix)]
    {
        let error = core
            .games()
            .create_from_path(&exe(&dir, r"back\slash.exe"))
            .await
            .expect_err("a backslash");
        assert_eq!(field_of(&error).as_deref(), Some("path"));
    }
    assert_eq!(count(&core, "game").await, 0);
}

#[tokio::test]
async fn a_long_file_name_gives_a_name_of_200_characters() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = core
        .games()
        .create_from_path(&exe(&dir, &format!("{}.exe", "x".repeat(240))))
        .await
        .expect("create");
    assert_eq!(game.name, "x".repeat(200));
    assert_eq!(game.matchers[0].value.len(), 244);
}

#[tokio::test]
async fn create_from_path_refuses_paths_that_are_no_game_file() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let folder = dir.path().join("folder.exe");
    std::fs::create_dir(&folder).expect("mkdir");
    let missing = path_text(&dir.path().join("missing.exe"));
    let folder = path_text(&folder);
    let dir_path = path_text(dir.path());
    let mut rx = core.events().subscribe();

    for (path, why) in [
        ("", "empty"),
        ("game.exe", "relative"),
        ("./game.exe", "relative with a dot"),
        (missing.as_str(), "missing"),
        (dir_path.as_str(), "a folder"),
        (folder.as_str(), "a folder with an .exe name"),
        ("/etc/passwd\0.exe", "a NUL character"),
    ] {
        let error = core.games().create_from_path(path).await.expect_err(why);
        assert_eq!(error.code(), "validation.invalid", "{why}");
        assert_eq!(field_of(&error).as_deref(), Some("path"), "{why}");
    }
    // A file below a file is "does not exist", not an internal error.
    let file = exe(&dir, "a.exe");
    let error = core
        .games()
        .create_from_path(&format!("{file}/b.exe"))
        .await
        .expect_err("below a file");
    assert_eq!(error.code(), "validation.invalid");

    assert!(core.games().list().await.expect("list").is_empty());
    assert_eq!(count(&core, "game").await, 0);
    assert_eq!(drain(&mut rx), Vec::new());
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_to_a_file_is_followed_and_a_link_to_a_folder_is_refused() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let real = exe(&dir, "real.exe");
    let file_link = dir.path().join("link-to-file.exe");
    std::os::unix::fs::symlink(&real, &file_link).expect("symlink");
    let folder = dir.path().join("games");
    std::fs::create_dir(&folder).expect("mkdir");
    let folder_link = dir.path().join("link-to-folder.exe");
    std::os::unix::fs::symlink(&folder, &folder_link).expect("symlink");
    let dangling = dir.path().join("dangling.exe");
    std::os::unix::fs::symlink(dir.path().join("gone"), &dangling).expect("symlink");

    let game = core
        .games()
        .create_from_path(&path_text(&file_link))
        .await
        .expect("a link to a file");
    // The link is stored as given, not resolved.
    assert_eq!(game.launch_configs[0].target, path_text(&file_link));
    assert_eq!(game.matchers[0].value, "link-to-file.exe");

    for link in [&folder_link, &dangling] {
        let error = core
            .games()
            .create_from_path(&path_text(link))
            .await
            .expect_err("refused");
        assert_eq!(error.code(), "validation.invalid", "{link:?}");
        assert_eq!(field_of(&error).as_deref(), Some("path"));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn on_linux_a_file_needs_an_execute_bit_or_the_exe_extension() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");

    for name in ["readme.txt", "game", "game.exe.bak", "game.lnk"] {
        let error = core
            .games()
            .create_from_path(&plain_file(&dir, name))
            .await
            .expect_err(name);
        assert_eq!(error.code(), "validation.invalid", "{name}");
        assert_eq!(field_of(&error).as_deref(), Some("path"), "{name}");
    }
    assert!(core.games().list().await.expect("list").is_empty());

    // A Wine or Proton game has no execute bit; any case of ".exe" passes.
    for name in ["wine.exe", "Proton.EXE", "Mixed.Exe"] {
        core.games()
            .create_from_path(&plain_file(&dir, name))
            .await
            .expect(name);
    }
    // A native game has an execute bit and any name.
    let native = core
        .games()
        .create_from_path(&exe(&dir, "Game.x86_64"))
        .await
        .expect("native");
    assert_eq!(native.name, "Game");
    assert_eq!(native.matchers[0].value, "Game.x86_64");
    let script = core
        .games()
        .create_from_path(&exe(&dir, "start"))
        .await
        .expect("no extension");
    assert_eq!(script.name, "start");
}

#[tokio::test]
async fn a_second_game_with_the_same_target_is_a_conflict() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = exe(&dir, "Game.exe");
    let first = core.games().create_from_path(&path).await.expect("first");
    let mut rx = core.events().subscribe();

    let error = core
        .games()
        .create_from_path(&path)
        .await
        .expect_err("duplicate");
    assert_eq!(error.code(), "game.conflict");
    assert_eq!(id_of(&error), Some(first.id.to_string()));
    assert!(error.to_string().contains("Game"), "{error}");
    assert_eq!(count(&core, "game").await, 1);
    assert_eq!(drain(&mut rx), Vec::new());

    // A different file in the same folder is a different game.
    core.games()
        .create_from_path(&exe(&dir, "Other.exe"))
        .await
        .expect("other file");

    // A soft-deleted game does not block its file.
    core.games().delete(first.id).await.expect("delete");
    let again = core.games().create_from_path(&path).await.expect("again");
    assert_ne!(again.id, first.id);
}

#[tokio::test]
async fn only_executable_configs_count_for_the_duplicate_check() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let other = add_game(&core, &dir, "Other").await;
    let path = exe(&dir, "x.exe");
    // The service would refuse a `uri` config with a path as its target, so the row is written
    // directly.
    let mut conn = core.pool().acquire().await.expect("connection");
    launch_configs::insert(
        &mut conn,
        other.id,
        &new_uri("Odd", &path),
        false,
        launch_configs::Confirmed::No,
    )
    .await
    .expect("insert");
    drop(conn);
    core.games().create_from_path(&path).await.expect("create");
}

#[tokio::test]
async fn a_failed_create_leaves_nothing_behind() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = exe(&dir, "Game.exe");
    // The last of the three inserts fails, after the first two succeeded.
    sqlx::query(
        "CREATE TRIGGER no_matchers BEFORE INSERT ON game_processes
         BEGIN SELECT RAISE(ABORT, 'matchers are off'); END",
    )
    .execute(core.pool())
    .await
    .expect("trigger");
    let mut rx = core.events().subscribe();

    let error = core
        .games()
        .create_from_path(&path)
        .await
        .expect_err("fails");
    assert_eq!(error.code(), "internal.database");
    assert_eq!(count(&core, "game").await, 0);
    assert_eq!(count(&core, "game_launch_config").await, 0);
    assert_eq!(count(&core, "game_processes").await, 0);
    assert_eq!(drain(&mut rx), Vec::new());

    // The write lock was released: the next write works.
    sqlx::query("DROP TRIGGER no_matchers")
        .execute(core.pool())
        .await
        .expect("drop");
    core.games().create_from_path(&path).await.expect("create");
}

#[tokio::test]
async fn list_sorts_by_name_without_regard_to_case() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    for name in ["banana", "Cherry", "apple", "Apricot", "Äpfel", "zebra"] {
        add_game(&core, &dir, name).await;
    }
    let names: Vec<String> = core
        .games()
        .list()
        .await
        .expect("list")
        .into_iter()
        .map(|game| game.name)
        .collect();
    assert_eq!(
        names,
        ["apple", "Apricot", "banana", "Cherry", "zebra", "Äpfel"]
    );
}

#[tokio::test]
async fn list_has_totals_and_the_last_played_time() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let played = add_game(&core, &dir, "Played").await;
    let running = add_game(&core, &dir, "Running").await;
    let never = add_game(&core, &dir, "Never").await;
    let imported = add_game(&core, &dir, "Imported").await;

    // Two ended sessions, written so that the later one is first: 60 s and 90.5 s. The total
    // truncates the sum (150.5 s) once. The latest end wins, not the latest write.
    play(&core, played.id, 100_000, 190_500).await;
    play(&core, played.id, 0, 60_000).await;
    // A running session counts for nothing yet.
    core.sessions()
        .start_tracked(crate::ids::SessionId::generate(), running.id, 5_000, 5_000)
        .await
        .expect("running");
    // Imported playtime counts in the total only (ADR 0009), and the game was never played.
    sqlx::query("UPDATE game SET imported_seconds = 3600 WHERE id = ?1")
        .bind(imported.id)
        .execute(core.pool())
        .await
        .expect("imported");

    let list = core.games().list().await.expect("list");
    let by_name = |name: &str| list.iter().find(|g| g.name == name).expect(name).clone();

    let played_row = by_name("Played");
    assert_eq!(played_row.id, played.id);
    assert_eq!(played_row.total_seconds, 150);
    assert_eq!(played_row.last_played_at, Some(190_500));
    assert_eq!(played_row.created_at, played.created_at);
    assert_eq!(by_name("Running").total_seconds, 0);
    assert_eq!(by_name("Running").last_played_at, None);
    assert_eq!(by_name("Never").total_seconds, 0);
    assert_eq!(by_name("Never").last_played_at, None);
    assert_eq!(by_name("Imported").total_seconds, 3600);
    assert_eq!(by_name("Imported").last_played_at, None);
    assert_eq!(never.total_seconds, 0);

    // The detail view shows the same numbers.
    let detail = core.games().get(played.id).await.expect("get");
    assert_eq!(detail.total_seconds, 150);
    assert_eq!(detail.last_played_at, Some(190_500));
    assert_eq!(
        core.games()
            .get(imported.id)
            .await
            .expect("get")
            .total_seconds,
        3600
    );
}

#[tokio::test]
async fn list_hides_deleted_games() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let keep = add_game(&core, &dir, "Keep").await;
    let drop = add_game(&core, &dir, "Drop").await;
    core.games().delete(drop.id).await.expect("delete");
    let list = core.games().list().await.expect("list");
    assert_eq!(list.iter().map(|g| g.id).collect::<Vec<_>>(), [keep.id]);
}

#[tokio::test]
async fn get_returns_configs_and_matchers_and_refuses_missing_and_deleted_games() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game_name_only(&core, &dir, "Game").await;
    let config = core
        .games()
        .launch_configs()
        .create(game.id, new_uri("Steam", "steam://rungameid/1"))
        .await
        .expect("config");
    let matcher = core
        .games()
        .matchers()
        .create(game.id, new_matcher(MatcherKind::CmdlineContains, "-game"))
        .await
        .expect("matcher");

    let detail = core.games().get(game.id).await.expect("get");
    assert_eq!(detail.launch_configs.len(), 2);
    assert_eq!(detail.launch_configs[0], game.launch_configs[0]);
    assert_eq!(detail.launch_configs[1], config);
    assert_eq!(detail.matchers, [game.matchers[0].clone(), matcher]);

    let error = core
        .games()
        .get(GameId::generate())
        .await
        .expect_err("missing");
    assert_eq!(error.code(), "game.not_found");
    core.games().delete(game.id).await.expect("delete");
    let error = core.games().get(game.id).await.expect_err("deleted");
    assert_eq!(error.code(), "game.not_found");
    assert_eq!(id_of(&error), Some(game.id.to_string()));
}

#[tokio::test]
async fn rename_trims_the_name_and_sets_updated_at() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Old").await;
    sqlx::query("UPDATE game SET updated_at = 1 WHERE id = ?1")
        .bind(game.id)
        .execute(core.pool())
        .await
        .expect("reset");

    let updated = core
        .games()
        .update(game.id, rename("  New name  "))
        .await
        .expect("rename");
    assert_eq!(updated.name, "New name");
    assert_eq!(updated.launch_configs, game.launch_configs);
    assert_eq!(updated.matchers, game.matchers);
    assert_eq!(
        core.games().get(game.id).await.expect("get").name,
        "New name"
    );
    let updated_at: Option<i64> = sqlx::query_scalar("SELECT updated_at FROM game WHERE id = ?1")
        .bind(game.id)
        .fetch_one(core.pool())
        .await
        .expect("row");
    assert!(updated_at > Some(1), "{updated_at:?}");
    // The file name and the matcher are not tied to the name.
    assert_eq!(updated.matchers[0].value, "Old.exe");
}

#[tokio::test]
async fn rename_checks_the_name() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Game").await;

    for (name, why) in [
        (String::new(), "empty"),
        ("   ".to_owned(), "blank"),
        ("x".repeat(201), "201 characters"),
        ("a\nb".to_owned(), "a control character"),
    ] {
        let error = core
            .games()
            .update(game.id, rename(&name))
            .await
            .expect_err(why);
        assert_eq!(error.code(), "validation.invalid", "{why}");
        assert_eq!(field_of(&error).as_deref(), Some("name"), "{why}");
    }
    assert_eq!(core.games().get(game.id).await.expect("get").name, "Game");

    // The limits are inclusive, and count characters.
    let longest = core
        .games()
        .update(game.id, rename(&"é".repeat(200)))
        .await
        .expect("200 characters");
    assert_eq!(longest.name.chars().count(), 200);
    let shortest = core
        .games()
        .update(game.id, rename(" x "))
        .await
        .expect("1 character");
    assert_eq!(shortest.name, "x");
}

#[tokio::test]
async fn rename_refuses_missing_and_deleted_games_and_an_empty_patch_changes_nothing() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Game").await;
    let mut rx = core.events().subscribe();

    let unchanged = core
        .games()
        .update(game.id, GamePatch::default())
        .await
        .expect("empty patch");
    assert_eq!(unchanged, game);
    assert_eq!(drain(&mut rx), Vec::new());

    let error = core
        .games()
        .update(GameId::generate(), rename("X"))
        .await
        .expect_err("missing");
    assert_eq!(error.code(), "game.not_found");
    let error = core
        .games()
        .update(GameId::generate(), GamePatch::default())
        .await
        .expect_err("missing, empty patch");
    assert_eq!(error.code(), "game.not_found");

    core.games().delete(game.id).await.expect("delete");
    let error = core
        .games()
        .update(game.id, rename("X"))
        .await
        .expect_err("deleted");
    assert_eq!(error.code(), "game.not_found");
}

#[tokio::test]
async fn delete_hides_the_game_and_keeps_its_sessions() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Game").await;
    let other = add_game(&core, &dir, "Other").await;
    play(&core, game.id, 0, 120_000).await;
    play(&core, other.id, 0, 30_000).await;
    let sessions_before = count(&core, "game_session").await;
    assert_eq!(sessions_before, 2);

    core.games().delete(game.id).await.expect("delete");

    // Hidden from every read.
    assert_eq!(
        core.games().get(game.id).await.expect_err("hidden").code(),
        "game.not_found"
    );
    let list = core.games().list().await.expect("list");
    assert_eq!(list.iter().map(|g| g.id).collect::<Vec<_>>(), [other.id]);
    // The sessions and the total stay.
    assert_eq!(count(&core, "game_session").await, sessions_before);
    let (is_deleted, total): (bool, i64) = sqlx::query_as(
        "SELECT g.is_deleted, t.total_seconds
         FROM game AS g JOIN game_totals AS t ON t.game_id = g.id WHERE g.id = ?1",
    )
    .bind(game.id)
    .fetch_one(core.pool())
    .await
    .expect("row");
    assert!(is_deleted);
    assert_eq!(total, 120);
    // The tracker no longer sees it, and a new session cannot start for it.
    assert_eq!(
        core.sessions()
            .start_tracked(crate::ids::SessionId::generate(), game.id, 200_000, 200_000)
            .await
            .expect_err("deleted")
            .code(),
        "game.not_found"
    );

    // Deleting again, or deleting what does not exist, is not found.
    let error = core.games().delete(game.id).await.expect_err("twice");
    assert_eq!(error.code(), "game.not_found");
    let error = core
        .games()
        .delete(GameId::generate())
        .await
        .expect_err("missing");
    assert_eq!(error.code(), "game.not_found");
}

#[tokio::test]
async fn active_matchers_skip_deleted_games() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let a = add_game_name_only(&core, &dir, "A").await;
    let b = add_game_name_only(&core, &dir, "B").await;
    let c = add_game_name_only(&core, &dir, "C").await;
    let matchers = core.games().matchers();
    matchers
        .create(a.id, new_matcher(MatcherKind::ExePath, &absolute("a.exe")))
        .await
        .expect("path");
    matchers
        .create(a.id, new_matcher(MatcherKind::CmdlineContains, "--play"))
        .await
        .expect("cmdline");
    // A game with no matcher has no entry.
    matchers.delete(c.matchers[0].id).await.expect("delete");
    core.games().delete(b.id).await.expect("delete game");

    let mut active = core.games().active_matchers().await.expect("active");
    active.sort_by(|x, y| x.2.cmp(&y.2));
    let mut expected = vec![
        (a.id, MatcherKind::ExeName, "A.exe".to_owned()),
        (a.id, MatcherKind::ExePath, absolute("a.exe")),
        (a.id, MatcherKind::CmdlineContains, "--play".to_owned()),
    ];
    expected.sort_by(|x, y| x.2.cmp(&y.2));
    assert_eq!(active, expected);
}

#[tokio::test]
async fn a_path_that_is_the_same_as_text_is_the_same_target() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(dir.path().join("sub")).expect("mkdir");
    let path = exe(&dir, "Game.exe");
    let first = core.games().create_from_path(&path).await.expect("first");
    let base = path_text(dir.path());
    let sep = std::path::MAIN_SEPARATOR;
    for same in [
        format!("{base}{sep}.{sep}Game.exe"),
        format!("{base}{sep}{sep}Game.exe"),
        format!("{base}{sep}sub{sep}..{sep}Game.exe"),
    ] {
        let error = core.games().create_from_path(&same).await.expect_err(&same);
        assert_eq!(error.code(), "game.conflict", "{same}");
        assert_eq!(id_of(&error), Some(first.id.to_string()), "{same}");
    }
    // The key is stored with the config, and follows a change of its target.
    let key: Option<String> =
        sqlx::query_scalar("SELECT target_key FROM game_launch_config WHERE game_id = ?1")
            .bind(first.id)
            .fetch_one(core.pool())
            .await
            .expect("key");
    assert_eq!(key, Some(validate::target_key(&path)));
    let other = exe(&dir, "Other.exe");
    core.games()
        .launch_configs()
        .update(
            first.launch_configs[0].id,
            LaunchConfigPatch {
                target: Some(other.clone()),
                ..LaunchConfigPatch::default()
            },
        )
        .await
        .expect("retarget");
    core.games()
        .create_from_path(&path)
        .await
        .expect("the old target is free");
    let error = core
        .games()
        .create_from_path(&other)
        .await
        .expect_err("the new target is taken");
    assert_eq!(error.code(), "game.conflict");
}

#[tokio::test]
async fn configs_written_before_the_target_key_get_one_when_the_core_opens() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("gtt.db");
    let path = exe(&dir, "Game.exe");
    let core = Core::open(crate::CoreConfig::new(&db)).await.expect("open");
    let first = core.games().create_from_path(&path).await.expect("create");
    sqlx::query("UPDATE game_launch_config SET target_key = NULL")
        .execute(core.pool())
        .await
        .expect("clear keys");
    core.shutdown().await;

    let core = Core::open(crate::CoreConfig::new(&db))
        .await
        .expect("reopen");
    let error = core
        .games()
        .create_from_path(&path)
        .await
        .expect_err("duplicate");
    assert_eq!(id_of(&error), Some(first.id.to_string()));
    core.shutdown().await;
}

#[tokio::test]
async fn the_app_cannot_add_its_own_executable() {
    let core = core().await;
    let own = std::env::current_exe().expect("current_exe");
    let mut paths = vec![path_text(&own)];
    if cfg!(target_os = "linux") {
        paths.push("/proc/self/exe".to_owned());
    }
    for path in paths {
        let error = core.games().create_from_path(&path).await.expect_err(&path);
        assert_eq!(error.code(), "validation.invalid", "{path}");
        assert_eq!(field_of(&error).as_deref(), Some("path"));
    }
    assert_eq!(count(&core, "game").await, 0);
}

#[tokio::test]
async fn a_file_name_with_hidden_characters_is_refused() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    for name in [
        "Safe\u{202e}gnp.exe",
        "Ga\u{200b}me.exe",
        "\u{feff}Game.exe",
    ] {
        let path = exe(&dir, name);
        let error = core.games().create_from_path(&path).await.expect_err(name);
        assert_eq!(error.code(), "validation.invalid", "{name:?}");
        assert_eq!(field_of(&error).as_deref(), Some("path"));
    }
}

#[tokio::test]
async fn file_errors_that_the_path_causes_are_validation_errors() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let base = path_text(dir.path());
    let sep = std::path::MAIN_SEPARATOR;
    // Only the Unix cases below add to the list.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut paths = vec![
        // A name longer than any file system allows.
        format!("{base}{sep}{}.exe", "a".repeat(300)),
        // A path longer than PATH_MAX.
        format!("{sep}{}.exe", "a".repeat(5000)),
    ];
    #[cfg(unix)]
    {
        let looped = dir.path().join("loop");
        std::os::unix::fs::symlink(&looped, &looped).expect("symlink");
        paths.push(format!("{}.exe", path_text(&looped)));
        paths.push(format!("{}{sep}x.exe", path_text(&looped)));
    }
    for path in &paths {
        let error = core
            .games()
            .create_from_path(path)
            .await
            .expect_err("bad path");
        assert_eq!(
            error.code(),
            "validation.invalid",
            "{:?}",
            &path[..path.len().min(80)]
        );
    }
}

/// UNC and device paths are refused as text, before the file system sees them. The host does
/// not exist: a lookup would take seconds, the refusal takes none.
#[cfg(windows)]
#[tokio::test]
async fn unc_and_device_paths_are_refused_without_touching_them() {
    let core = core().await;
    for path in [
        r"\\gtt-test-host.invalid\share\game.exe",
        "//gtt-test-host.invalid/share/game.exe",
        r"\\?\UNC\gtt-test-host.invalid\share\game.exe",
        r"\\.\C:\game.exe",
        r"C:\Windows\notepad.exe:stream",
        r"C:Windows\notepad.exe",
    ] {
        let started = std::time::Instant::now();
        let error = core.games().create_from_path(path).await.expect_err(path);
        assert_eq!(error.code(), "validation.invalid", "{path}");
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "{path}"
        );
    }
}

/// The temp dir with every symbolic link resolved, as the folder matcher stores it on Linux.
fn real_dir(dir: &tempfile::TempDir) -> Option<String> {
    let path = if cfg!(target_os = "linux") {
        std::fs::canonicalize(dir.path()).expect("canonicalize")
    } else {
        dir.path().to_path_buf()
    };
    path.to_str().map(str::to_owned)
}

#[tokio::test]
async fn a_second_game_in_the_same_folder_matches_on_its_path_instead() {
    // ADR 0016: the first game's folder matcher would take the second game's process, but an
    // exe_path match is more specific and wins.
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let first = add_game(&core, &dir, "Game").await;
    let second = add_game(&core, &dir, "GameMultiplayer").await;

    let kinds = |g: &GameDetail| g.matchers.iter().map(|m| m.kind).collect::<Vec<_>>();
    assert_eq!(
        kinds(&first),
        [MatcherKind::ExeName, MatcherKind::ExeFolder]
    );
    assert_eq!(kinds(&second), [MatcherKind::ExeName, MatcherKind::ExePath]);
    let path = second.launch_configs[0].target.clone();
    let real = if cfg!(target_os = "linux") {
        std::fs::canonicalize(&path).expect("canonicalize")
    } else {
        std::path::PathBuf::from(&path)
    };
    assert_eq!(Some(second.matchers[1].value.as_str()), real.to_str());
    assert_eq!(second.no_folder_reason, Some(NoFolderReason::SharedFolder));
    assert_eq!(first.no_folder_reason, None);

    // Once the first game is gone, the folder is free again for a new game.
    core.games().delete(first.id).await.expect("delete");
    let third = add_game(&core, &dir, "GameTools").await;
    assert_eq!(
        kinds(&third),
        [MatcherKind::ExeName, MatcherKind::ExeFolder]
    );
}

#[tokio::test]
async fn the_reason_is_none_when_the_user_removed_a_folder_matcher_that_could_be() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Game").await;
    core.games()
        .matchers()
        .delete(game.matchers[1].id)
        .await
        .expect("delete the folder matcher");
    let detail = core.games().get(game.id).await.expect("get");
    assert_eq!(detail.matchers.len(), 1);
    assert_eq!(detail.no_folder_reason, None);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_folder_matcher_has_symbolic_links_resolved() {
    // /proc/<pid>/exe and the tracker's Wine paths are resolved, so the folder must be too.
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let real = dir.path().join("real");
    std::fs::create_dir(&real).expect("mkdir");
    std::os::unix::fs::symlink(&real, dir.path().join("link")).expect("symlink");
    let target = real.join("Game.exe");
    std::fs::write(&target, b"MZ").expect("write");
    let picked = dir.path().join("link/Game.exe");
    let game = core
        .games()
        .create_from_path(picked.to_str().expect("utf-8"))
        .await
        .expect("create");
    assert_eq!(
        game.launch_configs[0].target,
        picked.to_str().expect("utf-8"),
        "kept as given"
    );
    let folder = std::fs::canonicalize(&real).expect("canonicalize");
    assert_eq!(Some(game.matchers[1].value.as_str()), folder.to_str());
}
