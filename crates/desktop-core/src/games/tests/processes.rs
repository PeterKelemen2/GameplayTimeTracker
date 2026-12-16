//! Tests of `Matchers`: validation by kind, duplicates and updates.

use super::*;

fn patch() -> MatcherPatch {
    MatcherPatch::default()
}

#[tokio::test]
async fn a_matcher_value_is_checked_by_kind() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game_name_only(&core, &dir, "Game").await;
    let matchers = core.games().matchers();

    let refused = [
        (MatcherKind::ExeName, String::new()),
        (MatcherKind::ExeName, "   ".to_owned()),
        (MatcherKind::ExeName, "bin/game.exe".to_owned()),
        (MatcherKind::ExeName, r"bin\game.exe".to_owned()),
        (MatcherKind::ExeName, "/game.exe".to_owned()),
        (MatcherKind::ExeName, "x".repeat(261)),
        (MatcherKind::ExeName, "a\nb.exe".to_owned()),
        (MatcherKind::ExePath, String::new()),
        (MatcherKind::ExePath, "game.exe".to_owned()),
        (MatcherKind::ExePath, "bin/game.exe".to_owned()),
        (MatcherKind::CmdlineContains, String::new()),
        (MatcherKind::CmdlineContains, "ab".to_owned()),
        (MatcherKind::CmdlineContains, "  ab  ".to_owned()),
        (MatcherKind::CmdlineContains, "a\n\n".to_owned()),
    ];
    for (kind, value) in refused {
        let error = matchers
            .create(game.id, new_matcher(kind, &value))
            .await
            .expect_err(&format!("{kind:?} {value:?}"));
        assert_eq!(error.code(), "validation.invalid", "{kind:?} {value:?}");
        assert_eq!(field_of(&error).as_deref(), Some("value"));
    }
    assert_eq!(matchers.list(game.id).await.expect("list").len(), 1);

    // The limits are inclusive, and values are trimmed.
    let created = [
        (MatcherKind::ExeName, "x".repeat(260), "x".repeat(260)),
        (
            MatcherKind::ExeName,
            "  Game2.exe ".to_owned(),
            "Game2.exe".to_owned(),
        ),
        (
            MatcherKind::ExeName,
            "no-extension".to_owned(),
            "no-extension".to_owned(),
        ),
        (
            MatcherKind::ExePath,
            absolute("bin/game.exe"),
            absolute("bin/game.exe"),
        ),
        (
            MatcherKind::CmdlineContains,
            "abc".to_owned(),
            "abc".to_owned(),
        ),
        (
            MatcherKind::CmdlineContains,
            "  -game  ".to_owned(),
            "-game".to_owned(),
        ),
    ];
    for (kind, value, stored) in created {
        let matcher = matchers
            .create(game.id, new_matcher(kind, &value))
            .await
            .unwrap_or_else(|e| panic!("{kind:?} {value:?}: {e}"));
        assert_eq!(matcher.kind, kind);
        assert_eq!(matcher.value, stored);
        assert_eq!(matcher.game_id, game.id);
    }
    assert_eq!(matchers.list(game.id).await.expect("list").len(), 7);
}

#[tokio::test]
async fn matchers_are_listed_oldest_first() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game_name_only(&core, &dir, "Game").await;
    let matchers = core.games().matchers();
    for value in ["-one", "-two", "-three"] {
        matchers
            .create(game.id, new_matcher(MatcherKind::CmdlineContains, value))
            .await
            .expect("create");
    }
    let values: Vec<String> = matchers
        .list(game.id)
        .await
        .expect("list")
        .into_iter()
        .map(|m| m.value)
        .collect();
    assert_eq!(values, ["Game.exe", "-one", "-two", "-three"]);
}

#[tokio::test]
async fn a_duplicate_matcher_is_a_conflict() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game_name_only(&core, &dir, "Game").await;
    let other = add_game_name_only(&core, &dir, "Other").await;
    let matchers = core.games().matchers();
    let existing = game.matchers[0].clone();
    let mut rx = core.events().subscribe();

    // The matcher that `create_from_path` made counts, and so does a trimmed copy of it.
    for value in ["Game.exe", "  Game.exe  "] {
        let error = matchers
            .create(game.id, new_matcher(MatcherKind::ExeName, value))
            .await
            .expect_err(value);
        assert_eq!(error.code(), "matcher.conflict");
        assert_eq!(
            id_of(&error),
            Some(existing.id.to_string()),
            "names the matcher"
        );
    }
    assert_eq!(drain(&mut rx), Vec::new());
    assert_eq!(matchers.list(game.id).await.expect("list").len(), 1);

    // The same value of another kind, or on another game, is no duplicate.
    matchers
        .create(
            game.id,
            new_matcher(MatcherKind::CmdlineContains, "Game.exe"),
        )
        .await
        .expect("other kind");
    matchers
        .create(other.id, new_matcher(MatcherKind::ExeName, "Game.exe"))
        .await
        .expect("other game");

    // Other kinds have the rule, too.
    for (kind, value) in [
        (MatcherKind::ExePath, absolute("x/game.exe")),
        (MatcherKind::CmdlineContains, "-play".to_owned()),
    ] {
        matchers
            .create(game.id, new_matcher(kind, &value))
            .await
            .expect("first");
        let error = matchers
            .create(game.id, new_matcher(kind, &value))
            .await
            .expect_err("second");
        assert_eq!(error.code(), "matcher.conflict", "{kind:?}");
    }

    // Case counts on Linux and does not on Windows.
    let result = matchers
        .create(game.id, new_matcher(MatcherKind::ExeName, "GAME.EXE"))
        .await;
    assert_eq!(result.is_err(), cfg!(windows));
    if let Err(error) = result {
        assert_eq!(error.code(), "matcher.conflict");
    }
}

#[tokio::test]
async fn update_changes_the_kind_and_the_value() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game_name_only(&core, &dir, "Game").await;
    let matchers = core.games().matchers();
    let matcher = matchers
        .create(game.id, new_matcher(MatcherKind::CmdlineContains, "-play"))
        .await
        .expect("create");

    let value = matchers
        .update(
            matcher.id,
            MatcherPatch {
                value: Some("  --play-now ".into()),
                ..patch()
            },
        )
        .await
        .expect("value");
    assert_eq!(value.value, "--play-now");
    assert_eq!(value.kind, MatcherKind::CmdlineContains);

    let kind = matchers
        .update(
            matcher.id,
            MatcherPatch {
                kind: Some(MatcherKind::ExePath),
                value: Some(absolute("play.exe")),
            },
        )
        .await
        .expect("kind and value");
    assert_eq!(kind.kind, MatcherKind::ExePath);
    assert_eq!(kind.value, absolute("play.exe"));
    assert_eq!(kind.id, matcher.id);
    assert_eq!(
        matchers.list(game.id).await.expect("list")[1],
        kind,
        "the update is stored"
    );

    // Updating a matcher to what it already is, is no clash with itself.
    let same = matchers
        .update(
            matcher.id,
            MatcherPatch {
                value: Some(absolute("play.exe")),
                ..patch()
            },
        )
        .await
        .expect("same value");
    assert_eq!(same, kind);
}

#[tokio::test]
async fn update_checks_the_result_and_the_duplicates() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game_name_only(&core, &dir, "Game").await;
    let matchers = core.games().matchers();
    let exe_name = game.matchers[0].clone();
    let cmdline = matchers
        .create(game.id, new_matcher(MatcherKind::CmdlineContains, "-play"))
        .await
        .expect("create");

    // The value must fit the (new) kind.
    for (bad, why) in [
        (
            MatcherPatch {
                kind: Some(MatcherKind::ExePath),
                ..patch()
            },
            "a command-line text as a path",
        ),
        (
            MatcherPatch {
                value: Some("ab".into()),
                ..patch()
            },
            "too short for its kind",
        ),
        (
            MatcherPatch {
                value: Some(String::new()),
                ..patch()
            },
            "empty",
        ),
    ] {
        let error = matchers.update(cmdline.id, bad).await.expect_err(why);
        assert_eq!(error.code(), "validation.invalid", "{why}");
        assert_eq!(field_of(&error).as_deref(), Some("value"), "{why}");
    }
    let error = matchers
        .update(
            exe_name.id,
            MatcherPatch {
                value: Some("dir/game.exe".into()),
                ..patch()
            },
        )
        .await
        .expect_err("a folder in an exe name");
    assert_eq!(error.code(), "validation.invalid");

    // Another matcher of the game with the same kind and value is a conflict.
    let error = matchers
        .update(
            cmdline.id,
            MatcherPatch {
                kind: Some(MatcherKind::ExeName),
                value: Some("Game.exe".into()),
            },
        )
        .await
        .expect_err("duplicate");
    assert_eq!(error.code(), "matcher.conflict");
    assert_eq!(id_of(&error), Some(exe_name.id.to_string()));

    // Nothing changed through all of that.
    assert_eq!(
        matchers.list(game.id).await.expect("list"),
        [exe_name, cmdline]
    );
}

#[tokio::test]
async fn an_empty_patch_changes_nothing_and_unknown_matchers_are_not_found() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game_name_only(&core, &dir, "Game").await;
    let matchers = core.games().matchers();
    let existing = game.matchers[0].clone();
    let mut rx = core.events().subscribe();

    let unchanged = matchers
        .update(existing.id, patch())
        .await
        .expect("empty patch");
    assert_eq!(unchanged, existing);
    assert_eq!(drain(&mut rx), Vec::new());

    let missing = MatcherId::generate();
    for error in [
        matchers
            .update(
                missing,
                MatcherPatch {
                    value: Some("x.exe".into()),
                    ..patch()
                },
            )
            .await
            .expect_err("update"),
        matchers.update(missing, patch()).await.expect_err("empty"),
        matchers.delete(missing).await.expect_err("delete"),
    ] {
        assert_eq!(error.code(), "matcher.not_found");
        assert_eq!(id_of(&error), Some(missing.to_string()));
    }
    for error in [
        matchers.list(GameId::generate()).await.expect_err("list"),
        matchers
            .create(
                GameId::generate(),
                new_matcher(MatcherKind::ExeName, "x.exe"),
            )
            .await
            .expect_err("create"),
    ] {
        assert_eq!(error.code(), "game.not_found");
    }
}

#[tokio::test]
async fn a_game_may_have_no_matcher_and_is_then_not_tracked() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game_name_only(&core, &dir, "Game").await;
    let other = add_game_name_only(&core, &dir, "Other").await;
    let matchers = core.games().matchers();

    matchers.delete(game.matchers[0].id).await.expect("delete");
    assert!(matchers.list(game.id).await.expect("list").is_empty());
    let detail = core.games().get(game.id).await.expect("get");
    assert!(detail.matchers.is_empty());
    assert_eq!(detail.launch_configs.len(), 1);
    // It is still in the library, and the tracker sees only the other game.
    assert_eq!(core.games().list().await.expect("list").len(), 2);
    assert_eq!(
        core.games().active_matchers().await.expect("active"),
        [(other.id, MatcherKind::ExeName, "Other.exe".to_owned())]
    );

    let error = matchers
        .delete(game.matchers[0].id)
        .await
        .expect_err("twice");
    assert_eq!(error.code(), "matcher.not_found");

    // A matcher can be added again.
    matchers
        .create(game.id, new_matcher(MatcherKind::ExeName, "Game.exe"))
        .await
        .expect("again");
    assert_eq!(
        core.games().active_matchers().await.expect("active").len(),
        2
    );
}

#[tokio::test]
async fn the_matchers_of_a_deleted_game_are_not_found() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game_name_only(&core, &dir, "Game").await;
    let matcher = game.matchers[0].id;
    let matchers = core.games().matchers();
    core.games().delete(game.id).await.expect("delete");

    for error in [
        matchers.list(game.id).await.expect_err("list"),
        matchers
            .create(game.id, new_matcher(MatcherKind::ExeName, "x.exe"))
            .await
            .expect_err("create"),
    ] {
        assert_eq!(error.code(), "game.not_found");
    }
    for error in [
        matchers
            .update(
                matcher,
                MatcherPatch {
                    value: Some("x.exe".into()),
                    ..patch()
                },
            )
            .await
            .expect_err("update"),
        matchers.delete(matcher).await.expect_err("delete"),
    ] {
        assert_eq!(error.code(), "matcher.not_found");
    }
    assert!(
        core.games()
            .active_matchers()
            .await
            .expect("active")
            .is_empty()
    );
}

#[tokio::test]
async fn a_game_has_at_most_32_matchers() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game_name_only(&core, &dir, "Game").await; // has its exe_name matcher
    let matchers = core.games().matchers();
    for i in 1..MAX_MATCHERS_PER_GAME {
        matchers
            .create(
                game.id,
                new_matcher(MatcherKind::ExeName, &format!("g{i}.exe")),
            )
            .await
            .expect("below the cap");
    }
    let mut rx = core.events().subscribe();
    let error = matchers
        .create(game.id, new_matcher(MatcherKind::ExeName, "one-more.exe"))
        .await
        .expect_err("cap");
    assert_eq!(error.code(), "validation.invalid");
    assert_eq!(field_of(&error), None);
    assert_eq!(drain(&mut rx), Vec::new());
    // Another game has its own cap.
    let other = add_game_name_only(&core, &dir, "Other").await;
    matchers
        .create(other.id, new_matcher(MatcherKind::ExeName, "x.exe"))
        .await
        .expect("other game");
    // Deleting one makes room again.
    let first = matchers.list(game.id).await.expect("list")[0].id;
    matchers.delete(first).await.expect("delete");
    matchers
        .create(game.id, new_matcher(MatcherKind::ExeName, "one-more.exe"))
        .await
        .expect("room again");
}

#[tokio::test]
async fn all_games_have_at_most_64_cmdline_matchers() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let matchers = core.games().matchers();
    let mut games = Vec::new();
    for g in 0..3 {
        games.push(add_game_name_only(&core, &dir, &format!("Game{g}")).await);
    }
    for i in 0..MAX_CMDLINE_MATCHERS {
        let game = &games[usize::try_from(i).expect("index") % 3];
        matchers
            .create(
                game.id,
                new_matcher(MatcherKind::CmdlineContains, &format!("--profile={i}")),
            )
            .await
            .expect("below the cap");
    }
    let error = matchers
        .create(
            games[0].id,
            new_matcher(MatcherKind::CmdlineContains, "--one-more"),
        )
        .await
        .expect_err("cap");
    assert_eq!(error.code(), "validation.invalid");
    // Turning another matcher into a command-line matcher hits the same cap.
    let exe_name = games[0].matchers[0].id;
    let error = matchers
        .update(
            exe_name,
            MatcherPatch {
                kind: Some(MatcherKind::CmdlineContains),
                ..patch()
            },
        )
        .await
        .expect_err("cap by update");
    assert_eq!(error.code(), "validation.invalid");
    // Other kinds are still fine, and so is changing the value of a command-line matcher.
    matchers
        .create(games[0].id, new_matcher(MatcherKind::ExeName, "x.exe"))
        .await
        .expect("exe_name");
    let cmdline = matchers
        .list(games[1].id)
        .await
        .expect("list")
        .into_iter()
        .find(|m| m.kind == MatcherKind::CmdlineContains)
        .expect("a cmdline matcher");
    matchers
        .update(
            cmdline.id,
            MatcherPatch {
                value: Some("--changed".to_owned()),
                ..patch()
            },
        )
        .await
        .expect("change the value");
    // The matchers of a deleted game do not count.
    core.games().delete(games[2].id).await.expect("delete");
    matchers
        .create(
            games[0].id,
            new_matcher(MatcherKind::CmdlineContains, "--one-more"),
        )
        .await
        .expect("room after the delete");
}

#[tokio::test]
async fn matcher_values_have_at_most_1024_characters() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let game = add_game_name_only(&core, &dir, "Game").await;
    let matchers = core.games().matchers();
    let root = absolute("");
    for kind in [MatcherKind::ExePath, MatcherKind::CmdlineContains] {
        let prefix = if kind == MatcherKind::ExePath {
            root.as_str()
        } else {
            ""
        };
        let fits = format!("{prefix}{}", "x".repeat(1024 - prefix.len()));
        matchers
            .create(game.id, new_matcher(kind, &fits))
            .await
            .expect("1024");
        let error = matchers
            .create(game.id, new_matcher(kind, &format!("{fits}y")))
            .await
            .expect_err("1025");
        assert_eq!(field_of(&error).as_deref(), Some("value"));
    }
}
