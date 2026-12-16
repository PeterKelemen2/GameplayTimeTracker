//! The IPC commands (docs/architecture/desktop.md § IPC surface).
//!
//! Each command is a thin call into the core. Its error is the core's [`ErrorPayload`]
//! (`{ code, message, details? }`), and no other error type crosses IPC. Internal errors reach the
//! UI as a generic message; their detail goes to the log only.
//!
//! The core checks every input itself (desktop.md § Webview hardening): paths, names, matchers and
//! setting values from the UI are never trusted here or there. No command takes or returns a
//! secret.
//!
//! No command takes the path of a file to read from the page ([ADR 0014]). A command that needs a
//! file the user chooses opens the native picker itself, from Rust, with options the page cannot
//! set: [`games_add_via_picker`].
//!
//! [ADR 0014]: ../../../../docs/decisions/0014-file-paths-from-native-pickers.md
//!
//! A new command needs three changes: the function here, its entry in [`collect`], and its name in
//! `command_names.rs`, which build.rs turns into a permission that capabilities/main.json grants.

use std::collections::BTreeMap;

use desktop_core::Core;
use desktop_core::error::{CoreError, CoreResult, ErrorPayload};
use desktop_core::games::{
    GameDetail, GamePatch, GameSummary, LaunchConfig, LaunchConfigPatch, Matcher, MatcherPatch,
    NewLaunchConfig, NewMatcher,
};
use desktop_core::ids::{GameId, LaunchConfigId, MatcherId};
use desktop_core::sessions::Session;
use tauri::{State, WebviewWindow, Wry};
use tauri_specta::{Commands, collect_commands};

/// What every command returns.
type IpcResult<T> = Result<T, ErrorPayload>;

fn ipc<T>(result: CoreResult<T>) -> IpcResult<T> {
    result.map_err(ErrorPayload::from)
}

/// Every command, for tauri-specta: the invoke handler and the TypeScript bindings. Keep the order
/// of `command_names::COMMANDS`.
pub(crate) fn collect() -> Commands<Wry> {
    collect_commands![
        games_list,
        games_get,
        games_add_via_picker,
        games_update,
        games_delete,
        launch_configs_list,
        launch_configs_create,
        launch_configs_update,
        launch_configs_delete,
        launch_configs_set_default,
        processes_list,
        processes_create,
        processes_update,
        processes_delete,
        sessions_active,
        settings_get_all,
        settings_set,
    ]
}

/// The games that are not deleted, by name.
#[tauri::command]
pub(crate) async fn games_list(core: State<'_, Core>) -> IpcResult<Vec<GameSummary>> {
    ipc(core.games().list().await)
}

/// One game with its launch configs and matchers.
#[tauri::command]
pub(crate) async fn games_get(core: State<'_, Core>, id: GameId) -> IpcResult<GameDetail> {
    ipc(core.games().get(id).await)
}

/// Opens the native file picker over the window, and adds the game that the picked executable
/// starts. Returns `null` when the user cancels, or when a picker is already open. The page sets
/// no option of the picker; the core checks the picked path as it checks any other.
#[tauri::command]
pub(crate) async fn games_add_via_picker(
    window: WebviewWindow<Wry>,
    core: State<'_, Core>,
) -> IpcResult<Option<GameDetail>> {
    let Some(path) = crate::picker::pick_game_file(&window).await else {
        return Ok(None);
    };
    let Some(path) = path.to_str() else {
        return Err(ErrorPayload::from(CoreError::invalid_field(
            "path",
            "The path of the file is not valid Unicode",
        )));
    };
    ipc(core.games().create_from_path(path).await.map(Some))
}

/// Changes a game.
#[tauri::command]
pub(crate) async fn games_update(
    core: State<'_, Core>,
    id: GameId,
    patch: GamePatch,
) -> IpcResult<GameDetail> {
    ipc(core.games().update(id, patch).await)
}

/// Deletes a game. Its sessions stay; a running session ends.
#[tauri::command]
pub(crate) async fn games_delete(core: State<'_, Core>, id: GameId) -> IpcResult<()> {
    ipc(core.games().delete(id).await)
}

/// The launch configs of a game, the default first.
#[tauri::command]
pub(crate) async fn launch_configs_list(
    core: State<'_, Core>,
    game_id: GameId,
) -> IpcResult<Vec<LaunchConfig>> {
    ipc(core.games().launch_configs().list(game_id).await)
}

/// Adds a launch config to a game.
#[tauri::command]
pub(crate) async fn launch_configs_create(
    core: State<'_, Core>,
    game_id: GameId,
    config: NewLaunchConfig,
) -> IpcResult<LaunchConfig> {
    ipc(core.games().launch_configs().create(game_id, config).await)
}

/// Changes a launch config.
#[tauri::command]
pub(crate) async fn launch_configs_update(
    core: State<'_, Core>,
    id: LaunchConfigId,
    patch: LaunchConfigPatch,
) -> IpcResult<LaunchConfig> {
    ipc(core.games().launch_configs().update(id, patch).await)
}

/// Deletes a launch config.
#[tauri::command]
pub(crate) async fn launch_configs_delete(
    core: State<'_, Core>,
    id: LaunchConfigId,
) -> IpcResult<()> {
    ipc(core.games().launch_configs().delete(id).await)
}

/// Makes a launch config its game's default.
#[tauri::command]
pub(crate) async fn launch_configs_set_default(
    core: State<'_, Core>,
    id: LaunchConfigId,
) -> IpcResult<LaunchConfig> {
    ipc(core.games().launch_configs().set_default(id).await)
}

/// The process matchers of a game.
#[tauri::command]
pub(crate) async fn processes_list(
    core: State<'_, Core>,
    game_id: GameId,
) -> IpcResult<Vec<Matcher>> {
    ipc(core.games().matchers().list(game_id).await)
}

/// Adds a process matcher to a game.
#[tauri::command]
pub(crate) async fn processes_create(
    core: State<'_, Core>,
    game_id: GameId,
    matcher: NewMatcher,
) -> IpcResult<Matcher> {
    ipc(core.games().matchers().create(game_id, matcher).await)
}

/// Changes a process matcher.
#[tauri::command]
pub(crate) async fn processes_update(
    core: State<'_, Core>,
    id: MatcherId,
    patch: MatcherPatch,
) -> IpcResult<Matcher> {
    ipc(core.games().matchers().update(id, patch).await)
}

/// Deletes a process matcher.
#[tauri::command]
pub(crate) async fn processes_delete(core: State<'_, Core>, id: MatcherId) -> IpcResult<()> {
    ipc(core.games().matchers().delete(id).await)
}

/// The running sessions, oldest first. The UI calls it when the window opens, to restore its
/// clocks (desktop.md § Live clock).
#[tauri::command]
pub(crate) async fn sessions_active(core: State<'_, Core>) -> IpcResult<Vec<Session>> {
    ipc(core.sessions().active().await)
}

/// Every setting with its effective value, by key.
#[tauri::command]
pub(crate) async fn settings_get_all(
    core: State<'_, Core>,
) -> IpcResult<BTreeMap<String, serde_json::Value>> {
    ipc(core.settings().get_all().await)
}

/// Validates and stores a setting. The core refuses unknown keys and invalid values.
#[tauri::command]
pub(crate) async fn settings_set(
    core: State<'_, Core>,
    key: String,
    value: serde_json::Value,
) -> IpcResult<()> {
    ipc(core.settings().set(&key, value).await)
}
