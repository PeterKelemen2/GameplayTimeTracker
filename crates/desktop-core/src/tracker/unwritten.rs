//! The tracker's sessions that the database does not fully hold yet ([ADR 0025]).
//!
//! The core shares one [`UnwrittenSessions`] list with the tracker. The tracker only publishes it;
//! the core reads it to check a manual session for overlaps. The protocol:
//!
//! - In each poll, the tracker takes the lock, reads the wall clock, runs the state machine and
//!   updates the list, then releases the lock. A session enters the list in the poll that starts
//!   it, with `ended_at = None`. When the state machine ends it, `ended_at` is set.
//! - A session leaves the list only after its end was written, or when the state machine drops it
//!   as too short. A start or an end that waits in the retry queue keeps it in the list.
//! - A reader takes the same lock, reads its own `now`, copies what it needs and releases the lock.
//!
//! The lock is a `std::sync::Mutex` and is never held across an `.await`. Neither side holds it
//! for longer than one state machine step.
//!
//! [ADR 0025]: ../../../docs/decisions/0025-manual-sessions-and-session-deletion.md

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::ids::{GameId, SessionId};
use crate::model::Timestamp;

use super::machine::{Effect, SessionMachine};

/// A session of the tracker that has no row with its end yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnwrittenSession {
    pub session_id: SessionId,
    pub game_id: GameId,
    pub started_at: Timestamp,
    /// `None` while the session runs. Set when the state machine ends it; the session stays in
    /// the list until the end is written.
    pub ended_at: Option<Timestamp>,
}

/// The shared list. Cheap to clone: clones share the list.
#[derive(Debug, Clone, Default)]
pub struct UnwrittenSessions {
    inner: Arc<Mutex<Vec<UnwrittenSession>>>,
}

impl UnwrittenSessions {
    /// Takes the lock. Do not hold the guard across an `.await`.
    pub fn lock(&self) -> MutexGuard<'_, Vec<UnwrittenSession>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A copy of the list.
    #[must_use]
    pub fn snapshot(&self) -> Vec<UnwrittenSession> {
        self.lock().clone()
    }
}

/// Brings the list up to date after a step of the state machine that produced `effects`. Call it
/// with the lock held, in the same critical section as the step.
///
/// - an `End` sets `ended_at` of its session
/// - a session that is gone from the machine without an `End` was dropped as too short: removed
/// - a session the machine runs and the list does not have is added
pub(super) fn record_step(
    list: &mut Vec<UnwrittenSession>,
    machine: &SessionMachine,
    effects: &[Effect],
) {
    for effect in effects {
        if let Effect::End(end) = effect {
            match list.iter_mut().find(|u| u.session_id == end.session_id) {
                Some(entry) => entry.ended_at = Some(end.ended_at),
                None => list.push(UnwrittenSession {
                    session_id: end.session_id,
                    game_id: end.game_id,
                    started_at: end.started_at,
                    ended_at: Some(end.ended_at),
                }),
            }
        }
    }
    list.retain(|u| {
        u.ended_at.is_some() || machine.running().any(|r| r.session_id == u.session_id)
    });
    for running in machine.running() {
        if !list.iter().any(|u| u.session_id == running.session_id) {
            list.push(UnwrittenSession {
                session_id: running.session_id,
                game_id: running.game_id,
                started_at: running.started_at,
                ended_at: None,
            });
        }
    }
}

/// Removes the ended sessions that have no effect left in `pending`: their end is written (or
/// was dropped by the sink as one that can never be written).
pub(super) fn prune_written(
    list: &mut Vec<UnwrittenSession>,
    pending: impl Iterator<Item = SessionId> + Clone,
) {
    list.retain(|u| u.ended_at.is_none() || pending.clone().any(|id| id == u.session_id));
}
