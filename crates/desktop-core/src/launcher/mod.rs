//! The launcher: starts a game from one of its launch configs (`launcher_launch`,
//! docs/architecture/desktop.md § Launcher, [ADR 0014], [ADR 0018]).
//!
//! The launcher trusts no stored launch config: a hostile page may have written it over IPC. Before
//! it starts anything it:
//!
//! 1. reads the config (the given one, or the game's default);
//! 2. checks its fields again as text, with the rules of a saved config (absolute path, no UNC or
//!    device path, `.exe` on Windows, no control or format characters, a valid URI);
//! 3. for an executable: splits the arguments ([`args`]), and checks that the target is a regular
//!    file (with an execute bit on Linux) and that the working directory, if set, is a folder. The
//!    default working directory is the target's folder;
//! 4. for a URI: refuses the schemes of [`schemes::REFUSED_SCHEMES`];
//! 5. asks for a confirmation through a [`LaunchConfirmer`] when one is needed, and stores it after
//!    an approval;
//! 6. starts the program detached, or hands the URI to the OS, never through a shell ([`system`]).
//!
//! **Confirmation.** It is needed for an executable whose stored confirmation does not match its
//! current fields, and for a URI that is not refused and not a game launcher's strict game start
//! ([`schemes::policy_for_uri`]), again unless its stored confirmation matches. The confirmation is
//! the [`confirmation_hash`] of the fields. The shell implements [`LaunchConfirmer`] with a native
//! dialog opened from Rust; the webview never sees it. Only one confirmation is open at a time: a
//! launch that would need a second one while the first is open returns
//! [`LaunchOutcome::Declined`]. A declined confirmation is no error.
//!
//! **Restores.** While a restore of the game's saves runs, the launcher refuses to start it
//! (`launcher.restore_running`, [ADR 0028] § Restore). It checks before it asks and again right
//! before it starts anything.
//!
//! **Errors** are `launcher.*` codes ([`LaunchFailure`]) with `launch_config_id` and `game_id` in
//! the details. `launcher.target_missing` is the one for which the UI offers **Locate…**. Messages
//! never hold the target, which can be a path; paths go to `debug` logs only. On Linux, a
//! `launcher.not_executable` for a target that ends in `.exe` also has `windows_exe: true` in the
//! details.
//!
//! [ADR 0014]: ../../../../docs/decisions/0014-file-paths-from-native-pickers.md
//! [ADR 0018]: ../../../../docs/decisions/0018-launch-confirmations.md
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md

pub mod args;
mod hash;
pub mod schemes;
mod system;

#[cfg(test)]
mod tests;

use std::future::Future;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

pub use self::hash::confirmation_hash;
use self::schemes::SchemePolicy;
use self::system::{OsSystem, System};
use crate::backups::RestoringGames;
use crate::error::{CoreError, CoreResult, LaunchFailure};
use crate::games::{self, CheckedFields, StoredLaunchConfig};
use crate::ids::{GameId, LaunchConfigId};
use crate::model::LaunchKind;

/// What `launcher_launch` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum LaunchOutcome {
    /// The program started, or the OS took the URI.
    Launched,
    /// The user declined the confirmation, or another confirmation was already open. Nothing
    /// started, and nothing failed.
    Declined,
}

/// The user's answer to a [`ConfirmRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirmation {
    Approved,
    Declined,
}

/// Why the launcher asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmReason {
    /// An executable that the user has not started from GTT with these fields: a new config from
    /// the page, or one that changed since its last confirmed launch.
    UnconfirmedProgram,
    /// A URI whose scheme is not a known game launcher's.
    UnknownScheme,
    /// A URI of a game launcher's scheme that is not its strict "start this game" form: it may
    /// open a web page, pass options to the game, or drive the launcher.
    LauncherCommand,
}

/// What a confirmation shows: everything that will start. Every text passed the config checks, so
/// none has a control character, a line break or a bidi control. Names keep the format characters
/// that names allow (the zero-width joiner of emoji); the other fields have none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmRequest {
    pub reason: ConfirmReason,
    pub game_name: String,
    pub config_name: String,
    pub kind: LaunchKind,
    /// The full path of the program, or the full URI.
    pub target: String,
    /// The scheme of a URI, in lower case. `None` for an executable.
    pub scheme: Option<String>,
    /// The arguments as typed. `None` for none, and for a URI.
    pub arguments: Option<String>,
    /// The folder the program starts in: the configured one, or the program's folder. `None` for a
    /// URI.
    pub working_directory: Option<String>,
}

/// Asks the user whether to start something. The shell implements it with a native dialog
/// opened from Rust ([ADR 0014]), never in the webview.
///
/// [ADR 0014]: ../../../../docs/decisions/0014-file-paths-from-native-pickers.md
pub trait LaunchConfirmer: Sync {
    /// Shows the request and waits for the answer without blocking the async runtime. A dialog
    /// that closes without an answer is [`Confirmation::Declined`].
    fn confirm(&self, request: &ConfirmRequest) -> impl Future<Output = Confirmation> + Send;
}

/// Clears the "a confirmation is open" flag when the confirmation ends, also when the launch's
/// future is dropped.
struct ConfirmingGuard(Arc<AtomicBool>);

impl Drop for ConfirmingGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// The launcher service, from [`Core::launcher`](crate::Core::launcher). Cheap to clone; clones
/// share the "one confirmation at a time" state.
#[derive(Debug, Clone)]
pub struct Launcher {
    pool: SqlitePool,
    system: Arc<dyn System>,
    confirming: Arc<AtomicBool>,
    /// The games whose restore runs, shared with the backups service.
    restoring: RestoringGames,
}

/// A checked executable launch, ready to start.
#[derive(Debug, Clone)]
struct ProgramLaunch {
    program: PathBuf,
    args: Vec<String>,
    working_directory: PathBuf,
}

impl Launcher {
    pub(crate) fn new(pool: SqlitePool, restoring: RestoringGames) -> Self {
        Self {
            restoring,
            ..Self::with_system(pool, Arc::new(OsSystem))
        }
    }

    /// The launcher with the given set of restoring games, for tests.
    #[cfg(test)]
    pub(crate) fn with_restoring(self, restoring: RestoringGames) -> Self {
        Self { restoring, ..self }
    }

    pub(crate) fn with_system(pool: SqlitePool, system: Arc<dyn System>) -> Self {
        Self {
            pool,
            system,
            confirming: Arc::new(AtomicBool::new(false)),
            restoring: RestoringGames::default(),
        }
    }

    /// Starts a game (`launcher_launch`): the launch config `config_id`, or the game's default if
    /// it is `None`. See the module documentation for the checks and the confirmation.
    ///
    /// # Errors
    ///
    /// - `game.not_found` if the game does not exist or is deleted
    /// - `launch_config.not_found` if `config_id` names no config of this game
    /// - `launcher.no_launch_config` if the game has no config and `config_id` is `None`
    /// - `launcher.invalid_config` if the stored config fails the checks of a saved config, or its
    ///   arguments cannot be split (details: `field`)
    /// - `launcher.target_missing` if the executable does not exist
    /// - `launcher.not_executable` if the target is no file, has no execute bit (Linux), or the OS
    ///   refuses to run it (details on Linux, for a target that ends in `.exe`: `windows_exe: true`)
    /// - `launcher.working_directory_missing` if the configured working directory is no folder
    /// - `launcher.scheme_refused` for a URI with a refused scheme (details: `scheme`)
    /// - `launcher.spawn_failed` if starting the program or opening the URI fails otherwise
    pub async fn launch<C: LaunchConfirmer>(
        &self,
        game_id: GameId,
        config_id: Option<LaunchConfigId>,
        confirmer: &C,
    ) -> CoreResult<LaunchOutcome> {
        let config = games::load_for_launch(&self.pool, game_id, config_id).await?;
        self.refuse_while_restoring(&config)?;
        let checked = config
            .recheck()
            .map_err(|error| invalid_config(&config, error))?;
        match config.kind {
            LaunchKind::Executable => self.launch_program(&config, checked, confirmer).await,
            LaunchKind::Uri => self.launch_uri(&config, checked, confirmer).await,
        }
    }

    async fn launch_program<C: LaunchConfirmer>(
        &self,
        config: &StoredLaunchConfig,
        checked: CheckedFields,
        confirmer: &C,
    ) -> CoreResult<LaunchOutcome> {
        let args = args::split_native(checked.arguments.as_deref().unwrap_or_default()).map_err(
            |error| {
                invalid_config(
                    config,
                    CoreError::invalid_field("launch_arguments", error.to_string()),
                )
            },
        )?;
        let target = checked.target.clone();
        let directory = checked.working_directory.clone();
        let (program, working_directory) =
            blocking(move || check_program(&target, directory.as_deref()))
                .await?
                .map_err(|failure| program_error(config, failure, &checked.target))?;
        let launch = ProgramLaunch {
            program,
            args,
            working_directory,
        };

        if !config.is_confirmed() {
            let request = ConfirmRequest {
                reason: ConfirmReason::UnconfirmedProgram,
                game_name: config.game_name.clone(),
                config_name: config.name.clone(),
                kind: LaunchKind::Executable,
                target: checked.target,
                scheme: None,
                arguments: checked.arguments,
                working_directory: Some(launch.working_directory.to_string_lossy().into_owned()),
            };
            if self.ask(config, &request, confirmer).await? == Confirmation::Declined {
                return Ok(LaunchOutcome::Declined);
            }
        }

        self.refuse_while_restoring(config)?;
        let system = Arc::clone(&self.system);
        let spawned = {
            let launch = launch.clone();
            blocking(move || system.spawn(&launch.program, &launch.args, &launch.working_directory))
                .await?
        };
        if let Err(error) = spawned {
            tracing::debug!(%error, program = %launch.program.display(), "spawn failed");
            let target = launch.program.to_string_lossy();
            return Err(program_error(config, spawn_failure(&error), &target));
        }
        tracing::info!(game_id = %config.game_id, config_id = %config.id, "game launched");
        Ok(LaunchOutcome::Launched)
    }

    async fn launch_uri<C: LaunchConfirmer>(
        &self,
        config: &StoredLaunchConfig,
        checked: CheckedFields,
        confirmer: &C,
    ) -> CoreResult<LaunchOutcome> {
        let uri = checked.target;
        let scheme = schemes::scheme_of(&uri).to_ascii_lowercase();
        match schemes::policy_for_uri(&uri) {
            SchemePolicy::Refused => {
                return Err(CoreError::Launch {
                    failure: LaunchFailure::SchemeRefused,
                    details: serde_json::json!({
                        "launch_config_id": config.id.to_string(),
                        "game_id": config.game_id.to_string(),
                        "scheme": scheme,
                    }),
                    message: format!(
                        "GTT never opens {scheme}: links, because they can run code or read files"
                    ),
                });
            }
            SchemePolicy::Confirm if !config.is_confirmed() => {
                let reason = if schemes::policy(&scheme) == SchemePolicy::Allowed {
                    ConfirmReason::LauncherCommand
                } else {
                    ConfirmReason::UnknownScheme
                };
                let request = ConfirmRequest {
                    reason,
                    game_name: config.game_name.clone(),
                    config_name: config.name.clone(),
                    kind: LaunchKind::Uri,
                    target: uri.clone(),
                    scheme: Some(scheme),
                    arguments: None,
                    working_directory: None,
                };
                if self.ask(config, &request, confirmer).await? == Confirmation::Declined {
                    return Ok(LaunchOutcome::Declined);
                }
            }
            SchemePolicy::Allowed | SchemePolicy::Confirm => {}
        }

        self.refuse_while_restoring(config)?;
        let system = Arc::clone(&self.system);
        let opened = {
            let uri = uri.clone();
            blocking(move || system.open_uri(&uri)).await?
        };
        if let Err(error) = opened {
            tracing::debug!(%error, %uri, "opening the URI failed");
            return Err(launch_error(
                config,
                (
                    LaunchFailure::SpawnFailed,
                    "No program on this PC opened the link. Is its launcher installed?",
                ),
            ));
        }
        tracing::info!(game_id = %config.game_id, config_id = %config.id, "game launched by URI");
        Ok(LaunchOutcome::Launched)
    }

    /// `launcher.restore_running` while a restore of the game's saves runs.
    fn refuse_while_restoring(&self, config: &StoredLaunchConfig) -> CoreResult<()> {
        if self.restoring.contains(config.game_id) {
            return Err(launch_error(
                config,
                (
                    LaunchFailure::RestoreRunning,
                    "The game's saves are being restored. Start it when the restore has ended",
                ),
            ));
        }
        Ok(())
    }

    /// Asks the confirmer, one confirmation at a time, and stores the confirmation after an
    /// approval.
    async fn ask<C: LaunchConfirmer>(
        &self,
        config: &StoredLaunchConfig,
        request: &ConfirmRequest,
        confirmer: &C,
    ) -> CoreResult<Confirmation> {
        if self.confirming.swap(true, Ordering::AcqRel) {
            tracing::debug!("a launch confirmation is already open");
            return Ok(Confirmation::Declined);
        }
        let _guard = ConfirmingGuard(Arc::clone(&self.confirming));
        let answer = confirmer.confirm(request).await;
        if answer == Confirmation::Approved {
            // The user approved the fields they saw, which are the ones that start next. If the
            // page changed the config meanwhile, the change stays unconfirmed.
            if !games::store_confirmation(&self.pool, config).await? {
                tracing::debug!(config_id = %config.id, "the config changed during the confirmation");
            }
        } else {
            tracing::debug!(config_id = %config.id, "launch declined");
        }
        Ok(answer)
    }
}

/// Runs blocking file-system or process work off the async runtime.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> CoreResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| CoreError::Internal {
            detail: e.to_string(),
        })
}

fn details(config: &StoredLaunchConfig) -> serde_json::Value {
    serde_json::json!({
        "launch_config_id": config.id.to_string(),
        "game_id": config.game_id.to_string(),
    })
}

fn launch_error(
    config: &StoredLaunchConfig,
    (failure, message): (LaunchFailure, &str),
) -> CoreError {
    CoreError::Launch {
        failure,
        details: details(config),
        message: message.to_owned(),
    }
}

/// The error for a program that did not start. Like [`launch_error`], and on Linux a
/// `launcher.not_executable` for a Windows program (`target` ends in `.exe`) also has
/// `windows_exe: true` in the details, so that the page can say what works instead (a launcher's
/// link, or the `.desktop` shortcut that Wine made). The message is the same either way.
fn program_error(config: &StoredLaunchConfig, failure: Failure, target: &str) -> CoreError {
    let mut error = launch_error(config, failure);
    if is_windows_exe_on_linux(failure.0, target, cfg!(target_os = "linux"))
        && let CoreError::Launch { details, .. } = &mut error
        && let Some(map) = details.as_object_mut()
    {
        map.insert("windows_exe".to_owned(), serde_json::Value::Bool(true));
    }
    error
}

/// Whether the failure is a Windows program that this PC cannot run: `launcher.not_executable` on
/// Linux (`linux`), for a target whose name ends in `.exe`, in any case. Pure, so that the rule
/// runs in tests on every platform.
fn is_windows_exe_on_linux(failure: LaunchFailure, target: &str, linux: bool) -> bool {
    linux && failure == LaunchFailure::NotExecutable && games::validate::has_exe_extension(target)
}

/// A stored config that fails the checks of a saved one: `launcher.invalid_config`, with the field
/// in the details.
fn invalid_config(config: &StoredLaunchConfig, error: CoreError) -> CoreError {
    let CoreError::Validation { field, message } = error else {
        return error;
    };
    let mut details = details(config);
    if let (Some(field), Some(map)) = (field, details.as_object_mut()) {
        map.insert("field".to_owned(), serde_json::Value::String(field));
    }
    CoreError::Launch {
        failure: LaunchFailure::InvalidConfig,
        details,
        message: format!("This launch config cannot start: {message}"),
    }
}

type Failure = (LaunchFailure, &'static str);

const TARGET_MISSING: Failure = (
    LaunchFailure::TargetMissing,
    "The game's program was not found. It may have been moved or deleted, or its drive is not \
     connected.",
);

/// Windows: `ERROR_NOT_READY` (a drive with no medium) and `ERROR_INVALID_DRIVE`. Like a missing
/// file, the game is not there now.
const WINDOWS_DRIVE_ERRORS: &[i32] = &[15, 21];

/// Checks the program and its working directory on the file system, and returns them as paths.
/// Blocking. The texts passed the config checks first, so no UNC path reaches the file system.
fn check_program(
    target: &str,
    working_directory: Option<&str>,
) -> Result<(PathBuf, PathBuf), Failure> {
    let program = PathBuf::from(target);
    let metadata = std::fs::metadata(&program).map_err(|error| {
        tracing::debug!(kind = ?error.kind(), code = ?error.raw_os_error(), "the launch target cannot be read");
        match error.kind() {
            ErrorKind::NotFound | ErrorKind::NotADirectory => TARGET_MISSING,
            _ if cfg!(windows)
                && error
                    .raw_os_error()
                    .is_some_and(|code| WINDOWS_DRIVE_ERRORS.contains(&code)) =>
            {
                TARGET_MISSING
            }
            ErrorKind::PermissionDenied => (
                LaunchFailure::NotExecutable,
                "The game's program cannot be read: permission denied.",
            ),
            _ => (
                LaunchFailure::SpawnFailed,
                "The game's program cannot be read.",
            ),
        }
    })?;
    if !metadata.is_file() {
        return Err((
            LaunchFailure::NotExecutable,
            "The game's target is not a file.",
        ));
    }
    if !is_executable(&metadata) {
        return Err((
            LaunchFailure::NotExecutable,
            "The game's program is not executable. A Windows game on Linux starts through its \
             launcher (Steam, Heroic, Lutris) or a URI.",
        ));
    }
    let working_directory = match working_directory {
        Some(directory) => {
            let directory = PathBuf::from(directory);
            if !std::fs::metadata(&directory).is_ok_and(|m| m.is_dir()) {
                return Err((
                    LaunchFailure::WorkingDirectoryMissing,
                    "The working directory of this launch config does not exist.",
                ));
            }
            directory
        }
        None => program
            .parent()
            .map(Path::to_path_buf)
            .ok_or(TARGET_MISSING)?,
    };
    Ok((program, working_directory))
}

/// Linux: any execute bit. Windows: the config checks already require `.exe`.
#[cfg(unix)]
fn is_executable(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
const fn is_executable(_: &std::fs::Metadata) -> bool {
    true
}

/// Windows: `ERROR_BAD_EXE_FORMAT`, `ERROR_EXE_MACHINE_TYPE_MISMATCH`.
const WINDOWS_NOT_A_PROGRAM: &[i32] = &[193, 216];
/// Windows: `ERROR_ELEVATION_REQUIRED`.
const WINDOWS_ELEVATION_REQUIRED: i32 = 740;
/// Linux: `ENOEXEC`, a file the kernel cannot run.
const UNIX_ENOEXEC: i32 = 8;

/// The failure for an error from starting the program.
fn spawn_failure(error: &io::Error) -> Failure {
    let code = error.raw_os_error();
    match error.kind() {
        ErrorKind::NotFound => TARGET_MISSING,
        ErrorKind::PermissionDenied => (
            LaunchFailure::NotExecutable,
            "The system does not allow running the game's program.",
        ),
        _ if code == Some(WINDOWS_ELEVATION_REQUIRED) && cfg!(windows) => (
            LaunchFailure::SpawnFailed,
            "The game's program needs administrator rights. GTT does not start programs as \
             administrator.",
        ),
        _ if code.is_some_and(|c| {
            (cfg!(windows) && WINDOWS_NOT_A_PROGRAM.contains(&c))
                || (cfg!(unix) && c == UNIX_ENOEXEC)
        }) =>
        {
            (
                LaunchFailure::NotExecutable,
                "The game's program is not a program this PC can run.",
            )
        }
        _ => (LaunchFailure::SpawnFailed, "The game could not be started."),
    }
}
