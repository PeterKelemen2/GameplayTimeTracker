//! The main window: creation with the navigation lock, showing it, and what closing it does.
//!
//! - Closing the window hides it in the tray when `window.close_to_tray` is on (the default), and
//!   quits otherwise ([ADR 0001]: tracking runs on while the window is hidden).
//! - With `startup.start_minimized` on, the window starts hidden.
//! - **Theme** ([ADR 0017], desktop.md § Themes). The window is created hidden, gets the active
//!   theme's background color and native theme, and only then is shown (unless it starts
//!   minimized), so a light theme never opens with a dark frame.
//!   - The OS color scheme comes from the window's `theme()` and `ThemeChanged` event, never from
//!     the webview, and goes to the core ([`desktop_core::themes::Themes::set_os_scheme`]), which
//!     resolves System mode.
//!   - A pinned theme forces the native theme to its color scheme; System mode forces none.
//!     While a theme is forced, `theme()` reports the forced value, not the OS, so the OS value is
//!     read again each time System mode starts. On Linux the OS setting is app-wide GTK state that
//!     an OS change overrides even while a theme is forced; the shell then sets the forced theme
//!     again.
//!
//! [ADR 0001]: ../../../../docs/decisions/0001-in-process-desktop-core.md
//! [ADR 0017]: ../../../../docs/decisions/0017-built-in-dark-and-light-themes.md

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use desktop_core::Core;
use desktop_core::settings;
use desktop_core::themes::{ColorScheme, ThemeMode};
use tauri::webview::NewWindowResponse;
use tauri::window::Color;
use tauri::{
    AppHandle, Manager, Theme, WebviewWindow, WebviewWindowBuilder, Window, WindowEvent, Wry,
};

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

/// The native theme the shell has forced on the window: `None` follows the OS (System mode).
#[derive(Debug, Default)]
pub(crate) struct WindowTheme {
    forced: Mutex<Option<Theme>>,
}

impl WindowTheme {
    fn forced(&self) -> Option<Theme> {
        *self.forced.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records the forced theme; true when it changed.
    fn replace(&self, theme: Option<Theme>) -> bool {
        let mut forced = self.forced.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *forced, theme) != theme
    }
}

/// The OS theme as the core's color scheme. `Theme` is non-exhaustive: anything else is unknown.
fn scheme_of(theme: Theme) -> Option<ColorScheme> {
    match theme {
        Theme::Light => Some(ColorScheme::Light),
        Theme::Dark => Some(ColorScheme::Dark),
        _ => None,
    }
}

const fn native_theme(scheme: ColorScheme) -> Theme {
    match scheme {
        ColorScheme::Light => Theme::Light,
        ColorScheme::Dark => Theme::Dark,
    }
}

/// The OS color scheme, read from a window that has no forced theme.
fn os_scheme(window: &WebviewWindow<Wry>) -> Option<ColorScheme> {
    match window.theme() {
        Ok(theme) => scheme_of(theme),
        Err(error) => {
            tracing::warn!(%error, "cannot read the OS theme");
            None
        }
    }
}

/// Gives the main window the active theme: its background color, and its native theme (the
/// theme's color scheme when pinned, none in System mode). When System mode starts, the OS scheme
/// is read again and sent to the core, which emits `theme-changed` if that changes the theme; this
/// runs again then, and ends because nothing changes the second time.
pub(crate) async fn apply_theme(app: &AppHandle<Wry>) {
    let (Some(core), Some(state), Some(window)) = (
        app.try_state::<Core>(),
        app.try_state::<WindowTheme>(),
        app.get_webview_window(MAIN_WINDOW_LABEL),
    ) else {
        return;
    };
    let active = match core.themes().active().await {
        Ok(active) => active,
        Err(error) => {
            tracing::warn!(code = %error.code(), %error, "cannot read the active theme");
            return;
        }
    };
    let [r, g, b] = active.background_rgb();
    if let Err(error) = window.set_background_color(Some(Color(r, g, b, 255))) {
        tracing::warn!(%error, "cannot set the window background color");
    }
    let forced = match active.mode {
        ThemeMode::Pinned => Some(native_theme(active.color_scheme)),
        ThemeMode::System => None,
    };
    if !state.replace(forced) {
        return;
    }
    if let Err(error) = window.set_theme(forced) {
        tracing::warn!(%error, "cannot set the window theme");
    }
    if forced.is_none()
        && let Err(error) = core.themes().set_os_scheme(os_scheme(&window)).await
    {
        tracing::warn!(code = %error.code(), %error, "cannot record the OS theme");
    }
}

/// Creates the main window from its `tauri.conf.json` entry (which has `"create": false`), so
/// that the navigation handlers are in place before the webview loads its first page.
///
/// The window is built hidden. The OS theme is read from it and sent to the core, the active
/// theme is applied ([`apply_theme`]), and only then is the window shown, if `visible`.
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

    let window = WebviewWindowBuilder::from_config(app, &config)?
        // Shown below, once it has the theme's colors.
        .visible(false)
        .theme(None)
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

    // On the main thread, before the event loop runs: the window getters and setters run directly.
    if let Some(core) = app.try_state::<Core>() {
        let os = os_scheme(&window);
        tauri::async_runtime::block_on(async {
            if let Err(error) = core.themes().set_os_scheme(os).await {
                tracing::warn!(code = %error.code(), %error, "cannot record the OS theme");
            }
            apply_theme(app).await;
        });
    }
    if visible {
        window.show()?;
    }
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

/// `Builder::on_window_event`: closing the main window hides it, or quits; an OS theme change
/// goes to the core.
pub(crate) fn on_window_event(window: &Window<Wry>, event: &WindowEvent) {
    if window.label() != MAIN_WINDOW_LABEL {
        return;
    }
    match event {
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            on_close_requested(window);
        }
        WindowEvent::ThemeChanged(theme) => on_theme_changed(window, *theme),
        _ => {}
    }
}

/// The window's theme changed: the OS setting changed, or the shell forced a theme.
///
/// - Nothing forced (System mode): the value is the OS setting; the core gets it.
/// - Forced, and the value is the forced one: the shell's own change. Ignored.
/// - Forced, and another value: the OS setting changed and (on Linux) overrode the forced theme.
///   The core records the OS value, and the forced theme is set again.
fn on_theme_changed(window: &Window<Wry>, theme: Theme) {
    let app = window.app_handle();
    let Some(state) = app.try_state::<WindowTheme>() else {
        return;
    };
    let forced = state.forced();
    if forced == Some(theme) {
        return;
    }
    if let Some(forced) = forced
        && let Err(error) = window.set_theme(Some(forced))
    {
        tracing::warn!(%error, "cannot set the window theme again");
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(core) = app.try_state::<Core>()
            && let Err(error) = core.themes().set_os_scheme(scheme_of(theme)).await
        {
            tracing::warn!(code = %error.code(), %error, "cannot record the OS theme");
        }
    });
}

/// Closing the main window hides it, or quits.
fn on_close_requested(window: &Window<Wry>) {
    // The window is never destroyed (the caller prevents the close): hidden, it comes back from
    // the tray; when quitting, it stays (hidden) until the shutdown has written the last session.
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
