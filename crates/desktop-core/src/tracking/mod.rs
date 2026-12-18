//! The glue between the [`tracker`](crate::tracker) and the rest of the core
//! (docs/architecture/desktop.md § Tracking).
//!
//! - [`TrackingSink`] is the tracker's [`SessionSink`]: it writes through [`Sessions`] and emits
//!   `session-started` and `session-ended` on the [`EventBus`] once the write succeeded.
//! - [`Tracking`] owns the running tracker. A supervisor task gives it the `tracking.*` settings and
//!   the matcher list at start, and keeps both current from the event bus: `games-changed` reloads
//!   the matchers, `settings-changed` with a `tracking.*` key reloads the settings, and a lagged
//!   receiver reloads both.

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, oneshot, watch};
use tokio::task::JoinHandle;

use crate::error::{CoreError, CoreResult};
use crate::events::{CoreEvent, EventBus};
use crate::games::Games;
use crate::sessions::Sessions;
use crate::settings::{self, Settings};
use crate::tracker::{
    self, Clocks, Matcher, ProcessSource, SessionEnd, SessionHeartbeat, SessionSink, SessionStart,
    SinkError, TrackerConfig, TrackerHandle,
};

/// The prefix of the settings that [`TrackerConfig`] is built from.
const TRACKING_PREFIX: &str = "tracking.";

/// How long the supervisor waits before it tries a failed reload again.
const RELOAD_RETRY: Duration = Duration::from_secs(5);

/// The core's [`SessionSink`].
///
/// The tracker retries an effect that returned an error, and holds back the later effects of that
/// session until it succeeds ([`SessionSink`]). So the sink tells two kinds of error apart:
///
/// - **Internal errors** (database, I/O) can pass: the sink returns them, and the tracker retries.
/// - **Every other error** would fail again on every retry. The sink logs it and reports success,
///   so the effect is dropped and the session's later effects are not blocked forever. This is
///   the case of a start for a game that was deleted after the tracker decided to write it. Its
///   end then finds no session, which is not an error either.
///
/// Every write is idempotent for its session ID ([`Sessions`]), so a retry never writes twice. An
/// event is emitted after each successful write, so a retried write that had already gone through
/// emits its event again. The UI treats a repeated event for a known session ID as no change.
#[derive(Debug, Clone)]
pub(crate) struct TrackingSink {
    sessions: Sessions,
    events: EventBus,
}

impl TrackingSink {
    pub(crate) const fn new(sessions: Sessions, events: EventBus) -> Self {
        Self { sessions, events }
    }
}

/// Splits a write's error into "retry" (`Err`) and "drop" (`Ok`, logged).
fn retry_or_drop(
    error: CoreError,
    effect: &'static str,
    detail: &dyn std::fmt::Debug,
) -> Result<(), SinkError> {
    if error.is_internal() {
        return Err(Box::new(error));
    }
    tracing::warn!(
        effect,
        code = %error.code(),
        %error,
        ?detail,
        "dropping a session write that cannot succeed"
    );
    Ok(())
}

impl SessionSink for TrackingSink {
    async fn start(&self, start: SessionStart) -> Result<(), SinkError> {
        match self
            .sessions
            .start_tracked(
                start.session_id,
                start.game_id,
                start.started_at,
                start.last_activity_at,
            )
            .await
        {
            Ok(session) => {
                self.events.emit(session.started_event());
                Ok(())
            }
            Err(error) => retry_or_drop(error, "start", &start),
        }
    }

    async fn heartbeat(&self, heartbeat: SessionHeartbeat) -> Result<(), SinkError> {
        match self
            .sessions
            .heartbeat(heartbeat.session_id, heartbeat.last_activity_at)
            .await
        {
            Ok(()) => Ok(()),
            Err(error) => retry_or_drop(error, "heartbeat", &heartbeat),
        }
    }

    async fn end(&self, end: SessionEnd) -> Result<(), SinkError> {
        match self.sessions.close(end.session_id, end.ended_at).await {
            Ok(session) => {
                if let Some(event) = session.ended_event() {
                    self.events.emit(event);
                }
                Ok(())
            }
            // The start was dropped (see above), so there is nothing to close.
            Err(CoreError::NotFound { .. }) => {
                tracing::debug!(session_id = %end.session_id, "end of a session that was never written");
                Ok(())
            }
            Err(error) => retry_or_drop(error, "end", &end),
        }
    }
}

/// The tracker's settings, read from the `tracking.*` settings.
pub(crate) async fn load_config(settings: &Settings) -> CoreResult<TrackerConfig> {
    Ok(TrackerConfig {
        poll_interval_ms: settings.get(settings::TRACKING_POLL_INTERVAL_MS).await?,
        heartbeat_interval_s: settings
            .get(settings::TRACKING_HEARTBEAT_INTERVAL_S)
            .await?,
        grace_period_ms: settings.get(settings::TRACKING_GRACE_PERIOD_MS).await?,
        min_session_s: settings.get(settings::TRACKING_MIN_SESSION_S).await?,
    })
}

/// The matchers of the games that are not deleted.
pub(crate) async fn load_matchers(games: &Games) -> CoreResult<Vec<Matcher>> {
    Ok(games
        .active_matchers()
        .await?
        .into_iter()
        .map(|(game_id, kind, value)| Matcher {
            game_id,
            kind,
            value,
        })
        .collect())
}

/// The running tracker and the supervisor that keeps its settings and matchers current.
#[derive(Debug)]
pub(crate) struct Tracking {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
    /// Progress counters that tests wait on.
    #[cfg_attr(not(test), expect(dead_code, reason = "only tests read it"))]
    probe: Probe,
}

/// How far the tracker has got, for tests.
#[derive(Debug, Clone)]
#[cfg_attr(not(test), expect(dead_code, reason = "only tests read it"))]
pub(crate) struct Probe {
    /// Reloads that the supervisor has handed to the tracker.
    pub(crate) reloads: watch::Receiver<u64>,
    /// Polls the tracker has finished ([`TrackerHandle::polls`]).
    pub(crate) polls: watch::Receiver<u64>,
}

/// What the supervisor needs to read the settings and matchers again.
struct Sources {
    settings: Settings,
    games: Games,
}

impl Tracking {
    /// Reads the settings and the matchers, starts the tracker on the current tokio runtime and
    /// starts the supervisor.
    pub(crate) async fn start<P, C>(
        source: P,
        clocks: C,
        sessions: Sessions,
        settings: Settings,
        games: Games,
        events: EventBus,
    ) -> CoreResult<Self>
    where
        P: ProcessSource,
        C: Clocks,
    {
        // Subscribe before the first read, so that no change between the read and the
        // subscription is missed.
        let receiver = events.subscribe();
        let config = load_config(&settings).await?;
        let matchers = load_matchers(&games).await?;
        tracing::info!(
            poll_interval_ms = config.poll_interval_ms,
            matchers = matchers.len(),
            "tracking started"
        );
        // The manual-session check reads `now` from the tracker's own clock (ADR 0025).
        let clocks = Arc::new(clocks);
        sessions.use_clocks(clocks.clone());
        let unwritten = sessions.unwritten().clone();
        let handle = tracker::spawn(
            source,
            clocks,
            TrackingSink::new(sessions, events),
            config,
            matchers,
            unwritten,
        );
        let (stop, stop_rx) = oneshot::channel();
        let (reloads_tx, reloads) = watch::channel(0);
        let probe = Probe {
            reloads,
            polls: handle.polls(),
        };
        let task = tokio::spawn(supervise(
            handle,
            receiver,
            stop_rx,
            Sources { settings, games },
            reloads_tx,
        ));
        Ok(Self { stop, task, probe })
    }

    #[cfg(test)]
    pub(crate) fn probe(&self) -> Probe {
        self.probe.clone()
    }

    /// Stops the tracker and returns once its final effects were applied: every running session
    /// is ended and written (or its failure logged).
    pub(crate) async fn stop(self) {
        let _ = self.stop.send(());
        if let Err(error) = self.task.await {
            tracing::error!(%error, "the tracking supervisor failed");
        }
        tracing::info!("tracking stopped");
    }
}

/// Keeps the tracker's settings and matchers current until it is told to stop, then stops the
/// tracker.
async fn supervise(
    handle: TrackerHandle,
    mut events: broadcast::Receiver<CoreEvent>,
    mut stop: oneshot::Receiver<()>,
    sources: Sources,
    reloads: watch::Sender<u64>,
) {
    let mut reload_config = false;
    let mut reload_matchers = false;
    loop {
        if reload_matchers {
            match load_matchers(&sources.games).await {
                Ok(matchers) => {
                    handle.set_matchers(matchers);
                    reload_matchers = false;
                    reloads.send_modify(|n| *n += 1);
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot read the matchers; the tracker keeps the old ones for now");
                }
            }
        }
        if reload_config {
            match load_config(&sources.settings).await {
                Ok(config) => {
                    handle.set_config(config);
                    reload_config = false;
                    reloads.send_modify(|n| *n += 1);
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot read the tracking settings; the tracker keeps the old ones for now");
                }
            }
        }
        let retry = reload_config || reload_matchers;
        tokio::select! {
            biased;
            // A dropped sender (the core is gone) stops the tracker too.
            _ = &mut stop => break,
            event = events.recv() => match event {
                Ok(CoreEvent::GamesChanged(_)) => reload_matchers = true,
                Ok(CoreEvent::SettingsChanged(changed)) => {
                    if changed.keys.iter().any(|key| key.starts_with(TRACKING_PREFIX)) {
                        reload_config = true;
                    }
                }
                Ok(
                    CoreEvent::SessionStarted(_)
                    | CoreEvent::SessionEnded(_)
                    | CoreEvent::ThemeChanged(_)
                    | CoreEvent::AssetsChanged(_)
                    | CoreEvent::BackupsChanged(_)
                    | CoreEvent::BackupProgress(_)
                    | CoreEvent::CloudSyncChanged(_),
                ) => {}
                Err(RecvError::Lagged(missed)) => {
                    tracing::info!(missed, "tracking missed core events; reloading its settings and matchers");
                    reload_config = true;
                    reload_matchers = true;
                }
                Err(RecvError::Closed) => break,
            },
            () = tokio::time::sleep(RELOAD_RETRY), if retry => {}
        }
    }
    handle.stop().await;
}
