//! The tray icon (ADR 0001: the app keeps running in the tray, so tracking continues).
//!
//! Menu: "Show Gameplay Time Tracker", one disabled "Playing: <name>" line per running game, and
//! "Quit". The menu is rebuilt from the database on each session or games event, by the event
//! forwarder (see `events`), so it never drifts from what is stored.
//!
//! A left click shows the window where the platform reports tray clicks (Windows). Linux
//! AppIndicator reports no clicks and always opens the menu, which then has to do everything.

use std::collections::HashMap;

use desktop_core::Core;
use desktop_core::error::CoreResult;
use tauri::menu::{IsMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

use crate::{lifecycle, window};

const TRAY_ID: &str = "main";
const MENU_SHOW: &str = "show";
const MENU_QUIT: &str = "quit";

/// Game names longer than this are cut in the menu.
const MAX_NAME_CHARS: usize = 48;

/// Creates the tray icon with the app icon and a menu without running games.
pub(crate) fn create(app: &AppHandle<Wry>) -> tauri::Result<()> {
    let menu = build_menu(app, &[])?;
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("Gameplay Time Tracker")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            MENU_SHOW => window::show(app),
            MENU_QUIT => lifecycle::quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                window::show(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

/// Rebuilds the menu from the running sessions. Does nothing once the app is quitting: the
/// database is closing then.
pub(crate) async fn refresh(app: &AppHandle<Wry>) {
    if !lifecycle::is_running(app) {
        return;
    }
    let Some(core) = app.try_state::<Core>() else {
        return;
    };
    let playing = match playing(&core).await {
        Ok(playing) => playing,
        Err(error) => {
            tracing::warn!(code = %error.code(), %error, "cannot read the running games for the tray");
            return;
        }
    };
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let result = build_menu(app, &playing).and_then(|menu| tray.set_menu(Some(menu)));
    if let Err(error) = result {
        tracing::warn!(%error, "cannot update the tray menu");
    }
}

/// The names of the games with a running session, in session start order.
async fn playing(core: &Core) -> CoreResult<Vec<String>> {
    let sessions = core.sessions().active().await?;
    if sessions.is_empty() {
        return Ok(Vec::new());
    }
    let names: HashMap<_, _> = core
        .games()
        .list()
        .await?
        .into_iter()
        .map(|game| (game.id, game.name))
        .collect();
    // A deleted game's session is ending right now; leave it out.
    Ok(sessions
        .iter()
        .filter_map(|session| names.get(&session.game_id).cloned())
        .collect())
}

fn build_menu(app: &AppHandle<Wry>, playing: &[String]) -> tauri::Result<Menu<Wry>> {
    let show = MenuItem::with_id(
        app,
        MENU_SHOW,
        "Show Gameplay Time Tracker",
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, MENU_QUIT, "Quit", true, None::<&str>)?;
    let lines = playing
        .iter()
        .map(|name| {
            let text = format!("Playing: {}", menu_text(name));
            MenuItem::new(app, text, false, None::<&str>)
        })
        .collect::<tauri::Result<Vec<_>>>()?;

    let mut items: Vec<&dyn IsMenuItem<Wry>> = vec![&show];
    let separator_top;
    if !lines.is_empty() {
        separator_top = PredefinedMenuItem::separator(app)?;
        items.push(&separator_top);
        items.extend(lines.iter().map(|line| line as &dyn IsMenuItem<Wry>));
    }
    let separator = PredefinedMenuItem::separator(app)?;
    items.push(&separator);
    items.push(&quit);
    Menu::with_items(app, &items)
}

/// A game name as menu text: cut to [`MAX_NAME_CHARS`], with `&` escaped. Menus treat `&` as the
/// mark of a keyboard mnemonic (muda converts it to GTK's `_` on Linux), so "Tom & Jerry" would
/// otherwise lose its `&`.
fn menu_text(name: &str) -> String {
    let mut text: String = name.chars().take(MAX_NAME_CHARS).collect();
    if name.chars().nth(MAX_NAME_CHARS).is_some() {
        text.push('…');
    }
    text.replace('&', "&&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_text_escapes_mnemonics_and_cuts_long_names() {
        assert_eq!(menu_text("Tom & Jerry"), "Tom && Jerry");
        assert_eq!(menu_text("snake_case"), "snake_case");
        let long = "x".repeat(MAX_NAME_CHARS + 10);
        let text = menu_text(&long);
        assert_eq!(text.chars().count(), MAX_NAME_CHARS + 1);
        assert!(text.ends_with('…'));
        assert_eq!(
            menu_text(&"y".repeat(MAX_NAME_CHARS)),
            "y".repeat(MAX_NAME_CHARS)
        );
    }
}
