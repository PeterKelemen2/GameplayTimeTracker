//! One operation at a time on the backups root ([ADR 0028] § One operation at a time).
//!
//! Snapshots, restores, garbage collection and root moves take one lock. There is one root at a
//! time (a move changes it under this lock), and the app runs as a single instance, so one
//! in-process lock is enough.
//!
//! - Waiting operations get the lock in the order they asked for it (`tokio`'s mutex is fair).
//! - For each game and kind, at most one operation waits. A second request of the same kind for
//!   the same game either fails with `backups.busy` ([`Admission::Refuse`], for IPC requests) or
//!   joins the one that waits ([`Admission::Join`], for auto snapshots and the daily GC). A
//!   refused request also fails while one of its kind runs. A script therefore cannot fill the
//!   queue.
//! - A joining request queues behind one that already runs, as long as none of its kind waits:
//!   the running one may have read the files before the session that asks for this one ended.
//! - A request whose future is dropped while it waits leaves the queue, and frees its place.
//!
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};

use tokio::sync::{Mutex, OwnedMutexGuard};

use super::BackupFailure;
use crate::error::{CoreError, CoreResult};
use crate::ids::GameId;

/// What an operation does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum OperationKind {
    Snapshot,
    Restore,
    Gc,
    Move,
    /// Purging a deleted game (ADR 0050): its snapshot rows go, so no snapshot, restore or GC of
    /// the root may run meanwhile.
    Purge,
    /// No operation: the updater waits until none runs, and holds the lock while the app shuts
    /// down and installs ([`super::Backups::wait_for_idle`]).
    Update,
}

/// The game and kind of an operation: at most one of each waits. `game` is `None` for GC, moves
/// and the updater's wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct OperationKey {
    pub(crate) game: Option<GameId>,
    pub(crate) kind: OperationKind,
}

impl OperationKey {
    pub(crate) const fn game(game: GameId, kind: OperationKind) -> Self {
        Self {
            game: Some(game),
            kind,
        }
    }

    pub(crate) const fn global(kind: OperationKind) -> Self {
        Self { game: None, kind }
    }
}

/// What a request does when another one of its key is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admission {
    /// Fail with `backups.busy` when one of the key waits or runs. For IPC requests.
    Refuse,
    /// Join the one that waits (the request then does nothing), or queue behind the one that
    /// runs. For auto snapshots and the daily GC.
    Join,
}

/// The state of one key.
#[derive(Debug, Default, Clone, Copy)]
struct Slot {
    waiting: bool,
    running: bool,
}

/// The lock of the backups root. Cheap to clone: all clones share one lock.
#[derive(Debug, Clone, Default)]
pub(crate) struct OperationLock {
    lock: Arc<Mutex<()>>,
    slots: Arc<StdMutex<HashMap<OperationKey, Slot>>>,
}

/// What [`OperationLock::acquire`] got.
#[derive(Debug)]
pub(crate) enum Acquired {
    /// The lock: the operation runs until the guard drops.
    Run(OperationGuard),
    /// Another request of the same key waits; this one joined it and does nothing.
    Joined,
}

impl OperationLock {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn slots(&self) -> std::sync::MutexGuard<'_, HashMap<OperationKey, Slot>> {
        // The map is consistent after every statement, so a panic elsewhere leaves it usable.
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for the lock, in order. See the module documentation for `admission`.
    ///
    /// # Errors
    ///
    /// `backups.busy` for [`Admission::Refuse`] when an operation of the key waits or runs.
    pub(crate) async fn acquire(
        &self,
        key: OperationKey,
        admission: Admission,
    ) -> CoreResult<Acquired> {
        {
            let mut slots = self.slots();
            let slot = slots.entry(key).or_default();
            match admission {
                Admission::Refuse if slot.waiting || slot.running => {
                    return Err(CoreError::from(BackupFailure::Busy));
                }
                Admission::Join if slot.waiting => return Ok(Acquired::Joined),
                _ => slot.waiting = true,
            }
        }
        // Clears `waiting` if this future is dropped before it gets the lock.
        let waiting = Waiting {
            lock: self,
            key,
            done: false,
        };
        let guard = Arc::clone(&self.lock).lock_owned().await;
        waiting.into_running();
        Ok(Acquired::Run(OperationGuard {
            _guard: guard,
            slots: Arc::clone(&self.slots),
            key,
        }))
    }

    /// Whether an operation of the key waits or runs.
    #[cfg(test)]
    pub(crate) fn is_pending(&self, key: OperationKey) -> bool {
        self.slots()
            .get(&key)
            .is_some_and(|slot| slot.waiting || slot.running)
    }
}

/// A request that waits for the lock.
struct Waiting<'a> {
    lock: &'a OperationLock,
    key: OperationKey,
    done: bool,
}

impl Waiting<'_> {
    /// The request got the lock: it no longer waits, it runs.
    fn into_running(mut self) {
        let mut slots = self.lock.slots();
        let slot = slots.entry(self.key).or_default();
        slot.waiting = false;
        slot.running = true;
        self.done = true;
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let mut slots = self.lock.slots();
        if let Some(slot) = slots.get_mut(&self.key) {
            slot.waiting = false;
            if !slot.running {
                slots.remove(&self.key);
            }
        }
    }
}

/// The root lock, held by one operation. Dropping it lets the next waiting operation run.
#[derive(Debug)]
pub(crate) struct OperationGuard {
    _guard: OwnedMutexGuard<()>,
    slots: Arc<StdMutex<HashMap<OperationKey, Slot>>>,
    key: OperationKey,
}

impl Drop for OperationGuard {
    fn drop(&mut self) {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(slot) = slots.get_mut(&self.key) {
            slot.running = false;
            if !slot.waiting {
                slots.remove(&self.key);
            }
        }
    }
}
