//! Tests of the games, launch configs and matchers services, on a real temporary SQLite file and
//! real files in a temporary folder.

mod configs;
mod deleted;
mod from_shortcuts;
mod library;
mod locate;
mod processes;

use std::path::Path;

use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::TryRecvError;

use super::*;
use crate::Core;
use crate::error::ErrorPayload;
use crate::events::CoreEvent;
use crate::ids::{LaunchConfigId, MatcherId};

pub(super) async fn core() -> Core {
    Core::open_temporary().await.expect("open core")
}

/// An absolute path that does not exist, in the form of the platform.
pub(super) fn absolute(name: &str) -> String {
    if cfg!(windows) {
        format!(r"C:\nowhere\{name}")
    } else {
        format!("/nowhere/{name}")
    }
}

/// Writes an empty file that is launchable on every platform: the execute bit is set on Unix, and
/// the tests give it an `.exe` name where a name matters. Returns its path as the UI sends it.
pub(super) fn exe(dir: &TempDir, name: &str) -> String {
    let path = dir.path().join(name);
    std::fs::write(&path, b"").expect("write file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("set permissions");
    }
    path_text(&path)
}

/// Writes an empty file without an execute bit.
#[cfg(unix)]
pub(super) fn plain_file(dir: &TempDir, name: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.path().join(name);
    std::fs::write(&path, b"").expect("write file");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
        .expect("set permissions");
    path_text(&path)
}

pub(super) fn path_text(path: &Path) -> String {
    path.to_str().expect("utf-8 path").to_owned()
}

/// Adds a game from a new file `<name>.exe`.
pub(super) async fn add_game(core: &Core, dir: &TempDir, name: &str) -> GameDetail {
    let path = exe(dir, &format!("{name}.exe"));
    core.games()
        .create_from_path(&path)
        .await
        .expect("create game")
}

/// Adds a game from a new file `<name>.exe`, and removes every default matcher but its `exe_name`
/// one. For tests about matcher changes, not about the defaults of `create_from_path`.
pub(super) async fn add_game_name_only(core: &Core, dir: &TempDir, name: &str) -> GameDetail {
    let game = add_game(core, dir, name).await;
    for m in game
        .matchers
        .iter()
        .filter(|m| m.kind != MatcherKind::ExeName)
    {
        core.games()
            .matchers()
            .delete(m.id)
            .await
            .expect("delete a default matcher");
    }
    core.games().get(game.id).await.expect("get")
}

/// Writes an ended session for the game through the sessions service.
pub(super) async fn play(core: &Core, game: GameId, started_at: i64, ended_at: i64) {
    let session = core
        .sessions()
        .start_tracked(
            crate::ids::SessionId::generate(),
            game,
            started_at,
            started_at,
        )
        .await
        .expect("start session");
    core.sessions()
        .close(session.id, ended_at)
        .await
        .expect("close session");
}

pub(super) fn new_executable(name: &str, target: &str) -> NewLaunchConfig {
    NewLaunchConfig {
        name: name.to_owned(),
        kind: LaunchKind::Executable,
        target: target.to_owned(),
        launch_arguments: None,
        working_directory: None,
    }
}

pub(super) fn new_uri(name: &str, target: &str) -> NewLaunchConfig {
    NewLaunchConfig {
        kind: LaunchKind::Uri,
        ..new_executable(name, target)
    }
}

pub(super) fn new_matcher(kind: MatcherKind, value: &str) -> NewMatcher {
    NewMatcher {
        kind,
        value: value.to_owned(),
    }
}

/// The `field` of a validation error, as the UI sees it.
pub(super) fn field_of(error: &CoreError) -> Option<String> {
    ErrorPayload::from(error)
        .details
        .and_then(|details| details["field"].as_str().map(str::to_owned))
}

/// The `id` in the details of a not-found or conflict error, as the UI sees it.
pub(super) fn id_of(error: &CoreError) -> Option<String> {
    ErrorPayload::from(error)
        .details
        .and_then(|details| details["id"].as_str().map(str::to_owned))
}

/// Everything that is waiting in the receiver.
pub(super) fn drain(rx: &mut Receiver<CoreEvent>) -> Vec<CoreEvent> {
    let mut events = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(event) => events.push(event),
            Err(TryRecvError::Empty) => return events,
            Err(error) => panic!("the event channel failed: {error}"),
        }
    }
}

/// The one `games-changed` event that a change of these games sends.
pub(super) fn changed(game_ids: &[GameId]) -> Vec<CoreEvent> {
    vec![CoreEvent::GamesChanged(GamesChanged {
        game_ids: game_ids.to_vec(),
    })]
}

async fn count(core: &Core, table: &'static str) -> i64 {
    // The table name is one of the constants in these tests, never input.
    sqlx::query_scalar(match table {
        "game" => "SELECT count(*) FROM game",
        "game_launch_config" => "SELECT count(*) FROM game_launch_config",
        "game_processes" => "SELECT count(*) FROM game_processes",
        "game_session" => "SELECT count(*) FROM game_session",
        other => panic!("unknown table {other}"),
    })
    .fetch_one(core.pool())
    .await
    .expect("count")
}

#[tokio::test]
async fn games_changed_is_sent_once_per_change_with_the_game_id() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let games = core.games();
    let mut rx = core.events().subscribe();

    let a = add_game(&core, &dir, "A").await;
    assert_eq!(drain(&mut rx), changed(&[a.id]));
    let b = add_game(&core, &dir, "B").await;
    assert_eq!(drain(&mut rx), changed(&[b.id]));

    games
        .update(
            b.id,
            GamePatch {
                name: Some("B2".into()),
            },
        )
        .await
        .expect("rename");
    assert_eq!(drain(&mut rx), changed(&[b.id]));

    let configs = games.launch_configs();
    let config = configs
        .create(b.id, new_uri("Steam", "steam://rungameid/1"))
        .await
        .expect("create config");
    assert_eq!(drain(&mut rx), changed(&[b.id]));
    configs
        .update(
            config.id,
            LaunchConfigPatch {
                name: Some("Steam 2".into()),
                ..LaunchConfigPatch::default()
            },
        )
        .await
        .expect("update config");
    assert_eq!(drain(&mut rx), changed(&[b.id]));
    configs.set_default(config.id).await.expect("set default");
    assert_eq!(drain(&mut rx), changed(&[b.id]));
    configs.delete(config.id).await.expect("delete config");
    assert_eq!(drain(&mut rx), changed(&[b.id]));

    let matchers = games.matchers();
    let matcher = matchers
        .create(a.id, new_matcher(MatcherKind::CmdlineContains, "-game"))
        .await
        .expect("create matcher");
    assert_eq!(drain(&mut rx), changed(&[a.id]));
    matchers
        .update(
            matcher.id,
            MatcherPatch {
                value: Some("-game2".into()),
                ..MatcherPatch::default()
            },
        )
        .await
        .expect("update matcher");
    assert_eq!(drain(&mut rx), changed(&[a.id]));
    matchers.delete(matcher.id).await.expect("delete matcher");
    assert_eq!(drain(&mut rx), changed(&[a.id]));

    games.delete(a.id).await.expect("delete game");
    assert_eq!(drain(&mut rx), changed(&[a.id]));
}

#[tokio::test]
async fn a_failed_change_sends_no_event() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let games = core.games();
    let game = add_game(&core, &dir, "Game").await;
    let config = game.launch_configs[0].id;
    let missing_game = GameId::generate();
    let file = exe(&dir, "Game.exe");
    let rename = |name: &str| GamePatch {
        name: Some(name.to_owned()),
    };
    let mut rx = core.events().subscribe();

    let failures = [
        // validation.invalid
        games.create_from_path("relative.exe").await.err(),
        games.update(game.id, rename("")).await.err(),
        games
            .launch_configs()
            .create(game.id, new_executable("", &absolute("x.exe")))
            .await
            .err(),
        games
            .launch_configs()
            .update(
                config,
                LaunchConfigPatch {
                    target: Some("relative".into()),
                    ..LaunchConfigPatch::default()
                },
            )
            .await
            .err(),
        games
            .matchers()
            .create(game.id, new_matcher(MatcherKind::CmdlineContains, "ab"))
            .await
            .err(),
        // not found
        games.update(missing_game, rename("X")).await.err(),
        games.delete(missing_game).await.err(),
        games
            .launch_configs()
            .create(missing_game, new_executable("X", &absolute("x.exe")))
            .await
            .err(),
        games
            .launch_configs()
            .set_default(LaunchConfigId::generate())
            .await
            .err(),
        games.matchers().delete(MatcherId::generate()).await.err(),
        // conflict
        games.create_from_path(&file).await.err(),
        games
            .matchers()
            .create(game.id, new_matcher(MatcherKind::ExeName, "Game.exe"))
            .await
            .err(),
    ];
    // Every call must have failed, so that the empty event list proves something.
    assert!(failures.iter().all(Option::is_some), "{failures:?}");
    assert_eq!(drain(&mut rx), Vec::new());
}

#[tokio::test]
async fn the_core_hands_out_the_games_service() {
    let core = core().await;
    assert!(core.games().list().await.expect("list").is_empty());
    // A clone shares the service, and so the events.
    let clone = core.clone();
    let dir = tempfile::tempdir().expect("tempdir");
    let mut rx = core.events().subscribe();
    let game = add_game(&clone, &dir, "Game").await;
    assert_eq!(drain(&mut rx), changed(&[game.id]));
    assert_eq!(core.games().list().await.expect("list").len(), 1);
    assert_eq!(count(&core, "game").await, 1);
}

#[tokio::test]
async fn changes_work_on_a_database_file_and_the_duplicate_check_holds_under_a_race() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = Core::open(crate::CoreConfig::new(dir.path().join("gtt.db")))
        .await
        .expect("open");
    let path = exe(&dir, "Game.exe");

    // Two creates of one file at once: the write lock makes one of them see the other's game.
    let (a, b) = tokio::join!(
        core.games().create_from_path(&path),
        core.games().create_from_path(&path)
    );
    let (created, refused) = match (a, b) {
        (Ok(game), Err(error)) | (Err(error), Ok(game)) => (game, error),
        (a, b) => panic!("exactly one create must win: {a:?} {b:?}"),
    };
    assert_eq!(refused.code(), "game.conflict");
    assert_eq!(id_of(&refused), Some(created.id.to_string()));
    assert_eq!(count(&core, "game").await, 1);

    // A refused change rolls back, and the next one is not blocked.
    let error = core
        .games()
        .matchers()
        .create(created.id, new_matcher(MatcherKind::ExeName, "Game.exe"))
        .await
        .expect_err("duplicate");
    assert_eq!(error.code(), "matcher.conflict");
    core.games()
        .matchers()
        .create(created.id, new_matcher(MatcherKind::ExeName, "Other.exe"))
        .await
        .expect("create");
    core.shutdown().await;
}
