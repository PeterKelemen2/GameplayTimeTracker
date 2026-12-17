//! Tests of the v2.0.0 importer, against the fixtures in `tests/fixtures/legacy/` (anonymized
//! files in the format v2.0.0 writes, see legacy-import.md § Testing) and hostile files built here.
//!
//! The rules for launch configs are run with both platforms' rules on every platform
//! ([`Platform::Windows`] and [`Platform::Unix`]); the zone of a date without an offset and "now"
//! are fixed.

mod backups;
mod detect;
mod files;
mod import;
mod pure;
// Linux only: the tests read `/proc/self/status`.
#[cfg(target_os = "linux")]
mod security_m3;
mod settings;

use std::path::{Path, PathBuf};

use jiff::tz::TimeZone;
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::TryRecvError;

use super::*;
use crate::Core;
use crate::events::CoreEvent;

/// "Now" in the tests: 2025-03-01T00:00:00Z.
const NOW: Timestamp = 1_740_787_200_000;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/legacy")
}

/// The bytes of a fixture file.
fn fixture(path: &str) -> Vec<u8> {
    std::fs::read(fixtures().join(path)).unwrap_or_else(|e| panic!("read fixture {path}: {e}"))
}

/// A new folder with these files.
fn folder(data: Option<&[u8]>, settings: Option<&[u8]>) -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    if let Some(data) = data {
        std::fs::write(dir.path().join("data.json"), data).expect("write data.json");
    }
    if let Some(settings) = settings {
        std::fs::write(dir.path().join("settings.json"), settings).expect("write settings.json");
    }
    dir
}

/// A new folder with the files of the fixture case `case` (its `data.json` and, if it has one,
/// its `settings.json`).
fn case(case: &str) -> TempDir {
    let source = fixtures().join(case);
    let read = |name: &str| std::fs::read(source.join(name)).ok();
    folder(
        read("data.json").as_deref(),
        read("settings.json").as_deref(),
    )
}

async fn core() -> Core {
    Core::open_temporary().await.expect("open core")
}

async fn plan_in(
    core: &Core,
    dir: &TempDir,
    source: LegacySource,
    zone: &TimeZone,
    platform: Platform,
) -> CoreResult<LegacyPlan> {
    core.legacy()
        .plan_with(
            dir.path().to_owned(),
            source,
            zone,
            NOW,
            crate::transfer::review::test_known_folders(platform),
        )
        .await
}

/// Plans a picked folder, in UTC.
async fn plan(core: &Core, dir: &TempDir, platform: Platform) -> CoreResult<LegacyPlan> {
    plan_in(
        core,
        dir,
        LegacySource::PickedFolder,
        &TimeZone::UTC,
        platform,
    )
    .await
}

/// Plans and applies a picked folder, in UTC.
async fn import(core: &Core, dir: &TempDir, platform: Platform) -> LegacySummary {
    let plan = plan(core, dir, platform).await.expect("plan");
    core.legacy().apply_at(plan, NOW).await.expect("apply")
}

fn error_code<T: fmt::Debug>(result: CoreResult<T>) -> String {
    result.expect_err("an error").code()
}

/// Every event that is waiting.
fn drain(rx: &mut Receiver<CoreEvent>) -> Vec<CoreEvent> {
    let mut out = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(event) => out.push(event),
            Err(TryRecvError::Empty | TryRecvError::Closed) => return out,
            Err(TryRecvError::Lagged(_)) => panic!("lagged"),
        }
    }
}

/// The imported game of that name.
fn game<'a>(summary: &'a LegacySummary, name: &str) -> &'a ImportedGame {
    summary
        .games
        .iter()
        .find(|g| g.name == name)
        .unwrap_or_else(|| panic!("{name} was not imported: {summary:#?}"))
}

/// The reason the entry of that index was skipped.
fn skipped(summary: &LegacySummary, index: u32) -> LegacySkipReason {
    summary
        .skipped
        .iter()
        .find(|s| s.index == index)
        .unwrap_or_else(|| panic!("entry {index} was not skipped: {summary:#?}"))
        .reason
}

/// The totals of every imported game equal their `TotalPlay` (sessions plus offset, from the
/// `game_totals` view), and each game has at most one session.
async fn assert_totals(core: &Core, summary: &LegacySummary) {
    let list = core.games().list().await.expect("list");
    for imported in &summary.games {
        let listed = list
            .iter()
            .find(|g| g.id == imported.id)
            .expect("imported game is listed");
        assert_eq!(
            listed.total_seconds, imported.total_seconds,
            "{}: the total must be TotalPlay",
            imported.name
        );
        let sessions: i64 =
            sqlx::query_scalar("SELECT count(*) FROM game_session WHERE game_id = ?1")
                .bind(imported.id)
                .fetch_one(core.pool())
                .await
                .expect("count");
        assert_eq!(sessions, i64::from(imported.session), "{}", imported.name);
    }
}

/// Makes a FIFO at `path`: opening it for reading blocks until a writer comes.
#[cfg(unix)]
#[allow(unsafe_code)]
fn mkfifo(path: &Path) {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).expect("no NUL");
    // SAFETY: a valid NUL-terminated path.
    let result = unsafe { libc::mkfifo(name.as_ptr(), 0o600) };
    assert_eq!(result, 0, "mkfifo");
}
