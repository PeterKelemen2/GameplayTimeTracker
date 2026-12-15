//! The two monotonic clocks, read through the OS. This is the only module of the tracker that
//! uses `unsafe` (FFI calls with a pointer to a local out-parameter).
#![allow(unsafe_code)]

/// Milliseconds on a clock that stops while the system is suspended.
pub(super) fn awake_ms() -> i64 {
    imp::awake_ms()
}

/// Milliseconds on a clock that keeps running while the system is suspended.
pub(super) fn boot_ms() -> i64 {
    imp::boot_ms()
}

#[cfg(unix)]
fn clock_gettime_ms(id: libc::clockid_t) -> i64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid, writable `timespec` that lives for the whole call, and `id` is a
    // clock ID that the target platform defines.
    let rc = unsafe { libc::clock_gettime(id, &raw mut ts) };
    // clock_gettime fails only for an unknown clock ID (EINVAL) or a bad pointer (EFAULT). Neither
    // can happen here, so a failure is a platform bug, not a runtime condition to recover from.
    assert_eq!(rc, 0, "clock_gettime({id}) failed");
    // `time_t` and `c_long` are i64 on 64-bit targets but i32 on some 32-bit ones.
    #[allow(clippy::useless_conversion)]
    i64::from(ts.tv_sec)
        .saturating_mul(1000)
        .saturating_add(i64::from(ts.tv_nsec) / 1_000_000)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod imp {
    /// `CLOCK_MONOTONIC` does not count time spent suspended.
    pub(super) fn awake_ms() -> i64 {
        super::clock_gettime_ms(libc::CLOCK_MONOTONIC)
    }

    /// `CLOCK_BOOTTIME` is `CLOCK_MONOTONIC` plus the time spent suspended.
    pub(super) fn boot_ms() -> i64 {
        super::clock_gettime_ms(libc::CLOCK_BOOTTIME)
    }
}

/// Other Unix systems are not targets (macOS, BSD). They only need to compile and run sensibly:
/// both readings come from `CLOCK_MONOTONIC`, so sleep detection never fires there. Whether a
/// session then counts suspended time depends on that OS's `CLOCK_MONOTONIC` (on macOS it does).
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
mod imp {
    pub(super) fn awake_ms() -> i64 {
        super::clock_gettime_ms(libc::CLOCK_MONOTONIC)
    }

    pub(super) fn boot_ms() -> i64 {
        super::clock_gettime_ms(libc::CLOCK_MONOTONIC)
    }
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::System::WindowsProgramming::{
        QueryInterruptTime, QueryUnbiasedInterruptTime,
    };

    /// Both functions count in 100 ns units.
    fn to_ms(hundred_ns: u64) -> i64 {
        i64::try_from(hundred_ns / 10_000).unwrap_or(i64::MAX)
    }

    /// `QueryUnbiasedInterruptTime` does not count time spent in sleep or hibernation.
    pub(super) fn awake_ms() -> i64 {
        let mut t: u64 = 0;
        // SAFETY: `t` is a valid, writable u64 for the whole call. The function only fails for a
        // null pointer, so its BOOL result carries no information here.
        unsafe { QueryUnbiasedInterruptTime(&raw mut t) };
        to_ms(t)
    }

    /// `QueryInterruptTime` keeps counting during sleep and hibernation (Windows 10 and later).
    pub(super) fn boot_ms() -> i64 {
        let mut t: u64 = 0;
        // SAFETY: `t` is a valid, writable u64 for the whole call.
        unsafe { QueryInterruptTime(&raw mut t) };
        to_ms(t)
    }
}

/// Neither Unix nor Windows: not a target. `Instant` keeps it compiling; sleep detection is off.
#[cfg(not(any(unix, windows)))]
mod imp {
    use std::sync::OnceLock;
    use std::time::Instant;

    fn since_first_use() -> i64 {
        static ORIGIN: OnceLock<Instant> = OnceLock::new();
        let origin = *ORIGIN.get_or_init(Instant::now);
        i64::try_from(origin.elapsed().as_millis()).unwrap_or(i64::MAX)
    }

    pub(super) fn awake_ms() -> i64 {
        since_first_use()
    }

    pub(super) fn boot_ms() -> i64 {
        since_first_use()
    }
}
