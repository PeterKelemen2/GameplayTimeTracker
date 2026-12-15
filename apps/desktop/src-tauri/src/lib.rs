//! Tauri shell: wires `desktop-core` to the desktop UI.
//!
//! M0 has no commands and no core. It opens the main window with the navigation lock from
//! [`navigation`] (docs/architecture/desktop.md § Webview hardening).

mod navigation;

// `cfg(dev)` is set by tauri-build when the `tauri/custom-protocol` feature is off: the app then loads
// `build.devUrl` and gives it IPC. `tauri build` turns the feature on. A release build made with plain
// `cargo build --release` would not, and any local process on the dev port would get IPC. Refuse to build one.
#[cfg(all(dev, not(debug_assertions)))]
compile_error!(
    "release builds must be made with `tauri build` (or with the `tauri/custom-protocol` feature)"
);

use tauri::webview::NewWindowResponse;
use tauri::{App, WebviewWindowBuilder};

use crate::navigation::{NavigationPolicy, Origin};

/// Label of the main window. capabilities/main.json grants permissions to this label only.
const MAIN_WINDOW_LABEL: &str = "main";

/// Starts the desktop app. Returns when the app exits.
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            create_main_window(app)?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("failed to run Gameplay Time Tracker");
}

/// Creates the main window from its `tauri.conf.json` entry (which has `"create": false`), so
/// that the navigation handlers are in place before the webview loads its first page.
fn create_main_window(app: &App) -> Result<(), Box<dyn std::error::Error>> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == MAIN_WINDOW_LABEL)
        .ok_or("tauri.conf.json has no `main` window")?
        .clone();

    // Tauri loads `build.devUrl` exactly when `is_dev()` is true (built without the
    // `custom-protocol` feature, which `tauri build` turns on), so only then is it allowed.
    let dev_url = if tauri::is_dev() {
        app.config().build.dev_url.as_ref()
    } else {
        None
    };
    let policy = NavigationPolicy::new(Origin::app(cfg!(windows)), dev_url);

    WebviewWindowBuilder::from_config(app.handle(), &config)?
        .on_navigation(move |url| {
            let allowed = policy.allows(url);
            if !allowed {
                eprintln!("blocked navigation to {url}");
            }
            allowed
        })
        // `window.open` and `target="_blank"` links. External links go through the opener
        // plugin (M1+), never through a webview window.
        .on_new_window(|url, _features| {
            eprintln!("blocked new window for {url}");
            NewWindowResponse::Deny
        })
        .build()?;
    Ok(())
}
