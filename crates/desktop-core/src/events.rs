//! The core's internal event bus. The Tauri shell subscribes and forwards each event to the webview
//! (docs/architecture/desktop.md § IPC surface).
//!
//! The payloads match the events table in desktop.md. A later milestone adds `sync-status`.

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::cloud::AccountStatus;
use crate::ids::{GameId, SessionId, ThemeProfileId};
use crate::model::Timestamp;
use crate::themes::{ColorScheme, ThemeMode};

/// How many events the bus keeps for a subscriber that has not read them yet. Events are rare (a few
/// per session or per user action), so a subscriber lags only if it stops reading.
pub const DEFAULT_CAPACITY: usize = 256;

/// `session-started`: a tracked session reached the minimum length and was written ([ADR 0013]).
///
/// [ADR 0013]: ../../docs/decisions/0013-sessions-written-at-minimum-length.md
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct SessionStarted {
    pub session_id: SessionId,
    pub game_id: GameId,
    pub started_at: Timestamp,
}

/// `session-ended`: a running session was closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct SessionEnded {
    pub session_id: SessionId,
    pub game_id: GameId,
    pub started_at: Timestamp,
    pub ended_at: Timestamp,
}

/// `games-changed`: games, launch configs or process matchers changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct GamesChanged {
    pub game_ids: Vec<GameId>,
}

/// `settings-changed`: one or more settings changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct SettingsChanged {
    pub keys: Vec<String>,
}

/// `theme-changed`: the active theme, or the document it resolves to, changed: a theme was pinned
/// or System mode chosen, the pinned theme was edited or deleted, or the OS color scheme changed in
/// System mode. The UI then calls `themes_active`; the shell sets the native window theme.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ThemeChanged {
    pub mode: ThemeMode,
    /// The theme now shown.
    pub resolved_id: ThemeProfileId,
    pub color_scheme: ColorScheme,
}

/// `assets-changed`: an icon or hero image of the game was written or removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct AssetsChanged {
    pub game_id: GameId,
}

/// `backups-changed`: a game's backup config changed, or a snapshot of the game was created or
/// deleted ([ADR 0028]).
///
/// [ADR 0028]: ../../docs/decisions/0028-save-snapshots-and-restore.md
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct BackupsChanged {
    pub game_id: GameId,
}

/// What a `backup-progress` event is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum BackupOperation {
    Snapshot,
    Restore,
    Gc,
    Move,
}

/// `backup-progress`: how far a snapshot, a restore, a garbage collection or a root move is
/// ([ADR 0028] § IPC and events). At most about 4 a second for each operation, and always a last
/// one with `finished: true`.
///
/// [ADR 0028]: ../../docs/decisions/0028-save-snapshots-and-restore.md
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct BackupProgress {
    /// `None` for `gc` and `move`.
    pub game_id: Option<GameId>,
    pub operation: BackupOperation,
    pub done_files: u64,
    pub total_files: u64,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub finished: bool,
}

/// `cloud-sync-changed`: the cloud account's status, the number of waiting changes or the last
/// sync changed ([ADR 0047] § Events and the UI). `status` is `None` when there is no account.
/// The UI then calls `cloud_status`.
///
/// [ADR 0047]: ../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct CloudSyncChanged {
    pub status: Option<AccountStatus>,
    /// The outbox rows that wait.
    pub pending: u32,
    pub last_synced_at: Option<Timestamp>,
    /// Why the sync worker paused (a version mismatch, for example). Set by the worker.
    pub paused_reason: Option<String>,
    /// The last error of a sync run, as a code. Set by the worker.
    pub last_error: Option<String>,
}

/// An event from the core. In JSON: `{ "event": "session-started", "payload": { … } }`. The
/// `event` value is the IPC event name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "event", content = "payload", rename_all = "kebab-case")]
pub enum CoreEvent {
    SessionStarted(SessionStarted),
    SessionEnded(SessionEnded),
    GamesChanged(GamesChanged),
    SettingsChanged(SettingsChanged),
    ThemeChanged(ThemeChanged),
    AssetsChanged(AssetsChanged),
    BackupsChanged(BackupsChanged),
    BackupProgress(BackupProgress),
    CloudSyncChanged(CloudSyncChanged),
}

impl CoreEvent {
    /// The IPC event name, as in the desktop.md events table.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::SessionStarted(_) => "session-started",
            Self::SessionEnded(_) => "session-ended",
            Self::GamesChanged(_) => "games-changed",
            Self::SettingsChanged(_) => "settings-changed",
            Self::ThemeChanged(_) => "theme-changed",
            Self::AssetsChanged(_) => "assets-changed",
            Self::BackupsChanged(_) => "backups-changed",
            Self::BackupProgress(_) => "backup-progress",
            Self::CloudSyncChanged(_) => "cloud-sync-changed",
        }
    }
}

impl From<SessionStarted> for CoreEvent {
    fn from(payload: SessionStarted) -> Self {
        Self::SessionStarted(payload)
    }
}

impl From<SessionEnded> for CoreEvent {
    fn from(payload: SessionEnded) -> Self {
        Self::SessionEnded(payload)
    }
}

impl From<GamesChanged> for CoreEvent {
    fn from(payload: GamesChanged) -> Self {
        Self::GamesChanged(payload)
    }
}

impl From<SettingsChanged> for CoreEvent {
    fn from(payload: SettingsChanged) -> Self {
        Self::SettingsChanged(payload)
    }
}

impl From<ThemeChanged> for CoreEvent {
    fn from(payload: ThemeChanged) -> Self {
        Self::ThemeChanged(payload)
    }
}

impl From<AssetsChanged> for CoreEvent {
    fn from(payload: AssetsChanged) -> Self {
        Self::AssetsChanged(payload)
    }
}

impl From<BackupsChanged> for CoreEvent {
    fn from(payload: BackupsChanged) -> Self {
        Self::BackupsChanged(payload)
    }
}

impl From<BackupProgress> for CoreEvent {
    fn from(payload: BackupProgress) -> Self {
        Self::BackupProgress(payload)
    }
}

impl From<CloudSyncChanged> for CoreEvent {
    fn from(payload: CloudSyncChanged) -> Self {
        Self::CloudSyncChanged(payload)
    }
}

/// A broadcast bus for [`CoreEvent`]s. Cheap to clone; all clones share one channel.
///
/// # Lagging subscribers
///
/// The channel keeps the last [`DEFAULT_CAPACITY`] events. A subscriber that falls further behind
/// gets [`broadcast::error::RecvError::Lagged`] with the number of events it missed, and then
/// continues with the oldest event still kept. The missed events are gone, so the subscriber must
/// not try to replay them. It must treat its view as stale and read the current state again:
/// running sessions (`sessions_active`), games and settings (`settings_get_all`). The Tauri shell
/// does this by sending the webview a "resync" signal, after which the UI reloads its state.
///
/// [`broadcast::error::RecvError::Closed`] means that the core was dropped: stop listening.
///
/// # The outbox signal
///
/// Next to the events, the bus carries one internal signal that never reaches the webview: "an
/// outbox row was written" ([`outbox_written`](Self::outbox_written)). Every write that queues
/// cloud work calls it after its transaction commits, and the sync worker waits on it ([ADR
/// 0047] § The worker: an outbox write triggers a run, debounced 5 s). A signal with nobody
/// waiting is kept until the worker next waits, so none is lost; several coalesce into one.
///
/// [ADR 0047]: ../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
#[derive(Debug, Clone)]
pub struct EventBus {
    sender: broadcast::Sender<CoreEvent>,
    outbox: std::sync::Arc<tokio::sync::Notify>,
}

impl EventBus {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let (sender, _) = broadcast::channel(capacity.max(1));
        Self {
            sender,
            outbox: std::sync::Arc::default(),
        }
    }

    /// Tells the sync worker that outbox rows may have been written. Call it after the commit of
    /// the transaction that wrote them; a call when nothing was written costs one local check.
    pub fn outbox_written(&self) {
        self.outbox.notify_one();
    }

    /// The signal that [`outbox_written`](Self::outbox_written) raises, for the sync worker.
    pub(crate) fn outbox_signal(&self) -> std::sync::Arc<tokio::sync::Notify> {
        std::sync::Arc::clone(&self.outbox)
    }

    /// Sends an event to every current subscriber. An event with no subscriber is dropped, which is
    /// normal (for example before the window opens).
    pub fn emit(&self, event: impl Into<CoreEvent>) {
        let event = event.into();
        tracing::debug!(event = event.name(), "core event");
        // `send` fails only when there is no subscriber.
        let _ = self.sender.send(event);
    }

    /// A new subscriber, which receives every event sent after this call.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.sender.subscribe()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY)
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::broadcast::error::RecvError;

    use super::*;

    #[test]
    fn events_serialize_with_the_ipc_name_and_payload() {
        let session_id = SessionId::from_uuid(uuid::Uuid::nil());
        let game_id = GameId::from_uuid(uuid::Uuid::nil());
        let event = CoreEvent::from(SessionEnded {
            session_id,
            game_id,
            started_at: 1,
            ended_at: 2,
        });
        let json = serde_json::to_value(&event).unwrap_or_default();
        assert_eq!(
            json,
            serde_json::json!({
                "event": "session-ended",
                "payload": {
                    "session_id": "00000000-0000-0000-0000-000000000000",
                    "game_id": "00000000-0000-0000-0000-000000000000",
                    "started_at": 1,
                    "ended_at": 2,
                },
            })
        );
        assert_eq!(json["event"], event.name());

        let event = CoreEvent::from(SettingsChanged {
            keys: vec!["ui.layout".into()],
        });
        let json = serde_json::to_value(&event).unwrap_or_default();
        assert_eq!(json["event"], "settings-changed");
        assert_eq!(event.name(), "settings-changed");
        assert_eq!(
            CoreEvent::from(GamesChanged { game_ids: vec![] }).name(),
            "games-changed"
        );

        let event = CoreEvent::from(ThemeChanged {
            mode: ThemeMode::System,
            resolved_id: ThemeProfileId::from_uuid(uuid::Uuid::nil()),
            color_scheme: ColorScheme::Light,
        });
        let json = serde_json::to_value(&event).unwrap_or_default();
        assert_eq!(
            json,
            serde_json::json!({
                "event": "theme-changed",
                "payload": {
                    "mode": "system",
                    "resolved_id": "00000000-0000-0000-0000-000000000000",
                    "color_scheme": "light",
                },
            })
        );
        assert_eq!(event.name(), "theme-changed");
        let event = CoreEvent::from(AssetsChanged { game_id });
        let json = serde_json::to_value(&event).unwrap_or_default();
        assert_eq!(json["event"], "assets-changed");
        assert_eq!(json["event"], event.name());
        assert_eq!(
            json["payload"]["game_id"],
            "00000000-0000-0000-0000-000000000000"
        );
        let event = CoreEvent::from(BackupsChanged { game_id });
        let json = serde_json::to_value(&event).unwrap_or_default();
        assert_eq!(
            json,
            serde_json::json!({
                "event": "backups-changed",
                "payload": { "game_id": "00000000-0000-0000-0000-000000000000" },
            })
        );
        assert_eq!(json["event"], event.name());
        let event = CoreEvent::from(BackupProgress {
            game_id: None,
            operation: BackupOperation::Gc,
            done_files: 1,
            total_files: 2,
            done_bytes: 3,
            total_bytes: 4,
            finished: false,
        });
        let json = serde_json::to_value(&event).unwrap_or_default();
        assert_eq!(json["event"], "backup-progress");
        assert_eq!(json["event"], event.name());
        assert_eq!(json["payload"]["operation"], "gc");
        assert_eq!(json["payload"]["game_id"], serde_json::Value::Null);
        let event = CoreEvent::from(CloudSyncChanged {
            status: Some(AccountStatus::NeedsReauth),
            pending: 3,
            last_synced_at: None,
            paused_reason: None,
            last_error: None,
        });
        let json = serde_json::to_value(&event).unwrap_or_default();
        assert_eq!(
            json,
            serde_json::json!({
                "event": "cloud-sync-changed",
                "payload": {
                    "status": "needs_reauth",
                    "pending": 3,
                    "last_synced_at": null,
                    "paused_reason": null,
                    "last_error": null,
                },
            })
        );
        assert_eq!(json["event"], event.name());
    }

    #[tokio::test]
    async fn subscribers_receive_events_sent_after_they_subscribe() {
        let bus = EventBus::default();
        bus.emit(GamesChanged { game_ids: vec![] }); // no subscriber yet: dropped
        let mut rx = bus.subscribe();
        let event = SettingsChanged {
            keys: vec!["ui.layout".into()],
        };
        bus.emit(event.clone());
        assert_eq!(
            rx.recv().await.ok(),
            Some(CoreEvent::SettingsChanged(event))
        );
    }

    #[tokio::test]
    async fn a_lagging_subscriber_is_told_how_many_events_it_missed() {
        let bus = EventBus::new(2);
        let mut rx = bus.subscribe();
        for i in 0..3 {
            bus.emit(SettingsChanged {
                keys: vec![i.to_string()],
            });
        }
        assert!(matches!(rx.recv().await, Err(RecvError::Lagged(1))));
        assert!(rx.recv().await.is_ok());
    }
}
