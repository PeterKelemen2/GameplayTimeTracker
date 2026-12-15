//! The main window: creation with the navigation lock, showing it, and what closing it does.
//!
//! - Closing the window hides it in the tray when `window.close_to_tray` is on (the default), and
//!   quits otherwise ([ADR 0001]: tracking runs on while the window is hidden).
//! - With `startup.start_minimized` on, the window starts hidden.
//!
//! [ADR 0001]: ../../../../docs/decisions/0001-in-process-desktop-core.md

use std::sync::atomic::{AtomicBool, Ordering};

use desktop_core::Core;
use desktop_core::settings;
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Manager, WebviewWindowBuilder, Window, WindowEvent, Wry};

use crate::lifecycle;
use crate::navigation::{NavigationPolicy, Origin};

/// Label of the main window. capabilities/main.json grants permissions to this label only.
pub(crate) const MAIN_WINDOW_LABEL: &str = "main";

/// The window settings that a synchronous window event needs, kept current from
/// `settings-changed` by the event forwarder.
#[derive(Debug)]
pub(crate) struct WindowSettings {
    close_to_tray: AtomicBool,
}

impl WindowSettings {
    pub(crate) fn new(close_to_tray: bool) -> Self {
        Self {
            close_to_tray: AtomicBool::new(close_to_tray),
        }
    }
}

/// Reads `window.close_to_tray` again (on `settings-changed`, or after missed events).
pub(crate) async fn reload_settings(app: &AppHandle<Wry>) {
    let (Some(core), Some(state)) = (app.try_state::<Core>(), app.try_state::<WindowSettings>())
    else {
        return;
    };
    match core.settings().get(settings::WINDOW_CLOSE_TO_TRAY).await {
        Ok(value) => state.close_to_tray.store(value, Ordering::Relaxed),
        Err(error) => {
            tracing::warn!(code = %error.code(), %error, "cannot read window.close_to_tray")
        }
    }
}

/// Creates the main window from its `tauri.conf.json` entry (which has `"create": false`), so
/// that the navigation handlers are in place before the webview loads its first page.
pub(crate) fn create_main(app: &AppHandle<Wry>, visible: bool) -> tauri::Result<()> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == MAIN_WINDOW_LABEL)
        .cloned()
        .ok_or_else(|| startup_error("tauri.conf.json has no `main` window"))?;

    // Tauri loads `build.devUrl` exactly when `is_dev()` is true (built without the
    // `custom-protocol` feature, which `tauri build` turns on), so only then is it allowed.
    let dev_url = if tauri::is_dev() {
        app.config().build.dev_url.as_ref()
    } else {
        None
    };
    let policy = NavigationPolicy::new(Origin::app(cfg!(windows)), dev_url);

    WebviewWindowBuilder::from_config(app, &config)?
        .visible(visible)
        .on_navigation(move |url| {
            let allowed = policy.allows(url);
            if !allowed {
                // The full URL can hold a path: debug only.
                tracing::warn!(scheme = url.scheme(), "blocked navigation");
                tracing::debug!(%url, "blocked navigation");
            }
            allowed
        })
        // `window.open` and `target="_blank"` links. External links go through the opener
        // plugin (later milestone), never through a webview window.
        .on_new_window(|url, _features| {
            tracing::warn!(scheme = url.scheme(), "blocked new window");
            tracing::debug!(%url, "blocked new window");
            NewWindowResponse::Deny
        })
        .build()?;
    Ok(())
}

/// A startup bug as a `tauri::Error`, which has no plain-message variant.
fn startup_error(message: &'static str) -> tauri::Error {
    tauri::Error::from(std::io::Error::other(message))
}

/// Shows, un-minimizes and focuses the main window (tray menu, tray click, second launch).
pub(crate) fn show(app: &AppHandle<Wry>) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
        return;
    };
    let result = window
        .unminimize()
        .and_then(|()| window.show())
        .and_then(|()| window.set_focus());
    if let Err(error) = result {
        tracing::warn!(%error, "cannot show the main window");
    }
}

/// `Builder::on_window_event`: closing the main window hides it, or quits.
pub(crate) fn on_window_event(window: &Window<Wry>, event: &WindowEvent) {
    let WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    if window.label() != MAIN_WINDOW_LABEL {
        return;
    }
    // The window is never destroyed: hidden, it comes back from the tray; when quitting, it
    // stays (hidden) until the shutdown has written the last session.
    api.prevent_close();
    if let Err(error) = window.hide() {
        tracing::warn!(%error, "cannot hide the main window");
    }
    let app = window.app_handle();
    let close_to_tray = app
        .try_state::<WindowSettings>()
        .is_none_or(|state| state.close_to_tray.load(Ordering::Relaxed));
    if close_to_tray {
        tracing::debug!("main window hidden in the tray");
    } else {
        lifecycle::quit(app);
    }
}
