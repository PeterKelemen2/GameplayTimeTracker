//! **Locate…**: the user picks the program of a launch config again, after it moved or was deleted
//! (docs/architecture/desktop.md § Launcher, "Missing executable"; [ADR 0014], [ADR 0018]).
//!
//! The UI offers it when `launcher_launch` fails with `launcher.target_missing`. The shell opens the
//! native file picker from Rust, starting in [`LaunchConfigs::nearest_existing_folder`], and passes
//! the picked path to [`LaunchConfigs::relocate`]. The page supplies neither the start folder nor
//! the path.
//!
//! **Paths are checked as text first.** A stored target may have been written by a hostile page, so
//! the file system is touched only for a path that passed the text checks of a saved config
//! (absolute, no UNC or device path on Windows, no control or format characters). A target that
//! fails them gets no start folder, and none of it is read.
//!
//! **What changes.** `relocate` stores the picked path as the target. The working directory moves
//! with it when it was the old target's folder; an empty one stays empty, because the launcher
//! already uses the target's folder then. The arguments stay.
//!
//! **Confirmation.** The user chose the program in a native dialog, so the config is confirmed
//! after the change ([ADR 0018]), but only if nothing in it is left that the user has not seen:
//!
//! - the config was confirmed before: the user approved its arguments and working directory in the
//!   launcher's native dialog, and only the program changes; or
//! - it has no arguments, and its working directory is empty or the new program's folder: the
//!   picked file is all there is to start.
//!
//! Otherwise (arguments or a working directory that came over IPC and were never approved), the
//! confirmation stays void and the next Play asks, with the full fields in the dialog. Without that
//! rule a hostile page could store arguments on a config with a missing target, wait for the user
//! to locate the real game, and have the game start with the page's arguments and no question.
//!
//! **Matcher suggestions.** The matchers that Add game derived from the old file ([ADR 0015]) now
//! point at nothing. [`relocate`](LaunchConfigs::relocate) lists the ones that equal the old file
//! name, folder or path, with the value that the new file would give them. It applies none: the UI
//! asks the user, and calls `processes_update` for the ones that the user keeps. A suggestion is
//! left out when it would not be valid or would do harm:
//!
//! - the value is unchanged (the file kept its name, or stayed in its folder);
//! - the new folder is too broad to be a game's folder, or is another game's folder, which would
//!   count both games' time for either one ([ADR 0016]);
//! - the game already has a matcher with the new value, which `processes_update` would refuse.
//!
//! [ADR 0014]: ../../../../../docs/decisions/0014-file-paths-from-native-pickers.md
//! [ADR 0015]: ../../../../../docs/decisions/0015-default-matchers-name-and-folder.md
//! [ADR 0016]: ../../../../../docs/decisions/0016-most-specific-matcher-wins.md
//! [ADR 0018]: ../../../../../docs/decisions/0018-launch-confirmations.md

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

use super::{LaunchConfig, LaunchConfigs};
use crate::db;
use crate::error::{CoreError, CoreResult, Entity};
use crate::games::matchers::{self, Matcher};
use crate::games::{
    StoredLaunchConfig, emit_changed, folder_of_another_game, home_folder, resolved_path, validate,
    write_tx,
};
use crate::ids::{GameId, LaunchConfigId, MatcherId};
use crate::launcher::confirmation_hash;
use crate::model::{LaunchKind, MatcherKind};

/// A change to a matcher that the UI may offer after **Locate…**. The core does not apply it: the
/// UI shows it, and calls `processes_update(matcher_id, { value: new_value })` if the user agrees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct MatcherSuggestion {
    pub matcher_id: MatcherId,
    /// `exe_name`, `exe_folder` or `exe_path`.
    pub kind: MatcherKind,
    /// The matcher's value now, which is the old file's name, folder or path.
    pub old_value: String,
    /// The value that the located file gives, checked as a matcher value is.
    pub new_value: String,
}

/// What `launcher_locate_via_picker` returns after the user picked a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct Relocated {
    /// The launch config with its new target.
    pub config: LaunchConfig,
    /// Matchers that probably need the same move. May be empty.
    pub suggestions: Vec<MatcherSuggestion>,
}

impl LaunchConfigs {
    /// The folder where the file picker of **Locate…** starts: the nearest parent of the stored
    /// target that exists as a folder. `None` if the target fails the text checks of a saved config
    /// (then nothing was read), or if no parent exists, as when its drive is not connected; the
    /// picker then opens where the system puts it.
    ///
    /// # Errors
    ///
    /// - `launch_config.not_found` if there is no such config, or its game is deleted
    /// - `validation.invalid` if the config is a URI
    pub async fn nearest_existing_folder(&self, id: LaunchConfigId) -> CoreResult<Option<PathBuf>> {
        let config = self.stored_executable(id).await?;
        // As text first: a UNC path must never reach the file system (ADR 0014).
        if validate::launch_target(LaunchKind::Executable, &config.target).is_err() {
            tracing::debug!(config_id = %id, "the stored target fails the text checks: no start folder");
            return Ok(None);
        }
        blocking(move || nearest_folder(&config.target)).await
    }

    /// Points a launch config at the program that the user picked in the native picker
    /// (`launcher_locate_via_picker`), and returns it with the matcher changes to offer. See the
    /// module documentation for what changes and for the confirmation.
    ///
    /// The picked path gets the checks of the file that Add game picks: text first, then it must be
    /// an existing regular file that is launchable and is not this app. It is stored as given, not
    /// resolved. The duplicate check of Add game holds: no other launch config may start this file.
    /// Sends `games-changed`.
    ///
    /// # Errors
    ///
    /// - `launch_config.not_found` if there is no such config, or its game is deleted
    /// - `validation.invalid` if the config is a URI, or (field `path`) if the picked path breaks
    ///   one of the rules above
    /// - `game.conflict` if another launch config of a game that is not deleted already starts this
    ///   file (details name that game)
    pub async fn relocate(&self, id: LaunchConfigId, picked: &str) -> CoreResult<Relocated> {
        // As text first: a UNC path must never reach the file system (ADR 0014).
        validate::game_path(picked)?;
        // Fails early, before the file system is read, for a config that cannot be relocated.
        let before = self.stored_executable(id).await?;
        let checked = picked.to_owned();
        let old_target = before.target.clone();
        let (real_picked, real_old_target) = blocking(move || {
            validate::game_file(&checked)?;
            // The old target is read only if it passed the text checks: a hostile page may have
            // stored a UNC path there.
            let real_old = validate::launch_target(LaunchKind::Executable, &old_target)
                .ok()
                .and_then(|target| resolved_with_missing_tail(&target));
            Ok::<_, CoreError>((resolved_path(&checked), real_old))
        })
        .await??;

        let new = NewProgram {
            picked: picked.to_owned(),
            real: real_picked.unwrap_or_else(|| picked.to_owned()),
        };
        let (relocated, game_id) = write_tx(&self.pool, async |conn| {
            // Read again inside the transaction: the config may have changed while the picker was
            // open.
            let current = stored_in(conn, id).await?;
            require_executable(&current)?;
            reject_duplicate_elsewhere(conn, &validate::target_key(&new.picked), id).await?;

            let old = OldProgram {
                target: current.target.clone(),
                real: real_old_target,
            };
            let matchers = matchers::list_in(conn, current.game_id).await?;
            let suggestions = suggest(conn, current.game_id, &matchers, &old, &new).await?;

            let working_directory = moved_working_directory(&current, &new.picked);
            let confirmed = current.is_confirmed()
                || starts_only_the_program(
                    &new.picked,
                    current.launch_arguments.as_deref(),
                    working_directory.as_deref(),
                );
            let hash = confirmed.then(|| {
                confirmation_hash(
                    LaunchKind::Executable,
                    &new.picked,
                    current.launch_arguments.as_deref(),
                    working_directory.as_deref(),
                )
                .to_vec()
            });
            let config: LaunchConfig = sqlx::query_as(concat!(
                "UPDATE game_launch_config
                 SET target = ?2, working_directory = ?3, updated_at = ?4, target_key = ?5,
                     confirmed_hash = ?6
                 WHERE id = ?1
                 RETURNING ",
                config_columns!()
            ))
            .bind(id)
            .bind(&new.picked)
            .bind(working_directory)
            .bind(db::now())
            .bind(validate::target_key(&new.picked))
            .bind(hash)
            .fetch_one(&mut *conn)
            .await?;
            Ok((
                Relocated {
                    config,
                    suggestions,
                },
                current.game_id,
            ))
        })
        .await?;
        tracing::debug!(%game_id, config_id = %id, "launch config located");
        emit_changed(&self.events, game_id);
        Ok(relocated)
    }

    /// The config as the launcher reads it, if it belongs to a game that is not deleted and is an
    /// executable.
    async fn stored_executable(&self, id: LaunchConfigId) -> CoreResult<StoredLaunchConfig> {
        let mut conn = self.pool.acquire().await?;
        let config = stored_in(&mut conn, id).await?;
        require_executable(&config)?;
        Ok(config)
    }
}

/// The file that was picked: as given (the launch config keeps it, like a symbolic link's own
/// name), and with symbolic links resolved on Linux, which is how the tracker sees processes and
/// what the default matchers hold.
struct NewProgram {
    picked: String,
    real: String,
}

/// The target that the config had, and on Linux the same path with symbolic links resolved.
struct OldProgram {
    target: String,
    real: Option<String>,
}

impl OldProgram {
    /// The old path in every form a matcher may hold it in.
    fn paths(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.target.as_str()).chain(self.real.as_deref())
    }
}

/// Runs blocking file-system work off the async runtime.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> CoreResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| CoreError::Internal {
            detail: e.to_string(),
        })
}

/// Whether a config with these fields starts exactly what picking `program` in a native dialog
/// would give: no arguments, and a working directory that is empty or the program's own folder
/// ([ADR 0018]). Then the picked file is all there is to start, and the config may be confirmed
/// without the launcher's dialog. **Locate…** and a shortcut to the game's own program
/// (`Games::create_from_shortcut`) share this rule: in both, the user saw the program only, never
/// the other fields.
///
/// [ADR 0018]: ../../../../../docs/decisions/0018-launch-confirmations.md
pub(crate) fn starts_only_the_program(
    program: &str,
    arguments: Option<&str>,
    working_directory: Option<&str>,
) -> bool {
    arguments.is_none_or(is_blank)
        && working_directory
            .is_none_or(|directory| is_blank(directory) || is_folder_of(program, directory))
}

fn is_blank(text: &str) -> bool {
    text.trim().is_empty()
}

fn folder_of(path: &str) -> Option<&str> {
    Path::new(path).parent().and_then(Path::to_str)
}

fn file_name_of(path: &str) -> Option<&str> {
    Path::new(path)
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
}

/// Whether `directory` is the folder of the file `path`.
fn is_folder_of(path: &str, directory: &str) -> bool {
    folder_of(path).is_some_and(|folder| validate::same_folder(folder, directory))
}

/// The nearest parent of `target` that is a folder. Blocking; the caller checked the text.
fn nearest_folder(target: &str) -> Option<PathBuf> {
    Path::new(target)
        .ancestors()
        .skip(1)
        .find(|folder| std::fs::metadata(folder).is_ok_and(|metadata| metadata.is_dir()))
        .map(Path::to_path_buf)
}

/// On Linux, `path` with symbolic links resolved as far as it exists, and the rest as it is: the
/// form that a default matcher got while the file was still there. `None` elsewhere, or if no part
/// of the path exists. Blocking; the caller checked the text.
fn resolved_with_missing_tail(path: &str) -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let path = Path::new(path);
    path.ancestors().find_map(|existing| {
        let real = std::fs::canonicalize(existing).ok()?;
        let rest = path.strip_prefix(existing).ok()?;
        real.join(rest).into_os_string().into_string().ok()
    })
}

/// A config with its game's name and its stored confirmation. `launch_config.not_found` if there
/// is none, or its game is deleted.
async fn stored_in(
    conn: &mut SqliteConnection,
    id: LaunchConfigId,
) -> CoreResult<StoredLaunchConfig> {
    sqlx::query_as(
        "SELECT c.id, c.game_id, g.name AS game_name, c.name, c.kind, c.target,
                c.launch_arguments, c.working_directory, c.confirmed_hash
         FROM game_launch_config AS c
         JOIN game AS g ON g.id = c.game_id
         WHERE c.id = ?1 AND g.is_deleted = 0",
    )
    .bind(id)
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| CoreError::not_found(Entity::LaunchConfig, id))
}

fn require_executable(config: &StoredLaunchConfig) -> CoreResult<()> {
    if config.kind == LaunchKind::Executable {
        Ok(())
    } else {
        Err(CoreError::invalid(
            "Only a launch config that starts a program can be located, not a link",
        ))
    }
}

/// Fails with `game.conflict` if a launch config other than `except`, of a game that is not
/// deleted, already starts this executable: the rule of `reject_duplicate_target` for Add game,
/// without the config being changed.
async fn reject_duplicate_elsewhere(
    conn: &mut SqliteConnection,
    key: &str,
    except: LaunchConfigId,
) -> CoreResult<()> {
    let found: Option<(GameId, String)> = sqlx::query_as(
        "SELECT g.id, g.name
         FROM game_launch_config AS c
         JOIN game AS g ON g.id = c.game_id
         WHERE c.target_key = ?1 AND c.kind = ?2 AND c.id != ?3 AND g.is_deleted = 0
         ORDER BY g.created_at, g.id
         LIMIT 1",
    )
    .bind(key)
    .bind(LaunchKind::Executable)
    .bind(except)
    .fetch_optional(conn)
    .await?;
    match found {
        Some((id, name)) => Err(CoreError::conflict(
            Entity::Game,
            id,
            format!("\"{name}\" already starts this file"),
        )),
        None => Ok(()),
    }
}

/// The working directory after the target moves to `new_target`: the new program's folder if it
/// was the old target's folder, else as it was.
fn moved_working_directory(current: &StoredLaunchConfig, new_target: &str) -> Option<String> {
    match (&current.working_directory, folder_of(new_target)) {
        (Some(directory), Some(new_folder)) if is_folder_of(&current.target, directory) => {
            Some(new_folder.to_owned())
        }
        (directory, _) => directory.clone(),
    }
}

/// The matcher changes to offer for a move from `old` to `new`.
async fn suggest(
    conn: &mut SqliteConnection,
    game_id: GameId,
    matchers: &[Matcher],
    old: &OldProgram,
    new: &NewProgram,
) -> CoreResult<Vec<MatcherSuggestion>> {
    let old_name = file_name_of(&old.target);
    // Each new value, if it may be one: the same checks as a typed matcher gets.
    let new_name = file_name_of(&new.picked).filter(|name| {
        validate::matcher(MatcherKind::ExeName, name)
            .ok()
            .as_deref()
            == Some(*name)
    });
    let new_folder = folder_of(&new.real)
        .filter(|folder| validate::folder_too_broad(folder, home_folder().as_deref()).is_none())
        .filter(|folder| validate::matcher(MatcherKind::ExeFolder, folder).is_ok());
    let new_path = Some(new.real.as_str())
        .filter(|path| validate::matcher(MatcherKind::ExePath, path).is_ok());

    let taken = |kind: MatcherKind, value: &str| {
        matchers
            .iter()
            .any(|m| m.kind == kind && validate::same(&m.value, value))
    };
    let mut suggestions = Vec::new();
    for matcher in matchers {
        let new_value = match matcher.kind {
            MatcherKind::ExeName => old_name
                .filter(|old_name| validate::same(&matcher.value, old_name))
                .and(new_name)
                .filter(|name| !validate::same(&matcher.value, name)),
            MatcherKind::ExeFolder => old
                .paths()
                .filter_map(folder_of)
                .any(|folder| validate::same_folder(&matcher.value, folder))
                .then_some(new_folder)
                .flatten()
                .filter(|folder| !validate::same_folder(&matcher.value, folder)),
            MatcherKind::ExePath => old
                .paths()
                .any(|path| validate::same(&matcher.value, path))
                .then_some(new_path)
                .flatten()
                .filter(|path| !validate::same(&matcher.value, path)),
            MatcherKind::CmdlineContains => None,
        };
        let Some(new_value) = new_value else {
            continue;
        };
        if taken(matcher.kind, new_value) {
            continue;
        }
        // The new folder may be another game's: both games would then count the time of either.
        if matcher.kind == MatcherKind::ExeFolder
            && folder_of_another_game(conn, Some(game_id), new_value).await?
        {
            continue;
        }
        suggestions.push(MatcherSuggestion {
            matcher_id: matcher.id,
            kind: matcher.kind,
            old_value: matcher.value.clone(),
            new_value: new_value.to_owned(),
        });
    }
    Ok(suggestions)
}
