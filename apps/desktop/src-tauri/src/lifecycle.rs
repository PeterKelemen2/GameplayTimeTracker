//! Quitting: every way out of the app runs the core's graceful shutdown first.
//!
//! The shutdown stops the tracker, which ends the running sessions and writes their ends, then
//! makes the daily database backup if it is due (ADR 0026), and then closes the database. Without
//! it, crash recovery would close those sessions on the next start, at their last heartbeat, and up
//! to `tracking.heartbeat_interval_s` of play would be lost.
//!
//! The ways out, and what each one runs:
//!
//! - **Tray "Quit"**, or **closing the window** with `window.close_to_tray` off: [`quit`].
//! - **`RunEvent::ExitRequested`** (all windows closed, `AppHandle::exit`): the exit is held back
//!   and [`quit`] runs; the shutdown task then exits for real.
//! - **SIGTERM, SIGINT, SIGHUP** (Linux: logout, `kill`, Ctrl+C): [`watch_signals`] runs [`quit`].
//!   A second signal exits at once.
//! - **An update** ([`crate::updater`]): [`shut_down_for_update`] runs the same shutdown, without
//!   exiting; the updater then installs, and restarts the app (on Windows the installer does).
//! - **`RunEvent::Exit`** without a shutdown before it (Windows' `WM_ENDSESSION` at logoff or
//!   shutdown: tao sends `Exit` and then ends the process itself): a short blocking shutdown,
//!   without the database backup ([`ShutdownMode::SkipBackup`]): Windows ends the process soon,
//!   and a half-written copy helps nobody.
//!
//! Every wait is bounded, so a stuck database can never keep the app from exiting:
//!
//! - the core gets [`SHUTDOWN_TIMEOUT`]; after it, the app exits anyway and logs it;
//! - a watchdog thread ends the process after [`HARD_DEADLINE`], in case the event loop itself
//!   no longer runs;
//! - `ExitRequested` is held back only until the shutdown has finished (or timed out). The exit
//!   that follows passes, so it cannot loop.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use desktop_core::{Core, ShutdownMode};
use tauri::{AppHandle, Manager, RunEvent, Wry};

use crate::logging;

/// How long the core may take to stop the tracker, back up the database and close it. The
/// backup gets no time of its own.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

/// When the watchdog ends the process if it is still running.
const HARD_DEADLINE: Duration = Duration::from_secs(15);

/// How long `RunEvent::Exit` may wait for a shutdown that did not run before it. Short: Windows
/// ends a process soon after `WM_ENDSESSION`.
const LAST_CHANCE_TIMEOUT: Duration = Duration::from_secs(3);

// The bounds nest: the last-chance wait is shorter than the normal one, which ends before the
// watchdog fires.
const _: () = assert!(
    LAST_CHANCE_TIMEOUT.as_secs() < SHUTDOWN_TIMEOUT.as_secs()
        && SHUTDOWN_TIMEOUT.as_secs() < HARD_DEADLINE.as_secs()
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Running,
    /// The shutdown task runs.
    Stopping,
    /// The core is shut down (or gave up); the next exit request passes.
    Stopped,
}

/// The app's phase. Managed state, registered before anything can request an exit.
#[derive(Debug)]
pub(crate) struct Lifecycle {
    phase: Mutex<Phase>,
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self {
            phase: Mutex::new(Phase::Running),
        }
    }
}

impl Lifecycle {
    fn phase(&self) -> Phase {
        *self.phase.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Moves from `from` to `to`. False if the phase was not `from`.
    fn advance(&self, from: Phase, to: Phase) -> bool {
        let mut phase = self.phase.lock().unwrap_or_else(PoisonError::into_inner);
        if *phase == from {
            *phase = to;
            true
        } else {
            false
        }
    }
}

fn phase(app: &AppHandle<Wry>) -> Phase {
    app.try_state::<Lifecycle>()
        .map_or(Phase::Stopped, |lifecycle| lifecycle.phase())
}

/// False once the app is quitting.
pub(crate) fn is_running(app: &AppHandle<Wry>) -> bool {
    phase(app) == Phase::Running
}

/// Quits the app: shuts the core down in the background, then exits. Safe to call more than
/// once; later calls do nothing.
pub(crate) fn quit(app: &AppHandle<Wry>) {
    let Some(lifecycle) = app.try_state::<Lifecycle>() else {
        app.exit(0);
        return;
    };
    if !lifecycle.advance(Phase::Running, Phase::Stopping) {
        return;
    }
    tracing::info!("shutting down");
    start_watchdog();

    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(core) = app.try_state::<Core>() {
            let core = core.inner().clone();
            if tokio::time::timeout(SHUTDOWN_TIMEOUT, core.shutdown())
                .await
                .is_err()
            {
                tracing::error!(
                    timeout_s = SHUTDOWN_TIMEOUT.as_secs(),
                    "the core did not shut down in time; exiting anyway (crash recovery closes \
                     the running sessions on the next start)"
                );
            }
        }
        if let Some(lifecycle) = app.try_state::<Lifecycle>() {
            lifecycle.advance(Phase::Stopping, Phase::Stopped);
        }
        app.exit(0);
    });
}

/// The shutdown before an update installs: the same core shutdown as [`quit`], bounded by
/// [`SHUTDOWN_TIMEOUT`], but the app does not exit. Afterwards the phase is `Stopped`, so the
/// restart that follows passes `ExitRequested` and `RunEvent::Exit` runs no second shutdown.
/// False, and nothing runs, when the app is already quitting.
///
/// No watchdog: it could end the process while the plugin writes the new AppImage.
pub(crate) async fn shut_down_for_update(app: &AppHandle<Wry>) -> bool {
    let Some(lifecycle) = app.try_state::<Lifecycle>() else {
        return false;
    };
    if !lifecycle.advance(Phase::Running, Phase::Stopping) {
        return false;
    }
    tracing::info!("shutting down to install an update");
    if let Some(core) = app.try_state::<Core>() {
        let core = core.inner().clone();
        if tokio::time::timeout(SHUTDOWN_TIMEOUT, core.shutdown())
            .await
            .is_err()
        {
            tracing::error!(
                timeout_s = SHUTDOWN_TIMEOUT.as_secs(),
                "the core did not shut down in time; installing anyway (crash recovery closes \
                 the running sessions on the next start)"
            );
        }
    }
    lifecycle.advance(Phase::Stopping, Phase::Stopped);
    true
}

/// Ends the process after [`HARD_DEADLINE`] if it still runs.
fn start_watchdog() {
    let spawned = std::thread::Builder::new()
        .name("gtt-exit-watchdog".to_owned())
        .spawn(|| {
            std::thread::sleep(HARD_DEADLINE);
            tracing::error!(
                deadline_s = HARD_DEADLINE.as_secs(),
                "the app did not exit in time; ending the process"
            );
            logging::flush();
            std::process::exit(1);
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "cannot start the exit watchdog");
    }
}

/// The `App::run` callback.
pub(crate) fn on_run_event(app: &AppHandle<Wry>, event: &RunEvent) {
    match event {
        RunEvent::ExitRequested { api, code, .. } => {
            if phase(app) == Phase::Stopped {
                // The exit that follows the shutdown.
                return;
            }
            tracing::debug!(?code, "exit requested; shutting down first");
            api.prevent_exit();
            quit(app);
        }
        RunEvent::Exit => {
            if phase(app) != Phase::Stopped {
                last_chance_shutdown(app);
            }
            tracing::info!("exiting");
            logging::flush();
        }
        _ => {}
    }
}

/// The shutdown for an exit that skipped `ExitRequested`. Blocks the event loop, which is ending.
/// Skips the database backup: the next graceful quit makes it.
fn last_chance_shutdown(app: &AppHandle<Wry>) {
    let Some(core) = app.try_state::<Core>() else {
        return;
    };
    let core = core.inner().clone();
    tracing::info!("exiting without a shutdown; shutting the core down now");
    let finished = tauri::async_runtime::block_on(async move {
        tokio::time::timeout(
            LAST_CHANCE_TIMEOUT,
            core.shutdown_with(ShutdownMode::SkipBackup),
        )
        .await
        .is_ok()
    });
    if !finished {
        tracing::error!(
            timeout_s = LAST_CHANCE_TIMEOUT.as_secs(),
            "the core did not shut down in time"
        );
    }
}

/// Runs [`quit`] on SIGTERM, SIGINT or SIGHUP. A second signal exits at once.
#[cfg(unix)]
pub(crate) fn watch_signals(app: AppHandle<Wry>) {
    use tokio::signal::unix::{SignalKind, signal};

    tauri::async_runtime::spawn(async move {
        let (mut term, mut int, mut hup) = match (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
            signal(SignalKind::hangup()),
        ) {
            (Ok(term), Ok(int), Ok(hup)) => (term, int, hup),
            _ => {
                tracing::warn!(
                    "cannot watch for signals; a signal ends the app without a shutdown"
                );
                return;
            }
        };
        let mut received = 0;
        loop {
            let name = tokio::select! {
                _ = term.recv() => "SIGTERM",
                _ = int.recv() => "SIGINT",
                _ = hup.recv() => "SIGHUP",
            };
            received += 1;
            if received == 1 {
                tracing::info!(signal = name, "signal received");
                quit(&app);
            } else {
                tracing::warn!(signal = name, "second signal; exiting without waiting");
                logging::flush();
                std::process::exit(130);
            }
        }
    });
}

/// No signals to watch on Windows; see the module documentation for what runs there.
#[cfg(not(unix))]
pub(crate) fn watch_signals(_app: AppHandle<Wry>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phases_only_move_forward_once() {
        let lifecycle = Lifecycle::default();
        assert_eq!(lifecycle.phase(), Phase::Running);
        assert!(lifecycle.advance(Phase::Running, Phase::Stopping));
        // A second quit does not start a second shutdown.
        assert!(!lifecycle.advance(Phase::Running, Phase::Stopping));
        assert!(lifecycle.advance(Phase::Stopping, Phase::Stopped));
        assert!(!lifecycle.advance(Phase::Stopping, Phase::Stopped));
        assert_eq!(lifecycle.phase(), Phase::Stopped);
    }
}
