//! The worker pool of a snapshot ([ADR 0028] § Creating a snapshot, Workers).
//!
//! Hashing and copying run on at most [`MAX_WORKERS`] threads at low I/O priority. Each run
//! starts its own scoped threads (`std::thread::scope`) from the blocking task of the operation,
//! and they end with it:
//!
//! - The priority is set on threads that only this run uses, so it never leaks into the threads
//!   of tokio's blocking pool, which later run other work. Nothing has to set it back.
//! - No new dependency, and no pool that lives for the whole app while backups are rare.
//!
//! The priority is lowered best effort: the idle I/O class on Linux (`ioprio_set`), background
//! mode on Windows (`THREAD_MODE_BACKGROUND_BEGIN`, which lowers the I/O and memory priority of
//! the thread too). A failure is logged once and the work goes on.
//!
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// The most worker threads of one run.
pub(crate) const MAX_WORKERS: usize = 4;

/// How often the coordinating thread calls `tick` while the workers run.
const TICK: Duration = Duration::from_millis(50);

/// Runs `work` for each index in `0..count` on at most [`MAX_WORKERS`] threads. Each thread
/// makes its own state with `state` (for example its open folders). `tick` runs on the calling
/// thread about every 50 ms until the workers are done (for progress events).
///
/// The first error stops the run: no worker takes a new index after it. Returns the results in
/// index order, or that error. Blocking.
pub(crate) fn run<S, R, E>(
    count: usize,
    state: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, usize) -> Result<R, E> + Sync,
    mut tick: impl FnMut(),
) -> Result<Vec<R>, E>
where
    R: Send,
    E: Send,
{
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .clamp(1, MAX_WORKERS)
        .min(count.max(1));
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let outcomes = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    lower_io_priority();
                    let mut own = state();
                    let mut done = Vec::new();
                    loop {
                        if failed.load(Ordering::Relaxed) {
                            return Ok(done);
                        }
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        if index >= count {
                            return Ok(done);
                        }
                        match work(&mut own, index) {
                            Ok(result) => done.push((index, result)),
                            Err(error) => {
                                failed.store(true, Ordering::Relaxed);
                                return Err(error);
                            }
                        }
                    }
                })
            })
            .collect();
        while !handles
            .iter()
            .all(std::thread::ScopedJoinHandle::is_finished)
        {
            tick();
            std::thread::sleep(TICK);
        }
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect::<Vec<_>>()
    });
    let mut results: Vec<(usize, R)> = Vec::with_capacity(count);
    for outcome in outcomes {
        results.extend(outcome?);
    }
    results.sort_by_key(|(index, _)| *index);
    Ok(results.into_iter().map(|(_, result)| result).collect())
}

/// Whether a failure to lower the priority was logged already.
static PRIORITY_FAILURE_LOGGED: AtomicBool = AtomicBool::new(false);

fn log_priority_failure(error: &std::io::Error) {
    if !PRIORITY_FAILURE_LOGGED.swap(true, Ordering::Relaxed) {
        tracing::warn!(%error, "cannot lower the I/O priority of the backup workers; they run at normal priority");
    }
}

/// Lowers the I/O priority of the calling thread: the idle class.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn lower_io_priority() {
    /// `IOPRIO_WHO_PROCESS`: with ID 0, the calling thread.
    const IOPRIO_WHO_PROCESS: libc::c_long = 1;
    /// `IOPRIO_CLASS_IDLE << IOPRIO_CLASS_SHIFT`.
    const IOPRIO_IDLE: libc::c_long = 3 << 13;
    // SAFETY: `ioprio_set` takes three integers and touches no memory of ours.
    let rc = unsafe { libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0, IOPRIO_IDLE) };
    if rc != 0 {
        log_priority_failure(&std::io::Error::last_os_error());
    }
}

/// Lowers the priority of the calling thread: background mode. The thread ends with the run, so
/// the mode is never ended by hand.
#[cfg(windows)]
#[allow(unsafe_code)]
fn lower_io_priority() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
    };
    // SAFETY: `GetCurrentThread` returns a pseudo handle that needs no closing, and
    // `SetThreadPriority` only reads its arguments.
    let ok = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
    if ok == 0 {
        log_priority_failure(&std::io::Error::last_os_error());
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn lower_io_priority() {
    let _ = log_priority_failure;
}
