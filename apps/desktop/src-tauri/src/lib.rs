//! Tauri shell: wires `desktop-core` to the desktop UI (docs/architecture/desktop.md § Process
//! model).
//!
//! - [`commands`] and [`events`]: the IPC surface, typed with tauri-specta ([`bindings`]), and
//!   gated per command by the app manifest in build.rs (`src/acl/command_names.rs`) and
//!   capabilities/main.json.
//! - [`lifecycle`]: every way out of the app shuts the core down first.
//! - [`tray`] and [`window`]: the app keeps running in the tray when the window closes.
//! - [`navigation`]: the webview never leaves the app's origin (§ Webview hardening).
//! - [`logging`] and [`paths`]: where the database and the logs go (§ Data locations).
//! - [`startup`]: opening the core, and the native dialog when the database cannot be opened.
//! - [`picker`]: native file pickers opened from Rust ([ADR 0014]).
//! - [`confirm`]: the launcher's confirmation, a native dialog opened from Rust ([ADR 0018]).
//! - [`legacy_import`]: the native dialogs of the v2.0.0 import (docs/legacy-import.md).
//! - [`autostart`]: starting at login, driven by a setting, from Rust only.
//! - [`asset_scope`]: the asset protocol may read the images folder and nothing else.
//! - [`links`]: a fixed list of web pages, opened in the system browser from Rust ([ADR 0033]).
//! - [`cloud`]: the native confirmation and the browser open of a cloud pairing ([ADR 0044]).
//! - [`updater`]: the update check, its native question and the install, from Rust only
//!   ([ADR 0034]).
//!
//! [ADR 0014]: ../../../../docs/decisions/0014-file-paths-from-native-pickers.md
//! [ADR 0018]: ../../../../docs/decisions/0018-launch-confirmations.md
//! [ADR 0033]: ../../../../docs/decisions/0033-external-links-through-fixed-link-ids.md
//! [ADR 0034]: ../../../../docs/decisions/0034-installers-updater-and-release-workflow.md
//! [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md

#[cfg(test)]
mod acl;
mod asset_scope;
mod autostart;
mod bindings;
mod cloud;
mod commands;
mod confirm;
mod events;
mod legacy_import;
mod lifecycle;
mod links;
mod logging;
mod navigation;
mod paths;
mod picker;
mod startup;
mod theme_files;
mod tray;
mod updater;
mod window;

// `cfg(dev)` is set by tauri-build when the `tauri/custom-protocol` feature is off: the app then loads
// `build.devUrl` and gives it IPC. `tauri build` turns the feature on. A release build made with plain
// `cargo build --release` would not, and any local process on the dev port would get IPC. Refuse to build one.
#[cfg(all(dev, not(debug_assertions)))]
compile_error!(
    "release builds must be made with `tauri build` (or with the `tauri/custom-protocol` feature)"
);

use desktop_core::{Core, settings};
use tauri::{App, AppHandle, Manager, Wry};

use crate::lifecycle::Lifecycle;
use crate::window::{WindowSettings, WindowTheme};

/// Starts the desktop app. Returns only if it cannot start; otherwise the process ends in the
/// event loop.
pub fn run() {
    logging::init();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "starting");

    let specta = bindings::builder();
    #[cfg(debug_assertions)]
    if let Err(error) = bindings::export(&specta, std::path::Path::new(bindings::BINDINGS_PATH)) {
        tracing::error!(%error, "cannot write the TypeScript bindings");
    }

    let app = tauri::Builder::default()
        // First: a second instance must hand over and exit before anything else starts, above all
        // before it opens the database and tracks every session twice (ADR 0001).
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // The arguments can hold paths: not logged.
            if autostart::launched_by_login(&args) {
                // The OS started a second copy at login. Nobody asked to see the window.
                tracing::info!("another launch, from login; nothing to show");
                return;
            }
            tracing::info!("another launch; showing the window");
            window::show(app);
        }))
        // Used from Rust only: the startup error dialog, the file pickers and the launcher's
        // confirmation. The webview has no `dialog:*` permission (ADR 0014).
        .plugin(tauri_plugin_dialog::init())
        // Used from Rust only ([`autostart`]). The webview has no `autostart:*` permission.
        .plugin(autostart::plugin())
        // Used from Rust only ([`links`]). The webview has no `opener:*` permission.
        .plugin(links::plugin())
        // Used from Rust only ([`updater`]). The webview has no `updater:*` permission.
        .plugin(updater::plugin())
        .manage(Lifecycle::default())
        .manage(links::Links::default())
        .invoke_handler(specta.invoke_handler())
        .on_window_event(window::on_window_event)
        .setup(move |app| {
            specta.mount_events(app)?;
            start(app)?;
            Ok(())
        })
        .build(tauri::generate_context!());

    match app {
        Ok(app) => app.run(|app, event| lifecycle::on_run_event(app, &event)),
        Err(error) => {
            tracing::error!(%error, "Gameplay Time Tracker cannot start");
            logging::flush();
            std::process::exit(1);
        }
    }
}

/// Opens the core (crash recovery runs inside `Core::open`), then [`run_with_core`]. When the
/// database cannot be opened, [`startup::report_failure`] shows the user a dialog from another
/// thread, and either exits or opens a fresh database and continues with [`run_with_core`].
fn start(app: &mut App<Wry>) -> Result<(), Box<dyn std::error::Error>> {
    let db_path = paths::database(app.handle())?;
    tracing::debug!(path = %db_path.display(), "database");
    match startup::open_core(&db_path) {
        Ok(core) => run_with_core(app.handle(), core),
        Err(error) => {
            startup::report_failure(app.handle().clone(), db_path, &error, run_with_core);
            Ok(())
        }
    }
}

/// Starts tracking, and builds the tray and the window, over an open core. On the main thread.
fn run_with_core(app: &AppHandle<Wry>, core: Core) -> Result<(), Box<dyn std::error::Error>> {
    tracing::info!("database opened");
    app.manage(core.clone());
    if let Some(images) = core.assets().store() {
        asset_scope::allow_images(app, images.root());
    }

    let (close_to_tray, start_minimized) = tauri::async_runtime::block_on(async {
        (
            core.settings().get(settings::WINDOW_CLOSE_TO_TRAY).await,
            core.settings().get(settings::STARTUP_START_MINIMIZED).await,
        )
    });
    app.manage(WindowSettings::new(close_to_tray.unwrap_or(true)));
    app.manage(WindowTheme::default());

    // Subscribed before tracking starts, so the forwarder misses no session event.
    let core_events = core.events().subscribe();
    if let Err(error) = tauri::async_runtime::block_on(core.start_tracking()) {
        // The library still works; only tracking is off. The error is in the log.
        tracing::error!(code = %error.code(), ?error, "cannot start tracking");
    }

    tray::create(app)?;
    window::create_main(app, !start_minimized.unwrap_or(false))?;
    events::spawn_forwarder(app.clone(), core_events);
    lifecycle::watch_signals(app.clone());
    updater::schedule_start_check(app.clone());
    Ok(())
}
