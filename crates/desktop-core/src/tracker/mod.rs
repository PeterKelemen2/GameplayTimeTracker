//! The playtime tracker (desktop.md § Tracking, ADR 0007, ADR 0013).
//!
//! ```text
//! ProcessSource ──snapshot──▶ MatcherIndex ──games seen──▶ SessionMachine ──effects──▶ SessionSink
//!      ▲                                                        ▲
//!  (blocking pool)                                            Clocks
//! ```
//!
//! - [`clock`]: the wall clock, the awake clock (stops during suspend) and the boot clock (keeps
//!   running), and fakes for tests.
//! - [`source`]: the [`ProcessSource`] trait, [`ProcessInfo`] and a scripted [`FakeSource`].
//!   [`SysinfoSource`] is the production source, with the per-process cache of [`cache`].
//! - [`index`]: the [`MatcherIndex`] built from the matcher list.
//! - [`machine`]: the pure [`SessionMachine`] and its [`Effect`]s.
//! - [`runner`]: the async task that ties them together ([`spawn`], [`TrackerHandle`]), and the
//!   [`SessionSink`] trait through which it persists sessions.
//! - [`unwritten`]: the list of sessions the database does not fully hold yet, which the tracker
//!   publishes for the overlap check of manual sessions ([`UnwrittenSessions`], ADR 0025).
//!
//! The tracker does not know the database, the settings registry or the event bus. The core
//! implements [`SessionSink`], passes [`TrackerConfig`] and the [`Matcher`] list, and updates them
//! through the [`TrackerHandle`].

pub mod cache;
pub mod clock;
pub mod index;
pub mod machine;
pub mod runner;
pub mod source;
pub mod system;
pub mod unwritten;

#[cfg(test)]
mod tests;

pub use clock::{ClockReading, Clocks, FakeClocks, SystemClocks};
pub use index::{CaseRule, Matcher, MatcherIndex};
pub use machine::{
    Effect, MachineConfig, RunningSession, SUSPEND_THRESHOLD_MS, SessionEnd, SessionHeartbeat,
    SessionMachine, SessionStart,
};
pub use runner::{SessionSink, SinkError, TrackerConfig, TrackerHandle, spawn};
pub use source::{FakeSource, Needs, ProcessInfo, ProcessSource, SourceError};
pub use system::SysinfoSource;
pub use unwritten::{UnwrittenSession, UnwrittenSessions};
