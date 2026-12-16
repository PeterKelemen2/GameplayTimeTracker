//! Adding games from shortcut files ([ADR 0019]): real files in a temporary folder, parsed and
//! created through the core.
//!
//! [ADR 0019]: ../../../../../docs/decisions/0019-shortcut-import.md

use super::*;
#[cfg(unix)]
use crate::launcher::args::split_native;
use crate::shortcuts::{IconHint, MAX_TEXT_SHORTCUT_BYTES};

fn write(dir: &TempDir, name: &str, content: &[u8]) -> String {
    let path = dir.path().join(name);
    std::fs::write(&path, content).expect("write shortcut");
    path_text(&path)
}

fn desktop_entry(exec: &str) -> String {
    format!("[Desktop Entry]\nType=Application\nName=My Game\nIcon=mygame\nExec={exec}\n")
}

/// Whether the stored default config is confirmed, so that Play starts it without asking.
async fn default_is_confirmed(core: &Core, game: &GameDetail) -> bool {
    load_for_launch(core.pool(), game.id, None)
        .await
        .expect("load config")
        .is_confirmed()
}

fn kinds(game: &GameDetail) -> Vec<MatcherKind> {
    game.matchers.iter().map(|m| m.kind).collect()
}

#[cfg(unix)]
#[tokio::test]
async fn a_desktop_entry_for_the_games_own_program_gets_the_default_matchers() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let program = exe(&dir, "game.x86_64");
    let shortcut = write(
        &dir,
        "com.example.Game.desktop",
        desktop_entry(&format!("\"{program}\" --windowed \"two words\" %U")).as_bytes(),
    );

    let (game, icon) = core
        .games()
        .create_from_shortcut(&shortcut, ShortcutFormat::Desktop)
        .await
        .expect("create from shortcut");
    assert_eq!(game.name, "My Game");
    assert_eq!(
        icon,
        Some(IconHint::Theme {
            name: "mygame".to_owned()
        })
    );
    let config = &game.launch_configs[0];
    assert_eq!(config.kind, LaunchKind::Executable);
    assert_eq!(config.target, program);
    assert_eq!(
        split_native(config.launch_arguments.as_deref().unwrap()).unwrap(),
        ["--windowed", "two words"]
    );
    assert_eq!(config.working_directory, parent_folder(&program));
    assert_eq!(kinds(&game), [MatcherKind::ExeName, MatcherKind::ExeFolder]);
    assert_eq!(game.matchers[0].value, "game.x86_64");
    assert_eq!(game.no_folder_reason, None);
    assert!(
        !default_is_confirmed(&core, &game).await,
        "the user never saw the shortcut's arguments"
    );

    // The same program again is a duplicate, as when it is picked directly.
    let error = core
        .games()
        .create_from_picked(&shortcut)
        .await
        .unwrap_err();
    assert_eq!(error.code(), "game.conflict");
    let error = core.games().create_from_path(&program).await.unwrap_err();
    assert_eq!(error.code(), "game.conflict");
}

#[tokio::test]
async fn a_launcher_hand_off_becomes_an_unconfirmed_uri_config_without_matchers() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let shortcut = write(
        &dir,
        "Game.desktop",
        desktop_entry("steam steam://rungameid/1").as_bytes(),
    );
    let result = core.games().create_from_picked(&shortcut).await;
    if cfg!(windows) {
        assert_eq!(field_of(&result.unwrap_err()).as_deref(), Some("path"));
        return;
    }
    let game = result.expect("create from shortcut");
    let config = &game.launch_configs[0];
    assert_eq!(config.kind, LaunchKind::Uri);
    assert_eq!(config.target, "steam://rungameid/1");
    assert!(game.matchers.is_empty());
    assert_eq!(game.no_folder_reason, Some(NoFolderReason::UriLaunch));
    assert!(
        !default_is_confirmed(&core, &game).await,
        "only the game's own program starts confirmed"
    );

    // Once the user adds a matcher, the page has nothing more to say.
    core.games()
        .matchers()
        .create(game.id, new_matcher(MatcherKind::ExeName, "game.exe"))
        .await
        .expect("add matcher");
    assert_eq!(
        core.games().get(game.id).await.unwrap().no_folder_reason,
        None
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_wrapper_gets_no_matchers_and_is_no_duplicate() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let program = exe(&dir, "game");
    let shortcut = write(
        &dir,
        "Game.desktop",
        desktop_entry(&format!("env DXVK_HUD=1 {program}")).as_bytes(),
    );
    let game = core
        .games()
        .create_from_picked(&shortcut)
        .await
        .expect("create from shortcut");
    let config = &game.launch_configs[0];
    assert_eq!(config.kind, LaunchKind::Executable);
    assert!(config.target.ends_with("/env"), "{}", config.target);
    assert_eq!(
        split_native(config.launch_arguments.as_deref().unwrap()).unwrap(),
        ["DXVK_HUD=1", program.as_str()]
    );
    assert!(game.matchers.is_empty());
    assert_eq!(game.no_folder_reason, Some(NoFolderReason::Wrapper));
    assert!(
        !default_is_confirmed(&core, &game).await,
        "only the game's own program starts confirmed"
    );

    // Many games start through one wrapper: a second one is no conflict.
    let other = core
        .games()
        .create_from_picked(&shortcut)
        .await
        .expect("a second game through env");
    assert_ne!(other.id, game.id);
}

#[tokio::test]
async fn a_url_shortcut_becomes_a_uri_config_named_after_the_file() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let shortcut = write(
        &dir,
        "Dota 2.url",
        b"[InternetShortcut]\r\nURL=steam://rungameid/570\r\nIconFile=C:\\Steam\\dota.ico\r\nIconIndex=0\r\n",
    );
    let (game, icon) = core
        .games()
        .create_from_shortcut(&shortcut, ShortcutFormat::Url)
        .await
        .expect("create from shortcut");
    assert_eq!(game.name, "Dota 2");
    assert_eq!(game.launch_configs[0].kind, LaunchKind::Uri);
    assert_eq!(game.launch_configs[0].target, "steam://rungameid/570");
    assert!(game.matchers.is_empty());
    assert!(matches!(icon, Some(IconHint::File { index: 0, .. })));
    assert!(
        !default_is_confirmed(&core, &game).await,
        "only the game's own program starts confirmed"
    );
}

#[tokio::test]
async fn refused_shortcuts_leave_nothing_behind() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let mut big = b"[InternetShortcut]\nURL=steam://rungameid/570\n".to_vec();
    big.resize(MAX_TEXT_SHORTCUT_BYTES as usize + 1, b'\n');
    let cases = [
        (write(&dir, "big.url", &big), "path"),
        (
            write(&dir, "bad.url", b"[InternetShortcut]\nURL=javascript:x"),
            "target",
        ),
        (write(&dir, "empty.url", b""), "shortcut"),
        (
            write(
                &dir,
                "exe.url",
                b"[InternetShortcut]\nURL=file:///C:/Games/game.exe",
            ),
            "path",
        ),
    ];
    for (path, expected) in &cases {
        let error = core.games().create_from_picked(path).await.unwrap_err();
        assert_eq!(error.code(), "validation.invalid", "{path}: {error}");
        assert_eq!(
            field_of(&error).as_deref(),
            Some(*expected),
            "{path}: {error}"
        );
    }
    assert_eq!(count(&core, "game").await, 0);
    assert_eq!(count(&core, "game_launch_config").await, 0);
}

#[cfg(not(windows))]
#[tokio::test]
async fn windows_shortcuts_are_refused_elsewhere() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let link = crate::shortcuts::tests::Lnk::to(r"C:\Games\game.exe").build();
    let path = write(&dir, "Game.lnk", &link);
    let error = core.games().create_from_picked(&path).await.unwrap_err();
    assert_eq!(field_of(&error).as_deref(), Some("path"));
    assert!(error.to_string().contains("Windows"), "{error}");
}

#[cfg(windows)]
#[tokio::test]
async fn a_lnk_to_the_games_own_program_keeps_its_arguments_and_gets_matchers() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let program = exe(&dir, "game.exe");
    let link = crate::shortcuts::tests::Lnk::to(&program)
        .arguments("-windowed \"two words\"")
        .build();
    let path = write(&dir, "Game.lnk", &link);
    let game = core
        .games()
        .create_from_picked(&path)
        .await
        .expect("create from .lnk");
    assert_eq!(game.name, "Game");
    let config = &game.launch_configs[0];
    assert_eq!(config.target, program);
    assert_eq!(
        config.launch_arguments.as_deref(),
        Some("-windowed \"two words\"")
    );
    assert_eq!(kinds(&game), [MatcherKind::ExeName, MatcherKind::ExeFolder]);
    assert!(
        !default_is_confirmed(&core, &game).await,
        "the user never saw the shortcut's arguments"
    );
}

#[tokio::test]
async fn other_files_still_go_through_create_from_path() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let program = exe(&dir, "Game.exe");
    let game = core
        .games()
        .create_from_picked(&program)
        .await
        .expect("create from path");
    assert_eq!(game.name, "Game");
    assert!(!game.matchers.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn a_shortcut_to_just_the_program_starts_confirmed() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let program = exe(&dir, "game.x86_64");
    let folder = path_text(dir.path());
    for (name, entry) in [
        ("a.desktop", desktop_entry(&format!("{program} %U"))),
        (
            "b.desktop",
            format!("{}Path={folder}\n", desktop_entry(&program)),
        ),
    ] {
        let path = write(&dir, name, entry.as_bytes());
        let (game, _) = core
            .games()
            .create_from_shortcut(&path, ShortcutFormat::Desktop)
            .await
            .expect("create from shortcut");
        assert!(default_is_confirmed(&core, &game).await, "{name}");
        // Delete it, so the next one is no duplicate.
        core.games().delete(game.id).await.expect("delete");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_shortcut_with_another_working_folder_starts_unconfirmed() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let elsewhere = tempfile::tempdir().expect("tempdir");
    let program = exe(&dir, "game.x86_64");
    let entry = format!(
        "{}Path={}\n",
        desktop_entry(&program),
        path_text(elsewhere.path())
    );
    let path = write(&dir, "Game.desktop", entry.as_bytes());
    let (game, _) = core
        .games()
        .create_from_shortcut(&path, ShortcutFormat::Desktop)
        .await
        .expect("create from shortcut");
    assert_eq!(kinds(&game), [MatcherKind::ExeName, MatcherKind::ExeFolder]);
    assert!(!default_is_confirmed(&core, &game).await);
}

/// `.lnk` files are added on Windows only, so the decision itself is tested here on every
/// platform: a Windows program that runs its arguments (an installer from a URL, a script host)
/// is no wrapper, but its arguments keep it unconfirmed.
#[test]
fn a_lnk_with_arguments_is_never_confirmed_from_the_pick() {
    use crate::shortcuts::tests::{LNK_PROGRAMS_THAT_RUN_THEIR_ARGUMENTS, Lnk, parse_lnk};
    let config_of = |target: &ShortcutTarget| match target {
        ShortcutTarget::Executable {
            path,
            arguments,
            working_directory,
            ..
        } => NewLaunchConfig {
            name: DEFAULT_CONFIG_NAME.to_owned(),
            kind: LaunchKind::Executable,
            target: path.clone(),
            launch_arguments: arguments.clone(),
            working_directory: working_directory.clone().or_else(|| parent_folder(path)),
        },
        ShortcutTarget::Uri { .. } => panic!("not an executable"),
    };
    for (program, arguments) in LNK_PROGRAMS_THAT_RUN_THEIR_ARGUMENTS {
        let shortcut = parse_lnk(&Lnk::to(program).arguments(arguments).build()).unwrap();
        let config = config_of(&shortcut.target);
        assert_eq!(
            shortcut_confirmation(&shortcut.target, &config),
            Confirmed::No,
            "{program}"
        );
        // The same program without arguments is what picking it would give.
        let shortcut = parse_lnk(&Lnk::to(program).build()).unwrap();
        let config = config_of(&shortcut.target);
        assert_eq!(
            shortcut_confirmation(&shortcut.target, &config),
            Confirmed::ByNativePick,
            "{program}"
        );
    }
    let uri = ShortcutTarget::Uri {
        uri: "steam://rungameid/570".to_owned(),
    };
    let config = NewLaunchConfig {
        name: DEFAULT_CONFIG_NAME.to_owned(),
        kind: LaunchKind::Uri,
        target: "steam://rungameid/570".to_owned(),
        launch_arguments: None,
        working_directory: None,
    };
    assert_eq!(shortcut_confirmation(&uri, &config), Confirmed::No);
}
