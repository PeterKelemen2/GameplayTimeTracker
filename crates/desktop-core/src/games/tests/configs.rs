//! Tests of `LaunchConfigs`: defaults, validation and updates.

use super::*;

fn patch() -> LaunchConfigPatch {
    LaunchConfigPatch::default()
}

/// The default flags of a game's configs, in list order, with their names.
async fn defaults(core: &Core, game: GameId) -> Vec<(String, bool)> {
    core.games()
        .launch_configs()
        .list(game)
        .await
        .expect("list")
        .into_iter()
        .map(|config| (config.name, config.is_default))
        .collect()
}

/// Creates a game with no launch config at all.
async fn game_without_configs(core: &Core, dir: &TempDir) -> GameDetail {
    let game = add_game(core, dir, "Bare").await;
    core.games()
        .launch_configs()
        .delete(game.launch_configs[0].id)
        .await
        .expect("delete the default");
    core.games().get(game.id).await.expect("get")
}

#[tokio::test]
async fn the_first_config_is_the_default_and_later_ones_are_not() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = game_without_configs(&core, &dir).await;
    let configs = core.games().launch_configs();
    assert!(game.launch_configs.is_empty());
    assert!(configs.list(game.id).await.expect("list").is_empty());

    let first = configs
        .create(game.id, new_executable("First", &absolute("first.exe")))
        .await
        .expect("first");
    let second = configs
        .create(game.id, new_uri("Second", "steam://rungameid/2"))
        .await
        .expect("second");
    assert!(first.is_default);
    assert!(!second.is_default);
    assert_eq!(first.game_id, game.id);
    assert_eq!(second.kind, LaunchKind::Uri);
    assert_eq!(
        defaults(&core, game.id).await,
        [("First".to_owned(), true), ("Second".to_owned(), false)]
    );
}

#[tokio::test]
async fn set_default_moves_the_default_and_lists_it_first() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Game").await;
    let other = add_game(&core, &dir, "Other").await;
    let configs = core.games().launch_configs();
    let b = configs
        .create(game.id, new_uri("B", "steam://rungameid/2"))
        .await
        .expect("b");
    let c = configs
        .create(game.id, new_uri("C", "steam://rungameid/3"))
        .await
        .expect("c");
    assert_eq!(
        defaults(&core, game.id).await,
        [
            ("Default".to_owned(), true),
            ("B".to_owned(), false),
            ("C".to_owned(), false)
        ]
    );

    let mut rx = core.events().subscribe();
    let now_default = configs.set_default(c.id).await.expect("set default");
    assert!(now_default.is_default);
    assert_eq!(now_default.id, c.id);
    assert_eq!(drain(&mut rx), changed(&[game.id]));
    // Exactly one default, listed first; the others keep their order.
    assert_eq!(
        defaults(&core, game.id).await,
        [
            ("C".to_owned(), true),
            ("Default".to_owned(), false),
            ("B".to_owned(), false)
        ]
    );

    configs.set_default(b.id).await.expect("set default");
    let flags: Vec<bool> = defaults(&core, game.id)
        .await
        .into_iter()
        .map(|(_, d)| d)
        .collect();
    assert_eq!(flags.iter().filter(|d| **d).count(), 1);
    // Another game keeps its own default.
    assert_eq!(
        defaults(&core, other.id).await,
        [("Default".to_owned(), true)]
    );
}

#[tokio::test]
async fn setting_the_default_again_changes_nothing() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Game").await;
    let default = game.launch_configs[0].clone();
    let mut rx = core.events().subscribe();
    let same = core
        .games()
        .launch_configs()
        .set_default(default.id)
        .await
        .expect("set default");
    assert_eq!(same, default);
    assert_eq!(drain(&mut rx), Vec::new());
}

#[tokio::test]
async fn deleting_the_default_promotes_the_oldest_remaining_config() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Game").await;
    let configs = core.games().launch_configs();
    let a = game.launch_configs[0].clone();
    let b = configs
        .create(game.id, new_uri("B", "steam://rungameid/2"))
        .await
        .expect("b");
    let c = configs
        .create(game.id, new_uri("C", "steam://rungameid/3"))
        .await
        .expect("c");
    let d = configs
        .create(game.id, new_uri("D", "steam://rungameid/4"))
        .await
        .expect("d");

    // Deleting a config that is not the default keeps the default.
    configs.delete(b.id).await.expect("delete b");
    assert_eq!(
        defaults(&core, game.id).await,
        [
            ("Default".to_owned(), true),
            ("C".to_owned(), false),
            ("D".to_owned(), false)
        ]
    );

    // The default is the newest config; deleting it promotes the oldest, not the next one.
    configs.set_default(d.id).await.expect("set default");
    let mut rx = core.events().subscribe();
    configs.delete(d.id).await.expect("delete d");
    assert_eq!(drain(&mut rx), changed(&[game.id]));
    assert_eq!(
        defaults(&core, game.id).await,
        [("Default".to_owned(), true), ("C".to_owned(), false)]
    );

    configs.delete(a.id).await.expect("delete a");
    assert_eq!(defaults(&core, game.id).await, [("C".to_owned(), true)]);
    configs.delete(c.id).await.expect("delete c");
    assert!(defaults(&core, game.id).await.is_empty());

    // The game has no config now, and the next one is the default again.
    let again = configs
        .create(game.id, new_uri("Again", "steam://rungameid/5"))
        .await
        .expect("again");
    assert!(again.is_default);
}

#[tokio::test]
async fn deleting_a_config_of_one_game_leaves_the_other_games_defaults() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let a = add_game(&core, &dir, "A").await;
    let b = add_game(&core, &dir, "B").await;
    core.games()
        .launch_configs()
        .delete(a.launch_configs[0].id)
        .await
        .expect("delete");
    assert_eq!(defaults(&core, b.id).await, [("Default".to_owned(), true)]);
}

#[tokio::test]
async fn a_config_is_checked_by_kind() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Game").await;
    let configs = core.games().launch_configs();

    // (what to create, which field must be named)
    let refused = [
        (new_executable("", &absolute("a.exe")), "name"),
        (new_executable("   ", &absolute("a.exe")), "name"),
        (new_executable(&"x".repeat(101), &absolute("a.exe")), "name"),
        (new_executable("N\nL", &absolute("a.exe")), "name"),
        (new_executable("Name", ""), "target"),
        (new_executable("Name", "game.exe"), "target"),
        (new_executable("Name", "./game.exe"), "target"),
        (new_executable("Name", "steam://rungameid/1"), "target"),
        (new_uri("Name", ""), "target"),
        (new_uri("Name", "not a uri"), "target"),
        (new_uri("Name", "game"), "target"),
        (new_uri("Name", &absolute("a.exe")), "target"),
        (new_uri("Name", "steam:"), "target"),
        (new_uri("Name", "1steam://x"), "target"),
        (new_uri("Name", "ste_am://x"), "target"),
        (new_uri("Name", "steam://run game"), "target"),
        (new_uri("Name", "javascript:alert(1)"), "target"),
        (new_uri("Name", "JavaScript:alert(1)"), "target"),
        (new_uri("Name", "data:text/html;base64,AAAA"), "target"),
        (new_uri("Name", "vbscript:msgbox"), "target"),
        (new_uri("Name", "file:///etc/passwd"), "target"),
        (new_uri("Name", "FILE:///etc/passwd"), "target"),
        (
            NewLaunchConfig {
                working_directory: Some("relative/dir".into()),
                ..new_executable("Name", &absolute("a.exe"))
            },
            "working_directory",
        ),
        (
            NewLaunchConfig {
                launch_arguments: Some("a\0b".into()),
                ..new_executable("Name", &absolute("a.exe"))
            },
            "launch_arguments",
        ),
    ];
    for (new, field) in refused {
        let error = configs
            .create(game.id, new.clone())
            .await
            .expect_err(&format!("{new:?}"));
        assert_eq!(error.code(), "validation.invalid", "{new:?}");
        assert_eq!(field_of(&error).as_deref(), Some(field), "{new:?}");
    }
    assert_eq!(configs.list(game.id).await.expect("list").len(), 1);

    // These pass: an executable that does not exist, URIs of launchers and of other programs.
    for good in [
        new_executable("Missing", &absolute("not-installed/game.exe")),
        new_executable(&"x".repeat(100), &absolute("a.exe")),
        new_uri("Steam", "steam://rungameid/123"),
        new_uri("Heroic", "heroic://launch/Game"),
        new_uri("Epic", "com.epicgames.launcher://apps/x?action=launch"),
        new_uri("Odd", "my+app.v1-x://anything"),
    ] {
        configs
            .create(game.id, good.clone())
            .await
            .unwrap_or_else(|e| panic!("{good:?}: {e}"));
    }
}

#[tokio::test]
async fn a_config_is_stored_as_typed_except_for_the_name_and_a_uri() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Game").await;
    let configs = core.games().launch_configs();

    let typed = r#"  -windowed  --name "Jane Doe"  %USERPROFILE%  "#;
    let config = configs
        .create(
            game.id,
            NewLaunchConfig {
                name: "  Windowed  ".into(),
                kind: LaunchKind::Executable,
                target: absolute("game.exe"),
                launch_arguments: Some(typed.into()),
                working_directory: Some(absolute("dir")),
            },
        )
        .await
        .expect("create");
    assert_eq!(config.name, "Windowed");
    assert_eq!(config.launch_arguments.as_deref(), Some(typed));
    assert_eq!(config.working_directory, Some(absolute("dir")));
    assert_eq!(configs.list(game.id).await.expect("list")[1], config);

    // Empty values mean "none". A URI is trimmed.
    let bare = configs
        .create(
            game.id,
            NewLaunchConfig {
                launch_arguments: Some(String::new()),
                working_directory: Some("  ".into()),
                ..new_uri("Bare", "  steam://rungameid/1  ")
            },
        )
        .await
        .expect("create");
    assert_eq!(bare.target, "steam://rungameid/1");
    assert_eq!(bare.launch_arguments, None);
    assert_eq!(bare.working_directory, None);
}

#[tokio::test]
async fn update_changes_only_the_fields_of_the_patch() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Game").await;
    let configs = core.games().launch_configs();
    let config = configs
        .create(
            game.id,
            NewLaunchConfig {
                launch_arguments: Some("-a".into()),
                working_directory: Some(absolute("dir")),
                ..new_executable("Old", &absolute("old.exe"))
            },
        )
        .await
        .expect("create");
    sqlx::query("UPDATE game_launch_config SET updated_at = 1 WHERE id = ?1")
        .bind(config.id)
        .execute(core.pool())
        .await
        .expect("reset");

    let renamed = configs
        .update(
            config.id,
            LaunchConfigPatch {
                name: Some(" New ".into()),
                ..patch()
            },
        )
        .await
        .expect("rename");
    assert_eq!(
        renamed,
        LaunchConfig {
            name: "New".into(),
            ..config.clone()
        }
    );
    let updated_at: Option<i64> =
        sqlx::query_scalar("SELECT updated_at FROM game_launch_config WHERE id = ?1")
            .bind(config.id)
            .fetch_one(core.pool())
            .await
            .expect("row");
    assert!(updated_at > Some(1), "{updated_at:?}");

    let all = configs
        .update(
            config.id,
            LaunchConfigPatch {
                name: Some("All".into()),
                kind: Some(LaunchKind::Executable),
                target: Some(absolute("new.exe")),
                launch_arguments: Some("-b -c".into()),
                working_directory: Some(absolute("other")),
            },
        )
        .await
        .expect("update all");
    assert_eq!(all.target, absolute("new.exe"));
    assert_eq!(all.launch_arguments.as_deref(), Some("-b -c"));
    assert_eq!(all.working_directory, Some(absolute("other")));

    // An empty string clears the two optional fields.
    let cleared = configs
        .update(
            config.id,
            LaunchConfigPatch {
                launch_arguments: Some(String::new()),
                working_directory: Some(String::new()),
                ..patch()
            },
        )
        .await
        .expect("clear");
    assert_eq!(cleared.launch_arguments, None);
    assert_eq!(cleared.working_directory, None);
    assert_eq!(cleared.target, absolute("new.exe"));
    assert_eq!(
        configs.list(game.id).await.expect("list")[1],
        cleared,
        "the update is stored"
    );
}

#[tokio::test]
async fn update_checks_the_target_again_when_the_kind_changes() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Game").await;
    let configs = core.games().launch_configs();
    let config = configs
        .create(game.id, new_executable("Config", &absolute("a.exe")))
        .await
        .expect("create");

    // A path is no URI.
    let error = configs
        .update(
            config.id,
            LaunchConfigPatch {
                kind: Some(LaunchKind::Uri),
                ..patch()
            },
        )
        .await
        .expect_err("a path as a URI");
    assert_eq!(error.code(), "validation.invalid");
    assert_eq!(field_of(&error).as_deref(), Some("target"));

    // A new target of the new kind is fine, in the same patch.
    let uri = configs
        .update(
            config.id,
            LaunchConfigPatch {
                kind: Some(LaunchKind::Uri),
                target: Some("steam://rungameid/7".into()),
                ..patch()
            },
        )
        .await
        .expect("to uri");
    assert_eq!(uri.kind, LaunchKind::Uri);
    assert_eq!(uri.target, "steam://rungameid/7");

    // And back: a URI is no path.
    let error = configs
        .update(
            config.id,
            LaunchConfigPatch {
                kind: Some(LaunchKind::Executable),
                ..patch()
            },
        )
        .await
        .expect_err("a URI as a path");
    assert_eq!(field_of(&error).as_deref(), Some("target"));
    // A target of the old kind does not pass either.
    let error = configs
        .update(
            config.id,
            LaunchConfigPatch {
                target: Some(absolute("a.exe")),
                ..patch()
            },
        )
        .await
        .expect_err("a path for a uri config");
    assert_eq!(field_of(&error).as_deref(), Some("target"));
    // A refused scheme does not pass in an update either.
    let error = configs
        .update(
            config.id,
            LaunchConfigPatch {
                target: Some("javascript:alert(1)".into()),
                ..patch()
            },
        )
        .await
        .expect_err("refused scheme");
    assert_eq!(field_of(&error).as_deref(), Some("target"));

    // Nothing changed through all of that.
    assert_eq!(configs.list(game.id).await.expect("list")[1], uri);
}

#[tokio::test]
async fn update_checks_the_fields_it_changes_and_not_the_old_ones() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Game").await;
    let configs = core.games().launch_configs();
    let config = &game.launch_configs[0];
    // A row that an older version or an import wrote, with a relative working directory.
    sqlx::query("UPDATE game_launch_config SET working_directory = 'relative' WHERE id = ?1")
        .bind(config.id)
        .execute(core.pool())
        .await
        .expect("legacy row");

    let renamed = configs
        .update(
            config.id,
            LaunchConfigPatch {
                name: Some("Renamed".into()),
                ..patch()
            },
        )
        .await
        .expect("rename");
    assert_eq!(renamed.working_directory.as_deref(), Some("relative"));

    for (bad, field) in [
        (
            LaunchConfigPatch {
                name: Some(String::new()),
                ..patch()
            },
            "name",
        ),
        (
            LaunchConfigPatch {
                working_directory: Some("still/relative".into()),
                ..patch()
            },
            "working_directory",
        ),
        (
            LaunchConfigPatch {
                target: Some("relative.exe".into()),
                ..patch()
            },
            "target",
        ),
    ] {
        let error = configs.update(config.id, bad).await.expect_err("refused");
        assert_eq!(field_of(&error).as_deref(), Some(field));
    }
    assert_eq!(
        configs.list(game.id).await.expect("list")[0].name,
        "Renamed",
        "a failed update leaves the config as it was"
    );
}

#[tokio::test]
async fn update_does_not_move_the_default_and_an_empty_patch_changes_nothing() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Game").await;
    let configs = core.games().launch_configs();
    let other = configs
        .create(game.id, new_uri("Other", "steam://rungameid/2"))
        .await
        .expect("other");
    let mut rx = core.events().subscribe();

    let unchanged = configs
        .update(other.id, patch())
        .await
        .expect("empty patch");
    assert_eq!(unchanged, other);
    assert_eq!(drain(&mut rx), Vec::new());

    let renamed = configs
        .update(
            other.id,
            LaunchConfigPatch {
                name: Some("Renamed".into()),
                ..patch()
            },
        )
        .await
        .expect("rename");
    assert!(!renamed.is_default);
    assert_eq!(
        defaults(&core, game.id).await,
        [("Default".to_owned(), true), ("Renamed".to_owned(), false)]
    );
}

#[tokio::test]
async fn unknown_configs_and_games_are_not_found() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Game").await;
    let configs = core.games().launch_configs();
    let missing = LaunchConfigId::generate();
    let rename = LaunchConfigPatch {
        name: Some("X".into()),
        ..patch()
    };

    for error in [
        configs
            .update(missing, rename.clone())
            .await
            .expect_err("update"),
        configs
            .update(missing, patch())
            .await
            .expect_err("empty update"),
        configs.delete(missing).await.expect_err("delete"),
        configs.set_default(missing).await.expect_err("set default"),
    ] {
        assert_eq!(error.code(), "launch_config.not_found");
        assert_eq!(id_of(&error), Some(missing.to_string()));
    }
    let missing_game = GameId::generate();
    for error in [
        configs.list(missing_game).await.expect_err("list"),
        configs
            .create(missing_game, new_uri("X", "steam://rungameid/1"))
            .await
            .expect_err("create"),
    ] {
        assert_eq!(error.code(), "game.not_found");
    }

    // Everything of a deleted game is gone, too.
    let config = game.launch_configs[0].id;
    core.games().delete(game.id).await.expect("delete game");
    for error in [
        configs.update(config, rename).await.expect_err("update"),
        configs.delete(config).await.expect_err("delete"),
        configs.set_default(config).await.expect_err("set default"),
    ] {
        assert_eq!(error.code(), "launch_config.not_found");
    }
    for error in [
        configs.list(game.id).await.expect_err("list"),
        configs
            .create(game.id, new_uri("X", "steam://rungameid/1"))
            .await
            .expect_err("create"),
    ] {
        assert_eq!(error.code(), "game.not_found");
    }
}

#[tokio::test]
async fn a_game_has_at_most_16_launch_configs() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Game").await; // has its default config
    let configs = core.games().launch_configs();
    for i in 1..MAX_LAUNCH_CONFIGS_PER_GAME {
        configs
            .create(game.id, new_uri(&format!("C{i}"), "steam://rungameid/1"))
            .await
            .expect("below the cap");
    }
    let mut rx = core.events().subscribe();
    let error = configs
        .create(game.id, new_uri("One more", "steam://rungameid/1"))
        .await
        .expect_err("cap");
    assert_eq!(error.code(), "validation.invalid");
    assert_eq!(drain(&mut rx), Vec::new());
    let other = add_game(&core, &dir, "Other").await;
    configs
        .create(other.id, new_uri("Fine", "steam://rungameid/2"))
        .await
        .expect("other game");
}

#[tokio::test]
async fn hidden_characters_are_refused_in_every_text_field() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game(&core, &dir, "Game").await;
    let configs = core.games().launch_configs();
    let id = game.launch_configs[0].id;
    for c in ['\u{202e}', '\u{2066}', '\u{200b}', '\u{feff}', '\u{2028}'] {
        let target = absolute(&format!("a{c}b.exe"));
        // A name keeps zero-width characters and the BOM (validate.rs: names are display text).
        let name_refuses = !matches!(c, '\u{200b}' | '\u{feff}');
        for (field, patch) in [
            (
                "name",
                LaunchConfigPatch {
                    name: Some(format!("Pl{c}ay")),
                    ..patch()
                },
            ),
            (
                "target",
                LaunchConfigPatch {
                    target: Some(target.clone()),
                    ..patch()
                },
            ),
            (
                "target",
                LaunchConfigPatch {
                    kind: Some(LaunchKind::Uri),
                    target: Some(format!("steam://run{c}x")),
                    ..patch()
                },
            ),
            (
                "working_directory",
                LaunchConfigPatch {
                    working_directory: Some(absolute(&format!("d{c}"))),
                    ..patch()
                },
            ),
        ] {
            if field == "name" && !name_refuses {
                configs
                    .update(id, patch)
                    .await
                    .expect("a name keeps this character");
                continue;
            }
            let error = configs.update(id, patch).await.expect_err(field);
            assert_eq!(field_of(&error).as_deref(), Some(field), "{c:?}");
        }
        let renamed = core
            .games()
            .update(
                game.id,
                GamePatch {
                    name: Some(format!("Safe{c}exe.gnp")),
                },
            )
            .await;
        if name_refuses {
            let error = renamed.expect_err("game name");
            assert_eq!(field_of(&error).as_deref(), Some("name"));
        } else {
            renamed.expect("a name keeps this character");
        }
    }
}
