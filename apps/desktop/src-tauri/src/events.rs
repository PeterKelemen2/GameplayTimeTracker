//! Core events to the webview (docs/architecture/desktop.md § IPC surface).
//!
//! The core's [`EventBus`](desktop_core::events::EventBus) is internal. One task, the forwarder,
//! reads it and sends each event to the webview as a typed tauri-specta event with the same name
//! and payload. The same task keeps the tray and the window settings current, so all reactions to
//! core events run one at a time, in order.
//!
//! If the forwarder falls behind the bus, the missed events are gone. It then sends
//! [`CoreResync`], after which the UI reads its whole state again (`sessions_active`,
//! `games_list`, `settings_get_all`, `themes_active`), and the shell applies the active theme to
//! the window again.
//!
//! The webview may listen to these events, but it may not emit any: the capability grants
//! `core:event:allow-listen` and `allow-unlisten` only, so a script in the page cannot fake a
//! `session-started`.

use desktop_core::events::{self as core_events, CoreEvent};
use desktop_core::settings;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Wry};
use tauri_specta::{Event, Events, collect_events};
use tokio::sync::broadcast::{self, error::RecvError};

use crate::{autostart, tray, window};

/// `session-started`: a tracked session reached the minimum length and was written.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, Event)]
#[serde(transparent)]
#[specta(transparent)]
#[tauri_specta(event_name = "session-started")]
pub(crate) struct SessionStartedEvent(core_events::SessionStarted);

/// `session-ended`: a running session was closed.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, Event)]
#[serde(transparent)]
#[specta(transparent)]
#[tauri_specta(event_name = "session-ended")]
pub(crate) struct SessionEndedEvent(core_events::SessionEnded);

/// `games-changed`: games, launch configs or process matchers changed.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, Event)]
#[serde(transparent)]
#[specta(transparent)]
#[tauri_specta(event_name = "games-changed")]
pub(crate) struct GamesChangedEvent(core_events::GamesChanged);

/// `settings-changed`: one or more settings changed.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, Event)]
#[serde(transparent)]
#[specta(transparent)]
#[tauri_specta(event_name = "settings-changed")]
pub(crate) struct SettingsChangedEvent(core_events::SettingsChanged);

/// `theme-changed`: the active theme or its document changed. The UI calls `themes_active`.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, Event)]
#[serde(transparent)]
#[specta(transparent)]
#[tauri_specta(event_name = "theme-changed")]
pub(crate) struct ThemeChangedEvent(core_events::ThemeChanged);

/// `assets-changed`: an icon or hero image of a game was written or removed.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, Event)]
#[serde(transparent)]
#[specta(transparent)]
#[tauri_specta(event_name = "assets-changed")]
pub(crate) struct AssetsChangedEvent(core_events::AssetsChanged);

/// `backups-changed`: a game's backup config changed, or a snapshot was created or deleted.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, Event)]
#[serde(transparent)]
#[specta(transparent)]
#[tauri_specta(event_name = "backups-changed")]
pub(crate) struct BackupsChangedEvent(core_events::BackupsChanged);

/// `backup-progress`: how far a snapshot, a restore, a garbage collection or a root move is. At
/// most about 4 a second for each operation, and always a last one with `finished: true`.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, Event)]
#[serde(transparent)]
#[specta(transparent)]
#[tauri_specta(event_name = "backup-progress")]
pub(crate) struct BackupProgressEvent(core_events::BackupProgress);

/// `cloud-sync-changed`: the cloud account's status, the number of waiting changes or the last
/// sync changed. The UI calls `cloud_status`.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, Event)]
#[serde(transparent)]
#[specta(transparent)]
#[tauri_specta(event_name = "cloud-sync-changed")]
pub(crate) struct CloudSyncChangedEvent(core_events::CloudSyncChanged);

/// `core-resync`: events were missed. Reload everything: running sessions, games and settings.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, Event)]
#[tauri_specta(event_name = "core-resync")]
pub(crate) struct CoreResync;

/// Every event, for tauri-specta.
pub(crate) fn collect() -> Events {
    collect_events![
        SessionStartedEvent,
        SessionEndedEvent,
        GamesChangedEvent,
        SettingsChangedEvent,
        ThemeChangedEvent,
        CoreResync,
        AssetsChangedEvent,
        BackupsChangedEvent,
        BackupProgressEvent,
        crate::updater::UpdateStatus,
        CloudSyncChangedEvent,
    ]
}

/// Starts the forwarder. `events` must be subscribed before the tracker starts, so that the first
/// session events are not missed.
pub(crate) fn spawn_forwarder(app: AppHandle<Wry>, mut events: broadcast::Receiver<CoreEvent>) {
    tauri::async_runtime::spawn(async move {
        tray::refresh(&app).await;
        // Here, with the other reactions, so that it never runs at the same time as the one for a
        // `settings-changed` event.
        autostart::sync(&app).await;
        loop {
            match events.recv().await {
                Ok(event) => {
                    emit(&app, &event);
                    react(&app, &event).await;
                }
                Err(RecvError::Lagged(missed)) => {
                    tracing::warn!(missed, "the event forwarder fell behind; the UI reloads");
                    if let Err(error) = CoreResync.emit(&app) {
                        tracing::warn!(%error, "cannot send core-resync");
                    }
                    window::reload_settings(&app).await;
                    window::apply_theme(&app).await;
                    autostart::sync(&app).await;
                    tray::refresh(&app).await;
                }
                Err(RecvError::Closed) => break,
            }
        }
        tracing::debug!("event forwarder stopped");
    });
}

/// Sends one core event to the webview.
fn emit(app: &AppHandle<Wry>, event: &CoreEvent) {
    let result = match event.clone() {
        CoreEvent::SessionStarted(payload) => SessionStartedEvent(payload).emit(app),
        CoreEvent::SessionEnded(payload) => SessionEndedEvent(payload).emit(app),
        CoreEvent::GamesChanged(payload) => GamesChangedEvent(payload).emit(app),
        CoreEvent::SettingsChanged(payload) => SettingsChangedEvent(payload).emit(app),
        CoreEvent::ThemeChanged(payload) => ThemeChangedEvent(payload).emit(app),
        CoreEvent::AssetsChanged(payload) => AssetsChangedEvent(payload).emit(app),
        CoreEvent::BackupsChanged(payload) => BackupsChangedEvent(payload).emit(app),
        CoreEvent::BackupProgress(payload) => BackupProgressEvent(payload).emit(app),
        CoreEvent::CloudSyncChanged(payload) => CloudSyncChangedEvent(payload).emit(app),
    };
    if let Err(error) = result {
        tracing::warn!(event = event.name(), %error, "cannot send an event to the webview");
    }
}

/// What the shell itself does on an event.
async fn react(app: &AppHandle<Wry>, event: &CoreEvent) {
    match event {
        // The tray lists the running games by name.
        CoreEvent::SessionStarted(_) | CoreEvent::SessionEnded(_) | CoreEvent::GamesChanged(_) => {
            tray::refresh(app).await;
        }
        CoreEvent::SettingsChanged(changed) => {
            if changed
                .keys
                .iter()
                .any(|key| key == settings::WINDOW_CLOSE_TO_TRAY.key())
            {
                window::reload_settings(app).await;
            }
            if changed
                .keys
                .iter()
                .any(|key| key == settings::STARTUP_LAUNCH_ON_LOGIN.key())
            {
                autostart::sync(app).await;
            }
        }
        // The native window follows the active theme: its theme and its background color.
        CoreEvent::ThemeChanged(_) => window::apply_theme(app).await,
        CoreEvent::AssetsChanged(_)
        | CoreEvent::BackupsChanged(_)
        | CoreEvent::BackupProgress(_)
        | CoreEvent::CloudSyncChanged(_) => {}
    }
}
