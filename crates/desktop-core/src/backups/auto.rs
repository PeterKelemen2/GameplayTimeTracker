//! The `auto` trigger ([ADR 0028] § Triggers): a snapshot after each `session-ended` of a game
//! whose config has `auto_enabled`, when the session lasted at least `min_session_minutes`.
//!
//! One task listens to the event bus from the start of the core until its shutdown. Each
//! `session-ended` gets a task of its own, which queues for the root lock with
//! [`Admission::Join`](super::lock::Admission::Join): a second auto snapshot of a game joins the
//! one that waits. A failure is logged as a warning with its error code, never with a path, and
//! shows no dialog.
//!
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md

use std::sync::PoisonError;
use std::sync::atomic::Ordering;

use tokio::sync::broadcast::{self, error::RecvError};
use tokio::task::JoinSet;

use super::Backups;
use crate::events::{CoreEvent, SessionEnded};

impl Backups {
    /// Starts the listener of the `auto` trigger on the current tokio runtime. Call it once.
    pub(crate) fn start_auto(&self) {
        let events = self.events.subscribe();
        let task = tokio::spawn(listen(self.clone(), events));
        let previous = self
            .auto
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(task);
        if let Some(previous) = previous {
            previous.abort();
        }
    }

    /// Stops the backups for the shutdown: no new auto snapshot starts, the ones that wait are
    /// dropped, and a snapshot that runs stops before its next file. Its `.tmp` file is removed;
    /// nothing is written to the database.
    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.maintenance.stop();
        if let Some(task) = self
            .auto
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            // Dropping the listener's `JoinSet` aborts every auto snapshot task.
            task.abort();
        }
    }

    /// The auto snapshot after `ended`, with its failure logged.
    async fn auto_snapshot(&self, ended: SessionEnded) {
        match self.snapshot_after_session(&ended).await {
            Ok(Some(created)) => {
                tracing::debug!(snapshot_id = %created.snapshot.id, "auto snapshot created");
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(
                game_id = %ended.game_id,
                code = error.code(),
                "the auto snapshot failed"
            ),
        }
    }
}

async fn listen(backups: Backups, mut events: broadcast::Receiver<CoreEvent>) {
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(CoreEvent::SessionEnded(ended)) => {
                    let backups = backups.clone();
                    tasks.spawn(async move { backups.auto_snapshot(ended).await });
                }
                Ok(_) => {}
                Err(RecvError::Lagged(missed)) => {
                    tracing::warn!(missed, "the auto snapshot trigger missed core events; a session end may get no snapshot");
                }
                Err(RecvError::Closed) => break,
            },
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
        }
    }
}
