//! The three clocks the tracker reads (desktop.md § Failure handling).
//!
//! - The **wall clock** (UTC epoch ms) stamps a session's `started_at`, and nothing else.
//! - The **awake clock** stops while the system is suspended (`CLOCK_MONOTONIC` on Linux,
//!   `QueryUnbiasedInterruptTime` on Windows). All durations are measured on it.
//! - The **boot clock** keeps running while the system is suspended (`CLOCK_BOOTTIME` on Linux,
//!   `QueryInterruptTime` on Windows). Compared with the awake clock, it shows that the system
//!   slept.
//!
//! `std::time::Instant` is not used: whether it counts suspended time depends on the platform.

mod ffi;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::model::Timestamp;

/// One reading of the three clocks, taken at the same moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockReading {
    /// UTC wall clock, Unix epoch milliseconds. Used only to stamp a session start.
    pub wall: Timestamp,
    /// Milliseconds on the clock that stops during suspend. The origin is arbitrary.
    pub awake: i64,
    /// Milliseconds on the clock that keeps running during suspend. The origin is arbitrary.
    pub boot: i64,
}

/// A source of the three clock readings.
pub trait Clocks: Send + Sync + 'static {
    /// UTC wall clock, Unix epoch milliseconds.
    fn wall(&self) -> Timestamp;
    /// Milliseconds on a monotonic clock that stops while the system is suspended.
    fn awake(&self) -> i64;
    /// Milliseconds on a monotonic clock that keeps running while the system is suspended.
    fn boot(&self) -> i64;

    /// Reads all three clocks. The two monotonic clocks are read back to back.
    fn read(&self) -> ClockReading {
        let awake = self.awake();
        let boot = self.boot();
        ClockReading {
            wall: self.wall(),
            awake,
            boot,
        }
    }
}

/// Shared clocks: the tracker and the manual-session check read the same ones (ADR 0025).
impl<C: Clocks + ?Sized> Clocks for Arc<C> {
    fn wall(&self) -> Timestamp {
        (**self).wall()
    }

    fn awake(&self) -> i64 {
        (**self).awake()
    }

    fn boot(&self) -> i64 {
        (**self).boot()
    }

    fn read(&self) -> ClockReading {
        (**self).read()
    }
}

/// The real clocks of this machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClocks;

impl Clocks for SystemClocks {
    fn wall(&self) -> Timestamp {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
            // A wall clock set before 1970: negative, but still a valid reading.
            Err(e) => -i64::try_from(e.duration().as_millis()).unwrap_or(i64::MAX),
        }
    }

    fn awake(&self) -> i64 {
        ffi::awake_ms()
    }

    fn boot(&self) -> i64 {
        ffi::boot_ms()
    }
}

/// Clocks for tests. Clones share the same state, so a test keeps one clone and moves time while
/// the tracker reads another.
///
/// By default time moves only through [`advance`](Self::advance), [`suspend`](Self::suspend) and
/// [`jump_wall`](Self::jump_wall). [`FakeClocks::following_tokio`] also adds the time elapsed on
/// tokio's clock, so tests with paused tokio time (`tokio::time::advance`, or sleeping with
/// auto-advance) move all three clocks together.
#[derive(Debug, Clone)]
pub struct FakeClocks {
    state: Arc<Mutex<FakeState>>,
}

#[derive(Debug)]
struct FakeState {
    wall: Timestamp,
    awake: i64,
    boot: i64,
    tokio_origin: Option<tokio::time::Instant>,
}

/// Where the fake monotonic clocks start. Not zero, so a test cannot pass by accident when code
/// mixes up a time point and a duration.
const FAKE_MONOTONIC_START: i64 = 7_000_000;

impl FakeClocks {
    /// Fake clocks that move only when told to. The wall clock starts at `wall`.
    #[must_use]
    pub fn new(wall: Timestamp) -> Self {
        Self::with_origin(wall, None)
    }

    /// Fake clocks that also follow tokio's clock (see the type documentation).
    #[must_use]
    pub fn following_tokio(wall: Timestamp) -> Self {
        Self::with_origin(wall, Some(tokio::time::Instant::now()))
    }

    fn with_origin(wall: Timestamp, tokio_origin: Option<tokio::time::Instant>) -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeState {
                wall,
                awake: FAKE_MONOTONIC_START,
                boot: FAKE_MONOTONIC_START,
                tokio_origin,
            })),
        }
    }

    fn with_state<R>(&self, f: impl FnOnce(&mut FakeState) -> R) -> R {
        f(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn tokio_elapsed(state: &FakeState) -> i64 {
        state.tokio_origin.map_or(0, |origin| {
            i64::try_from(origin.elapsed().as_millis()).unwrap_or(i64::MAX)
        })
    }

    /// Time passes normally (the system is awake): all three clocks move by `ms`.
    pub fn advance(&self, ms: i64) {
        self.with_state(|s| {
            s.wall += ms;
            s.awake += ms;
            s.boot += ms;
        });
    }

    /// The system sleeps for `ms`: the wall and boot clocks move, the awake clock does not.
    pub fn suspend(&self, ms: i64) {
        self.with_state(|s| {
            s.wall += ms;
            s.boot += ms;
        });
    }

    /// Someone changes the system time: only the wall clock moves, by `delta_ms` (may be negative).
    pub fn jump_wall(&self, delta_ms: i64) {
        self.with_state(|s| s.wall += delta_ms);
    }
}

impl Clocks for FakeClocks {
    fn wall(&self) -> Timestamp {
        self.with_state(|s| s.wall + Self::tokio_elapsed(s))
    }

    fn awake(&self) -> i64 {
        self.with_state(|s| s.awake + Self::tokio_elapsed(s))
    }

    fn boot(&self) -> i64 {
        self.with_state(|s| s.boot + Self::tokio_elapsed(s))
    }

    fn read(&self) -> ClockReading {
        // One lock, so the three readings are consistent.
        self.with_state(|s| {
            let elapsed = Self::tokio_elapsed(s);
            ClockReading {
                wall: s.wall + elapsed,
                awake: s.awake + elapsed,
                boot: s.boot + elapsed,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_clocks_are_monotonic_and_plausible() {
        let c = SystemClocks;
        let a = c.read();
        let b = c.read();
        assert!(b.awake >= a.awake);
        assert!(b.boot >= a.boot);
        // After 2020-01-01 on any machine that runs the tests.
        assert!(a.wall > 1_577_836_800_000);
        // The boot clock includes the awake clock plus time asleep.
        #[cfg(any(target_os = "linux", target_os = "android", windows))]
        assert!(a.boot >= a.awake);
    }

    #[test]
    fn fake_clocks_advance_suspend_and_jump() {
        let c = FakeClocks::new(1_000);
        let shared = c.clone();
        let r0 = c.read();
        shared.advance(500);
        shared.suspend(10_000);
        shared.jump_wall(-3_600_000);
        let r1 = c.read();
        assert_eq!(r1.awake - r0.awake, 500);
        assert_eq!(r1.boot - r0.boot, 10_500);
        assert_eq!(r1.wall - r0.wall, 10_500 - 3_600_000);
    }

    #[tokio::test(start_paused = true)]
    async fn fake_clocks_can_follow_tokio_time() {
        let c = FakeClocks::following_tokio(0);
        let r0 = c.read();
        tokio::time::advance(std::time::Duration::from_millis(1_234)).await;
        let r1 = c.read();
        assert_eq!(r1.awake - r0.awake, 1_234);
        assert_eq!(r1.boot - r0.boot, 1_234);
        assert_eq!(r1.wall - r0.wall, 1_234);
    }
}
