//! `backup-progress` events ([ADR 0028] § IPC and events): at most about 4 a second for each
//! operation, and always a last one with `finished: true`.
//!
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::events::{BackupOperation, BackupProgress, EventBus};
use crate::ids::GameId;

/// The least time between two events of one operation.
const INTERVAL: Duration = Duration::from_millis(250);

/// The progress of one operation. Cheap to clone; the clones share the counters. The last clone
/// to drop sends the `finished: true` event if [`finish`](Self::finish) did not.
#[derive(Debug, Clone)]
pub(crate) struct Progress {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    events: EventBus,
    game_id: Option<GameId>,
    operation: BackupOperation,
    total_files: AtomicU64,
    total_bytes: AtomicU64,
    done_files: AtomicU64,
    done_bytes: AtomicU64,
    last: Mutex<Option<Instant>>,
    finished: AtomicBool,
}

impl Progress {
    pub(crate) fn new(
        events: EventBus,
        game_id: Option<GameId>,
        operation: BackupOperation,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                events,
                game_id,
                operation,
                total_files: AtomicU64::new(0),
                total_bytes: AtomicU64::new(0),
                done_files: AtomicU64::new(0),
                done_bytes: AtomicU64::new(0),
                last: Mutex::new(None),
                finished: AtomicBool::new(false),
            }),
        }
    }

    /// Sets the totals, and sends an event when one is due.
    pub(crate) fn set_totals(&self, files: u64, bytes: u64) {
        self.inner.total_files.store(files, Ordering::Relaxed);
        self.inner.total_bytes.store(bytes, Ordering::Relaxed);
        self.tick();
    }

    /// Counts work as done. Sends no event: [`tick`](Self::tick) does.
    pub(crate) fn add(&self, files: u64, bytes: u64) {
        self.inner.done_files.fetch_add(files, Ordering::Relaxed);
        self.inner.done_bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    /// Sends an event if the last one is at least 250 ms old.
    pub(crate) fn tick(&self) {
        if self.inner.finished.load(Ordering::Acquire) {
            return;
        }
        let now = Instant::now();
        {
            let mut last = self
                .inner
                .last
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if last.is_some_and(|last| now.duration_since(last) < INTERVAL) {
                return;
            }
            *last = Some(now);
        }
        self.inner.emit(false);
    }

    /// Sends the `finished: true` event, once.
    pub(crate) fn finish(&self) {
        self.inner.finish();
    }
}

impl Inner {
    fn emit(&self, finished: bool) {
        self.events.emit(BackupProgress {
            game_id: self.game_id,
            operation: self.operation,
            done_files: self.done_files.load(Ordering::Relaxed),
            total_files: self.total_files.load(Ordering::Relaxed),
            done_bytes: self.done_bytes.load(Ordering::Relaxed),
            total_bytes: self.total_bytes.load(Ordering::Relaxed),
            finished,
        });
    }

    fn finish(&self) {
        if !self.finished.swap(true, Ordering::AcqRel) {
            self.emit(true);
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.finish();
    }
}
