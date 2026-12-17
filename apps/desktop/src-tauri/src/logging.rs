//! Logging: `tracing` to a daily rolling file, and to stderr in debug builds.
//!
//! - The file writer is non-blocking: a background thread writes the lines. Its guard flushes the
//!   lines still buffered when it is dropped. Tauri ends the process from its event loop without
//!   returning from `run`, so the guard lives in a static and [`flush`] drops it in the last
//!   `RunEvent::Exit`.
//! - The level is `info` by default ([`DEFAULT_FILTER`]). `GTT_LOG` takes an `EnvFilter`
//!   directive, for example `GTT_LOG=debug`.
//! - Never log a secret. Paths (which hold the user name) are logged at `debug` only.

use std::sync::{Mutex, PoisonError};

use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use crate::paths;

/// The environment variable that overrides the log level.
const FILTER_ENV: &str = "GTT_LOG";

/// The filter without `GTT_LOG`. The updater plugin's own lines are off: they name the update URL
/// and log a missing `latest.json` as an error. [`crate::updater`] logs each check by kind
/// instead ([ADR 0034]).
///
/// [ADR 0034]: ../../../../docs/decisions/0034-installers-updater-and-release-workflow.md
const DEFAULT_FILTER: &str = "info,tauri_plugin_updater=off";

/// Daily files to keep: two weeks.
const MAX_LOG_FILES: usize = 14;

/// The guard of the non-blocking file writer; see the module documentation.
static FILE_GUARD: Mutex<Option<WorkerGuard>> = Mutex::new(None);

/// Starts logging. A log folder that cannot be created leaves only stderr (debug builds) and a
/// note on stderr; the app runs on.
pub(crate) fn init() {
    let filter =
        EnvFilter::try_from_env(FILTER_ENV).unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER));

    let file_layer = match file_appender() {
        Ok(appender) => {
            let (writer, guard) = tracing_appender::non_blocking(appender);
            *FILE_GUARD.lock().unwrap_or_else(PoisonError::into_inner) = Some(guard);
            Some(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(writer),
            )
        }
        Err(error) => {
            eprintln!("Gameplay Time Tracker: cannot write a log file: {error}");
            None
        }
    };
    let stderr_layer = cfg!(debug_assertions)
        .then(|| tracing_subscriber::fmt::layer().with_writer(std::io::stderr));

    if let Err(error) = tracing_subscriber::registry()
        .with(filter)
        .with(file_layer)
        .with(stderr_layer)
        .try_init()
    {
        eprintln!("Gameplay Time Tracker: logging is already set up: {error}");
    }
}

fn file_appender() -> Result<RollingFileAppender, String> {
    let dir = paths::logs().ok_or("no folder for logs on this system")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("gtt")
        .filename_suffix("log")
        .max_log_files(MAX_LOG_FILES)
        .build(&dir)
        .map_err(|e| e.to_string())
}

/// Writes out the buffered log lines. Logging to the file stops: call it last.
pub(crate) fn flush() {
    drop(
        FILE_GUARD
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take(),
    );
}
