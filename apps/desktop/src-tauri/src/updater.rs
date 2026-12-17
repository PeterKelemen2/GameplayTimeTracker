//! Updates ([ADR 0034], desktop.md § Webview hardening): the Tauri updater, driven from Rust only.
//!
//! The page holds no `updater:*` permission. It can call `updates_check()` ([`check_now`]) and
//! read the setting `updates.check_on_start`; nothing else. A check sends one HTTPS request for
//! `latest.json` of GitHub's latest release (the endpoint and the public key are in
//! `tauri.conf.json`).
//!
//! - **The check at start** ([`schedule_start_check`]) runs once, [`START_DELAY`] after the core
//!   opens, in release builds only, and only when the setting is on. It never shows an error:
//!   a failure is logged as a warning, by kind only.
//! - **No update.** A missing `latest.json` (a 404: GitHub's latest release is v2.0.0 until 3.0.0
//!   is published) is "no update" ([`classify_check_error`]).
//! - **The question** is a native dialog in the shell's one native-dialog slot
//!   ([`crate::picker::begin`]). Its text comes from [`question`]: the version only when it parses
//!   as a semantic version greater than the running one, never the release notes. When the slot is
//!   busy, nothing is asked: `declined`.
//! - **A deb install** cannot update itself ([`install_kind`], from the bundle type compiled into
//!   the binary, as the plugin reads it): the question offers the releases page, opened through
//!   [`crate::links::open`].
//! - **Nuisance limit.** After a question that the user did not approve (**Later**, or closed), a
//!   check that the page starts asks nothing for [`QUIET_AFTER_DECLINE`] and returns `declined`
//!   ([`QuestionLimiter`]). The check at start is not limited.
//! - **Installing.** The package downloads while the app runs, with `update-status` events, and
//!   the plugin checks its signature ([`classify_install_error`]). Then the shell waits for the
//!   backups root lock (a running restore or root move ends first), runs the graceful shutdown of
//!   [`crate::lifecycle`] (the tracker ends its sessions, the daily database backup runs), and only
//!   then installs. On Windows the plugin starts the NSIS installer (passive mode) and ends the
//!   process itself, and the installer starts the new version. On Linux the plugin replaces the
//!   AppImage, and the shell restarts it.
//!
//! [ADR 0034]: ../../../../docs/decisions/0034-installers-updater-and-release-workflow.md

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use desktop_core::error::ErrorPayload;
use desktop_core::{Core, settings};
use serde::{Deserialize, Serialize};
use tauri::utils::config::BundleType;
use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_dialog::{
    DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};
use tauri_plugin_updater::{Update, UpdaterExt};
use tauri_specta::Event;

use crate::links::LinkId;
use crate::{lifecycle, logging, window};

/// How long after the core opens the check at start runs.
pub(crate) const START_DELAY: Duration = Duration::from_secs(10);

/// The most time the request for `latest.json` may take. The download has no limit: a slow line
/// needs longer for the package.
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);

/// The shortest time between two `downloading` events. The last chunk always sends one.
const PROGRESS_GAP: Duration = Duration::from_millis(250);

/// How long a page-started check asks nothing after a question that the user did not approve.
pub(crate) const QUIET_AFTER_DECLINE: Duration = Duration::from_secs(10 * 60);

/// The dialog title.
const TITLE: &str = "Update available";
const INSTALL: &str = "Install";
const OPEN: &str = "Open";
const LATER: &str = "Later";

/// What `updates_check()` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UpdateCheckOutcome {
    /// No newer version (also when the latest release has no `latest.json`).
    UpToDate,
    /// The user chose **Later**, or closed the dialog, or another native dialog or check was
    /// open, so nothing was asked.
    Declined,
    /// The package is downloaded and its signature checked; the app shuts down and installs it.
    Installing,
    /// A deb install: the releases page opened in the browser.
    OpenedReleasesPage,
}

/// `update-status`: the shell downloads or installs an update that the user approved. The shell
/// makes this event, like `core-resync`.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, Event)]
#[tauri_specta(event_name = "update-status")]
pub(crate) struct UpdateStatus {
    pub(crate) state: UpdateState,
    /// Bytes downloaded so far.
    pub(crate) done_bytes: u64,
    /// The size of the package, or `null` when the server did not say.
    pub(crate) total_bytes: Option<u64>,
}

/// The phase that `update-status` reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UpdateState {
    Downloading,
    /// The download is done and checked; the app shuts down and installs.
    Installing,
}

/// Who started a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trigger {
    /// The check at start: silent on failure.
    Start,
    /// `updates_check()` from Settings.
    User,
}

/// True while a check, its question, its download or its install runs. A second check meanwhile
/// does nothing (`declined`).
static RUNNING: AtomicBool = AtomicBool::new(false);

/// Clears [`RUNNING`] when it drops. The install task holds it until the process ends.
struct RunGuard;

impl Drop for RunGuard {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::Release);
    }
}

fn begin_run() -> Option<RunGuard> {
    (!RUNNING.swap(true, Ordering::AcqRel)).then_some(RunGuard)
}

/// The nuisance limit of page-started checks: after a question that the user did not approve,
/// no new question for [`QUIET_AFTER_DECLINE`]. Pure: the caller gives the time. In memory; it
/// starts empty with the app.
#[derive(Debug, Default)]
pub(crate) struct QuestionLimiter {
    /// When the user last left a question without approving it.
    declined_at: Option<Instant>,
}

impl QuestionLimiter {
    /// Whether a check that the page started may ask at `now`.
    pub(crate) fn may_ask(&self, now: Instant) -> bool {
        self.declined_at
            .is_none_or(|at| now.saturating_duration_since(at) >= QUIET_AFTER_DECLINE)
    }

    /// Records a question that the user did not approve at `now`.
    pub(crate) const fn declined(&mut self, now: Instant) {
        self.declined_at = Some(now);
    }
}

/// The limiter of [`run`].
static LIMITER: Mutex<QuestionLimiter> = Mutex::new(QuestionLimiter { declined_at: None });

fn limiter() -> std::sync::MutexGuard<'static, QuestionLimiter> {
    LIMITER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The plugin, registered in `lib.rs`. It reads `plugins.updater` of `tauri.conf.json`: the
/// endpoint, the public key, `requireSignedVersion` and the Windows install mode.
pub(crate) fn plugin() -> tauri::plugin::TauriPlugin<Wry, tauri_plugin_updater::Config> {
    tauri_plugin_updater::Builder::new().build()
}

/// Starts the check at start: once, [`START_DELAY`] from now, when `updates.check_on_start` is
/// on. Debug builds never check at start.
pub(crate) fn schedule_start_check(app: AppHandle<Wry>) {
    if cfg!(debug_assertions) {
        tracing::debug!("debug build: no update check at start");
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(START_DELAY).await;
        if !lifecycle::is_running(&app) {
            return;
        }
        let Some(core) = app.try_state::<Core>().map(|core| core.inner().clone()) else {
            return;
        };
        match core.settings().get(settings::UPDATES_CHECK_ON_START).await {
            Ok(true) => {}
            Ok(false) => {
                tracing::debug!("the update check at start is off");
                return;
            }
            Err(error) => {
                tracing::warn!(code = %error.code(), "cannot read updates.check_on_start");
                return;
            }
        }
        match run(&app, Trigger::Start).await {
            Ok(outcome) => tracing::info!(?outcome, "update check at start"),
            // Never shown: the user did not ask. The code says what failed; no URL is logged.
            Err(error) => tracing::warn!(code = %error.code, "the update check at start failed"),
        }
    });
}

/// `updates_check()`: the same check as at start, now, with its errors returned.
pub(crate) async fn check_now(app: &AppHandle<Wry>) -> Result<UpdateCheckOutcome, ErrorPayload> {
    run(app, Trigger::User).await
}

/// One check: ask GitHub, ask the user, then download and start the install.
async fn run(app: &AppHandle<Wry>, trigger: Trigger) -> Result<UpdateCheckOutcome, ErrorPayload> {
    let Some(running) = begin_run() else {
        tracing::debug!("an update check already runs");
        return Ok(UpdateCheckOutcome::Declined);
    };
    if trigger == Trigger::User && !limiter().may_ask(Instant::now()) {
        tracing::debug!("the last update question was declined a moment ago; not asking again");
        return Ok(UpdateCheckOutcome::Declined);
    }
    let Some(update) = fetch(app).await? else {
        return Ok(UpdateCheckOutcome::UpToDate);
    };
    let kind = install_kind(tauri::utils::platform::bundle_type().as_ref());
    let Some(slot) = crate::picker::begin() else {
        tracing::debug!(
            ?trigger,
            "a native dialog is open; the update question waits for the next check"
        );
        return Ok(UpdateCheckOutcome::Declined);
    };
    let game_running = match app.try_state::<Core>() {
        Some(core) => core
            .sessions()
            .active()
            .await
            .is_ok_and(|sessions| !sessions.is_empty()),
        None => false,
    };
    let running_version = app.package_info().version.to_string();
    let text = question(&update.version, &running_version, game_running, kind);
    let approved = ask(app, &text).await;
    drop(slot);
    if !approved {
        tracing::info!("the user did not approve the update");
        limiter().declined(Instant::now());
        return Ok(UpdateCheckOutcome::Declined);
    }
    match kind {
        InstallKind::Package => match crate::links::open(app, LinkId::Releases).await? {
            true => Ok(UpdateCheckOutcome::OpenedReleasesPage),
            // The rate limit dropped the call: nothing opened.
            false => Ok(UpdateCheckOutcome::Declined),
        },
        InstallKind::SelfUpdate => {
            let bytes = download(app, &update).await?;
            emit(
                app,
                UpdateState::Installing,
                bytes.len() as u64,
                Some(bytes.len() as u64),
            );
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                install(&app, update, bytes).await;
                drop(running);
            });
            Ok(UpdateCheckOutcome::Installing)
        }
    }
}

/// Asks GitHub for `latest.json`. `None` when there is no newer version, or no `latest.json`.
async fn fetch(app: &AppHandle<Wry>) -> Result<Option<Update>, ErrorPayload> {
    let updater = app
        .updater_builder()
        .timeout(CHECK_TIMEOUT)
        .build()
        .map_err(|error| {
            tracing::error!(kind = error_kind(&error), "cannot set up the updater");
            check_failed()
        })?;
    match updater.check().await {
        Ok(update) => Ok(update),
        Err(error) => match classify_check_error(&error) {
            CheckFailure::NoUpdate => {
                tracing::debug!("no latest.json in the latest release: no update");
                Ok(None)
            }
            CheckFailure::Failed => {
                tracing::warn!(kind = error_kind(&error), "the update check failed");
                Err(check_failed())
            }
        },
    }
}

/// Downloads the package and checks its signature, with `downloading` events.
async fn download(app: &AppHandle<Wry>, update: &Update) -> Result<Vec<u8>, ErrorPayload> {
    tracing::info!(version = %update.version, "downloading an update");
    let mut done: u64 = 0;
    let mut last: Option<Instant> = None;
    emit(app, UpdateState::Downloading, 0, None);
    let result = update
        .download(
            |chunk, total| {
                done += chunk as u64;
                let now = Instant::now();
                let finished = total.is_some_and(|total| done >= total);
                if finished || last.is_none_or(|at| now.duration_since(at) >= PROGRESS_GAP) {
                    last = Some(now);
                    emit(app, UpdateState::Downloading, done, total);
                }
            },
            || {},
        )
        .await;
    result.map_err(|error| {
        let kind = error_kind(&error);
        match classify_install_error(&error) {
            InstallFailure::BadSignature => {
                tracing::error!(kind, "the update package failed the signature check");
                bad_signature()
            }
            InstallFailure::Failed => {
                tracing::warn!(kind, "cannot download the update");
                install_failed()
            }
        }
    })
}

/// Waits for the backups root lock, shuts the app down, installs, and restarts. Does not return
/// on Windows when the installer starts: the plugin ends the process.
async fn install(app: &AppHandle<Wry>, update: Update, bytes: Vec<u8>) {
    let idle = match app.try_state::<Core>() {
        Some(core) => {
            tracing::info!("update: waiting until no backups operation runs");
            match core.backups().wait_for_idle().await {
                Ok(idle) => Some(idle),
                Err(error) => {
                    tracing::error!(code = %error.code(), "update: cannot take the backups lock; not installing");
                    return;
                }
            }
        }
        None => None,
    };
    if !lifecycle::shut_down_for_update(app).await {
        tracing::info!("update: the app is already quitting; not installing");
        return;
    }
    tracing::info!(version = %update.version, "installing the update");
    // On Windows the plugin ends the process when the installer starts: no `RunEvent::Exit`
    // writes out the log after this.
    if cfg!(windows) {
        logging::flush();
    }
    // The core is closed: from here on the app only installs and restarts. The install writes
    // files (and on Windows starts the installer), so it runs on a blocking thread.
    let installed = tauri::async_runtime::spawn_blocking(move || update.install(bytes)).await;
    match installed {
        Ok(Ok(())) => tracing::info!("update installed; restarting"),
        // The plugin puts the old AppImage back when the new one cannot be written.
        Ok(Err(error)) => tracing::error!(
            kind = error_kind(&error),
            "cannot install the update; restarting the old version"
        ),
        Err(error) => tracing::error!(%error, "the install task failed; restarting"),
    }
    drop(idle);
    app.request_restart();
}

/// Sends `update-status`.
fn emit(app: &AppHandle<Wry>, state: UpdateState, done_bytes: u64, total_bytes: Option<u64>) {
    let status = UpdateStatus {
        state,
        done_bytes,
        total_bytes,
    };
    if let Err(error) = status.emit(app) {
        tracing::warn!(%error, "cannot send update-status");
    }
}

/// Shows the question over the main window and waits for the answer. True only for the approve
/// button (**Install** or **Open**); closing the dialog declines.
async fn ask(app: &AppHandle<Wry>, text: &Question) -> bool {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut dialog = app
        .dialog()
        .message(text.message.clone())
        .title(TITLE)
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom(
            text.approve.to_owned(),
            LATER.to_owned(),
        ));
    // Over the window when it shows; a hidden window (the app in the tray) would hide the dialog.
    if let Some(main) = app
        .get_webview_window(window::MAIN_WINDOW_LABEL)
        .filter(|main| main.is_visible().unwrap_or(false))
    {
        dialog = dialog.parent(&main);
    }
    // As in `confirm.rs`: the dialog runs on the main thread; this task only awaits a channel.
    dialog.show_with_result(move |result| {
        let _ = tx.send(result);
    });
    matches!(rx.await, Ok(MessageDialogResult::Custom(label)) if label == text.approve)
}

/// How this copy of the app can be updated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstallKind {
    /// The NSIS (or MSI) install on Windows, or an AppImage on Linux: the updater replaces it.
    SelfUpdate,
    /// A deb (or another package), or a binary of no known bundle (a development build): only
    /// the package manager or the user may replace it.
    Package,
}

/// [`InstallKind`] from the bundle type compiled into the binary
/// (`tauri::utils::platform::bundle_type()`, which the updater plugin reads too). An environment
/// variable such as `$APPIMAGE` can be set by anyone, so it decides nothing.
pub(crate) const fn install_kind(bundle: Option<&BundleType>) -> InstallKind {
    match bundle {
        Some(BundleType::AppImage | BundleType::Nsis | BundleType::Msi) => InstallKind::SelfUpdate,
        _ => InstallKind::Package,
    }
}

/// The text of the question, and the label of the button that approves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Question {
    pub(crate) message: String,
    pub(crate) approve: &'static str,
}

/// The version as the dialog shows it: only a semantic version greater than the running one, as
/// the parser prints it. Anything else from `latest.json` is not shown.
pub(crate) fn shown_version(offered: &str, running: &str) -> Option<String> {
    let offered = semver::Version::parse(offered).ok()?;
    let running = semver::Version::parse(running).ok()?;
    (offered > running).then(|| offered.to_string())
}

/// The question of [`ask`]. `game_running` adds that the running session ends (not for a deb
/// install, which does not restart the app).
pub(crate) fn question(
    offered: &str,
    running: &str,
    game_running: bool,
    kind: InstallKind,
) -> Question {
    let available = shown_version(offered, running).map_or_else(
        || "A new version is available.".to_owned(),
        |version| format!("Version {version} is available."),
    );
    match kind {
        InstallKind::SelfUpdate => {
            let mut message = format!("{available} Install it and restart Gameplay Time Tracker?");
            if game_running {
                message.push_str(
                    "\n\nA game is running. Its session ends now, and a new one starts after \
                     the restart.",
                );
            }
            Question {
                message,
                approve: INSTALL,
            }
        }
        InstallKind::Package => Question {
            message: format!(
                "{available} Install it with your package manager or from the releases page. \
                 Open the releases page?"
            ),
            approve: OPEN,
        },
    }
}

/// What a failed check means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CheckFailure {
    /// No release manifest: no update.
    NoUpdate,
    /// `updates.check_failed`.
    Failed,
}

/// Sorts a check error. The plugin (2.14, `Updater::check`) answers a response that is not a
/// success with no error of its own and, when no endpoint gave a manifest, returns
/// `Error::ReleaseNotFound`. A 404 for `latest.json` (a latest release without one) therefore
/// is `ReleaseNotFound`, and so is "no update". The plugin cannot tell a 404 from another status
/// (a 5xx GitHub error ends the same way); offline, TLS and timeout failures are `Reqwest`, a
/// broken manifest is `Serialization`, and those fail.
pub(crate) fn classify_check_error(error: &tauri_plugin_updater::Error) -> CheckFailure {
    match error {
        tauri_plugin_updater::Error::ReleaseNotFound => CheckFailure::NoUpdate,
        _ => CheckFailure::Failed,
    }
}

/// What a failed download means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstallFailure {
    /// `updates.bad_signature`: the package does not match the project's key, or the version it
    /// was signed for.
    BadSignature,
    /// `updates.install_failed`.
    Failed,
}

/// Sorts a download or install error.
pub(crate) fn classify_install_error(error: &tauri_plugin_updater::Error) -> InstallFailure {
    use tauri_plugin_updater::Error;
    match error {
        Error::Minisign(_)
        | Error::Base64(_)
        | Error::SignatureUtf8(_)
        | Error::SignedVersionMismatch { .. }
        | Error::MissingSignedVersion => InstallFailure::BadSignature,
        _ => InstallFailure::Failed,
    }
}

/// A name for the log. The plugin's messages can hold the URL and the server's answer; these
/// names hold neither.
fn error_kind(error: &tauri_plugin_updater::Error) -> &'static str {
    use tauri_plugin_updater::Error;
    match error {
        Error::ReleaseNotFound => "release_not_found",
        Error::Reqwest(e) if e.is_timeout() => "timeout",
        Error::Reqwest(e) if e.is_connect() => "connect",
        Error::Reqwest(_) => "request",
        Error::Network(_) => "http_status",
        Error::Serialization(_) => "bad_manifest",
        Error::TargetNotFound(_) | Error::TargetsNotFound(_) => "no_package_for_this_platform",
        Error::Io(_) => "io",
        _ if classify_install_error(error) == InstallFailure::BadSignature => "bad_signature",
        _ => "other",
    }
}

/// `updates.check_failed`.
fn check_failed() -> ErrorPayload {
    error(
        "updates.check_failed",
        "GTT could not check for updates. Check the internet connection and try again later.",
    )
}

/// `updates.install_failed`.
fn install_failed() -> ErrorPayload {
    error(
        "updates.install_failed",
        "GTT could not download the update. Nothing was changed; try again later.",
    )
}

/// `updates.bad_signature`.
fn bad_signature() -> ErrorPayload {
    error(
        "updates.bad_signature",
        "The downloaded update is not signed with the project's key, so GTT did not install it.",
    )
}

fn error(code: &str, message: &str) -> ErrorPayload {
    ErrorPayload {
        code: code.to_owned(),
        message: message.to_owned(),
        details: None,
    }
}

#[cfg(test)]
mod tests {
    use tauri_plugin_updater::Error;

    use super::*;

    #[test]
    fn a_missing_release_manifest_is_no_update() {
        assert_eq!(
            classify_check_error(&Error::ReleaseNotFound),
            CheckFailure::NoUpdate
        );
        for error in [
            Error::Network("Download request failed with status: 500".to_owned()),
            Error::EmptyEndpoints,
            Error::TargetsNotFound(vec!["linux-x86_64".to_owned()]),
            Error::Io(std::io::Error::other("offline")),
            Error::Serialization(serde_json::from_str::<()>("{").unwrap_err()),
        ] {
            assert_eq!(
                classify_check_error(&error),
                CheckFailure::Failed,
                "{error}"
            );
        }
    }

    #[test]
    fn signature_errors_are_bad_signature_and_the_rest_install_failed() {
        for error in [
            Error::SignatureUtf8("x".to_owned()),
            Error::MissingSignedVersion,
            Error::SignedVersionMismatch {
                signed: "3.0.0".to_owned(),
                announced: "3.1.0".to_owned(),
            },
        ] {
            assert_eq!(
                classify_install_error(&error),
                InstallFailure::BadSignature,
                "{error}"
            );
            assert_eq!(error_kind(&error), "bad_signature");
        }
        for error in [
            Error::Network("Download request failed with status: 404".to_owned()),
            Error::Io(std::io::Error::other("disk full")),
            Error::InvalidUpdaterFormat,
        ] {
            assert_eq!(
                classify_install_error(&error),
                InstallFailure::Failed,
                "{error}"
            );
        }
    }

    #[test]
    fn the_version_shows_only_when_it_is_a_greater_semantic_version() {
        assert_eq!(shown_version("3.1.0", "3.0.0").as_deref(), Some("3.1.0"));
        assert_eq!(
            shown_version("3.0.1-beta.1", "3.0.0").as_deref(),
            Some("3.0.1-beta.1")
        );
        for offered in [
            "3.0.0",
            "2.9.9",
            "v3.1.0",
            "3.1",
            "",
            "3.1.0\nInstall now",
            "3.1.0 \u{202e}",
            "99999999999999999999999.0.0",
        ] {
            assert_eq!(shown_version(offered, "3.0.0"), None, "{offered:?}");
        }
        assert_eq!(shown_version("3.1.0", "not a version"), None);
    }

    #[test]
    fn the_question_names_the_version_and_the_buttons() {
        let text = question("3.1.0", "3.0.0", false, InstallKind::SelfUpdate);
        assert_eq!(
            text.message,
            "Version 3.1.0 is available. Install it and restart Gameplay Time Tracker?"
        );
        assert_eq!(text.approve, "Install");

        let text = question("3.1.0", "3.0.0", false, InstallKind::Package);
        assert_eq!(
            text.message,
            "Version 3.1.0 is available. Install it with your package manager or from the \
             releases page. Open the releases page?"
        );
        assert_eq!(text.approve, "Open");
    }

    #[test]
    fn a_version_that_is_not_shown_leaves_a_neutral_sentence() {
        let text = question("<b>9.9.9</b>", "3.0.0", false, InstallKind::SelfUpdate);
        assert_eq!(
            text.message,
            "A new version is available. Install it and restart Gameplay Time Tracker?"
        );
        assert!(!text.message.contains("9.9.9"));
    }

    #[test]
    fn a_running_game_adds_that_its_session_ends() {
        let text = question("3.1.0", "3.0.0", true, InstallKind::SelfUpdate);
        assert!(text.message.ends_with(
            "\n\nA game is running. Its session ends now, and a new one starts after the restart."
        ));
        // A deb install does not restart the app: nothing to say about the session.
        let text = question("3.1.0", "3.0.0", true, InstallKind::Package);
        assert!(!text.message.contains("session"));
    }

    #[test]
    fn the_compiled_bundle_type_decides_the_install_kind() {
        for bundle in [BundleType::AppImage, BundleType::Nsis, BundleType::Msi] {
            assert_eq!(
                install_kind(Some(&bundle)),
                InstallKind::SelfUpdate,
                "{bundle:?}"
            );
        }
        for bundle in [
            Some(BundleType::Deb),
            Some(BundleType::Rpm),
            Some(BundleType::Pacman),
            None,
        ] {
            assert_eq!(
                install_kind(bundle.as_ref()),
                InstallKind::Package,
                "{bundle:?}"
            );
        }
    }

    #[test]
    fn a_declined_question_quiets_page_checks_for_ten_minutes() {
        let start = Instant::now();
        let mut limiter = QuestionLimiter::default();
        assert!(limiter.may_ask(start), "nothing declined yet");
        limiter.declined(start);
        assert!(!limiter.may_ask(start));
        assert!(!limiter.may_ask(start + Duration::from_secs(9 * 60 + 59)));
        assert!(limiter.may_ask(start + QUIET_AFTER_DECLINE));
        assert!(limiter.may_ask(start + Duration::from_secs(3600)));
        // A new decline starts the quiet time again.
        limiter.declined(start + Duration::from_secs(3600));
        assert!(!limiter.may_ask(start + Duration::from_secs(3600 + 60)));
        // A clock that goes back counts as no time passed.
        assert!(!limiter.may_ask(start));
    }

    #[test]
    fn the_errors_have_the_codes_of_adr_0034_and_name_no_address() {
        for (error, code) in [
            (check_failed(), "updates.check_failed"),
            (install_failed(), "updates.install_failed"),
            (bad_signature(), "updates.bad_signature"),
        ] {
            assert_eq!(error.code, code);
            assert!(!error.message.contains("http"));
            assert!(!error.message.contains("github"));
            assert_eq!(error.details, None);
        }
    }

    #[test]
    fn the_outcomes_are_the_names_of_adr_0034() {
        let names: Vec<serde_json::Value> = [
            UpdateCheckOutcome::UpToDate,
            UpdateCheckOutcome::Declined,
            UpdateCheckOutcome::Installing,
            UpdateCheckOutcome::OpenedReleasesPage,
        ]
        .iter()
        .map(|outcome| serde_json::to_value(outcome).unwrap())
        .collect();
        assert_eq!(
            names,
            [
                "up_to_date",
                "declined",
                "installing",
                "opened_releases_page"
            ]
        );
    }

    /// The updater config: the endpoint of ADR 0034, the public key, passive NSIS installs, and
    /// no way around the signature.
    #[test]
    fn the_updater_config_is_the_one_of_adr_0034() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tauri.conf.json");
        let text = std::fs::read_to_string(path).expect("read tauri.conf.json");
        let config: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        let updater = &config["plugins"]["updater"];
        assert_eq!(
            updater["endpoints"],
            serde_json::json!([
                "https://github.com/PeterKelemen2/GameplayTimeTracker/releases/latest/download/latest.json"
            ])
        );
        assert!(
            updater["pubkey"]
                .as_str()
                .is_some_and(|key| !key.is_empty())
        );
        assert_eq!(updater["windows"]["installMode"], "passive");
        assert_eq!(updater["requireSignedVersion"], true);
        for dangerous in [
            "dangerousInsecureTransportProtocol",
            "dangerousAcceptInvalidCerts",
            "dangerousAcceptInvalidHostnames",
            "allowDowngrades",
        ] {
            assert!(updater.get(dangerous).is_none(), "{dangerous} is set");
        }
        let bundle = &config["bundle"];
        assert_eq!(bundle["createUpdaterArtifacts"], true);
        assert_eq!(
            bundle["targets"],
            serde_json::json!(["nsis", "appimage", "deb"])
        );
        assert_eq!(bundle["windows"]["nsis"]["installMode"], "currentUser");
    }
}
