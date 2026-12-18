//! Errors of the desktop core, and the shape they take at the IPC boundary
//! (docs/architecture/overview.md § Errors).
//!
//! Every [`CoreError`] has a stable dotted [`code`](CoreError::code), such as `game.not_found`. The UI
//! branches on the code and never parses the message. Codes are part of the IPC contract: the test at
//! the end of this file lists them all, so a change cannot go unnoticed.
//!
//! Internal errors (database, migrations, I/O) show only a generic message. Their detail can hold
//! SQL or file paths, so it goes to the log, never to the UI.

use serde::Serialize;

use crate::backups::BackupFailure;
use crate::ids::{GameId, SessionId};
use crate::legacy::LegacyFailure;
use crate::model::{SessionSource, Timestamp};

/// The kind of record that an error is about. It is the first part of a `*.not_found` or
/// `*.conflict` code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Entity {
    LocalUser,
    Game,
    Session,
    LaunchConfig,
    Matcher,
    Theme,
}

impl Entity {
    /// The name used in error codes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LocalUser => "local_user",
            Self::Game => "game",
            Self::Session => "session",
            Self::LaunchConfig => "launch_config",
            Self::Matcher => "matcher",
            Self::Theme => "theme",
        }
    }

    /// The name used in messages.
    const fn label(self) -> &'static str {
        match self {
            Self::LocalUser => "Local user",
            Self::Game => "Game",
            Self::Session => "Session",
            Self::LaunchConfig => "Launch config",
            Self::Matcher => "Process matcher",
            Self::Theme => "Theme",
        }
    }
}

/// Why the launcher could not start a game (docs/architecture/desktop.md § Launcher, ADR 0018). The
/// second part of a `launcher.*` code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LaunchFailure {
    /// The game has no launch config, so there is no default to start.
    NoLaunchConfig,
    /// The stored config no longer passes the checks of a saved config (it may have been written
    /// by a hostile page, or by an older version), or its arguments cannot be split.
    InvalidConfig,
    /// The executable does not exist. The UI offers **Locate…** for this one.
    TargetMissing,
    /// The target exists but is no program this PC can run: a folder, a file without an execute
    /// bit, or a file the system refuses to run.
    NotExecutable,
    /// The working directory of the config does not exist or is no folder.
    WorkingDirectoryMissing,
    /// The URI's scheme is one that the launcher never opens (`ms-msdt:`, `search-ms:`, …).
    SchemeRefused,
    /// Starting the process or opening the URI failed for another reason.
    SpawnFailed,
    /// A restore of the game's saves runs ([ADR 0028] § Restore): the game is not started until
    /// it ends.
    ///
    /// [ADR 0028]: ../../docs/decisions/0028-save-snapshots-and-restore.md
    RestoreRunning,
}

impl LaunchFailure {
    /// The name used in error codes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoLaunchConfig => "no_launch_config",
            Self::InvalidConfig => "invalid_config",
            Self::TargetMissing => "target_missing",
            Self::NotExecutable => "not_executable",
            Self::WorkingDirectoryMissing => "working_directory_missing",
            Self::SchemeRefused => "scheme_refused",
            Self::SpawnFailed => "spawn_failed",
            Self::RestoreRunning => "restore_running",
        }
    }
}

/// Why a cloud call failed ([ADR 0044], [ADR 0047]). The second part of a `cloud.*` code. The
/// message is a fixed text: never a token, and never the server's own words.
///
/// [ADR 0044]: ../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
/// [ADR 0047]: ../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CloudFailure {
    /// The text is no server address that the desktop accepts: a scheme other than `http` or
    /// `https`, user info, a query, a fragment, a path, or too long.
    UrlInvalid,
    /// `cloud_account_change_url` takes only an `https` address.
    HttpsRequired,
    /// The account was paired over `https`; the same host over `http` is refused.
    SchemeDowngrade,
    /// The server did not answer: DNS, TCP, TLS, or a timeout.
    Unreachable,
    /// The server answered with something that is not the GTT API: a redirect, an unexpected
    /// status, a body that is too large or not the expected JSON.
    BadResponse,
    /// The server answered with an error code that this call does not expect. `details` hold
    /// `status` and the server's `code`.
    ServerError,
    /// The server speaks an older sync API (`api_version` below the desktop's).
    ServerTooOld,
    /// The server speaks a newer sync API.
    ServerTooNew,
    /// The server needs a newer desktop (`min_desktop_version`).
    DesktopTooOld,
    /// The server has no admin yet (`setup_required`). `details` hold `registration_mode`.
    ServerNotSetUp,
    /// Nobody finished the pairing in the browser within 10 minutes.
    PairingTimeout,
    /// The server refused the code, or the loopback listener gave up.
    PairingFailed,
    /// The system could not open the browser.
    OpenFailed,
    /// There is no cloud account.
    NoAccount,
    /// The account must be disconnected, or need a new pairing, for this (Forget server).
    AccountActive,
    /// The account is not connected (`active`) for this call.
    NotConnected,
    /// The server refused the stored token: pair again.
    NeedsReauth,
    /// The new address answered for another device (Change address).
    DeviceMismatch,
    /// `cloud_connect_replace` with no pairing that waits for the answer.
    NoPendingPairing,
    /// The server knows no such user game of this user (deleted, or another user's).
    UserGameNotFound,
    /// SteamGridDB does not know the SGDB ID (`games.sgdb_unknown`).
    SgdbUnknown,
    /// The game's imported playtime is out of the server's range (`games.offset_out_of_range`).
    OffsetOutOfRange,
    /// The server asks to wait (`429`, or `503` with `Retry-After`). `details` hold
    /// `retry_after_secs` when the server sent it.
    RateLimited,
}

impl CloudFailure {
    /// The name used in error codes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UrlInvalid => "url_invalid",
            Self::HttpsRequired => "https_required",
            Self::SchemeDowngrade => "scheme_downgrade",
            Self::Unreachable => "unreachable",
            Self::BadResponse => "bad_response",
            Self::ServerError => "server_error",
            Self::ServerTooOld => "server_too_old",
            Self::ServerTooNew => "server_too_new",
            Self::DesktopTooOld => "desktop_too_old",
            Self::ServerNotSetUp => "server_not_set_up",
            Self::PairingTimeout => "pairing_timeout",
            Self::PairingFailed => "pairing_failed",
            Self::OpenFailed => "open_failed",
            Self::NoAccount => "no_account",
            Self::AccountActive => "account_active",
            Self::NotConnected => "not_connected",
            Self::NeedsReauth => "needs_reauth",
            Self::DeviceMismatch => "device_mismatch",
            Self::NoPendingPairing => "no_pending_pairing",
            Self::UserGameNotFound => "user_game_not_found",
            Self::SgdbUnknown => "sgdb_unknown",
            Self::OffsetOutOfRange => "offset_out_of_range",
            Self::RateLimited => "rate_limited",
        }
    }

    /// The text for the user.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::UrlInvalid => {
                "Enter the server address as https://host or https://host:port, with no path, \
                 query or user name"
            }
            Self::HttpsRequired => "The new address must start with https://",
            Self::SchemeDowngrade => {
                "This PC connected to the server over HTTPS. It does not connect to it over plain \
                 HTTP"
            }
            Self::Unreachable => "The server did not answer. Check the address and the network",
            Self::BadResponse => "The address did not answer as a Gameplay Time Tracker server",
            Self::ServerError => "The server refused the request",
            Self::ServerTooOld => {
                "The server is too old for this version of the app. Update the server"
            }
            Self::ServerTooNew => {
                "The server is newer than this version of the app. Update the app"
            }
            Self::DesktopTooOld => "The server needs a newer version of the app. Update the app",
            Self::ServerNotSetUp => {
                "The server has no admin account yet. Open it in a web browser to set it up"
            }
            Self::PairingTimeout => "The sign-in in the browser was not finished within 10 minutes",
            Self::PairingFailed => "The server did not accept the sign-in. Try again",
            Self::OpenFailed => "The system could not open the page in a web browser",
            Self::NoAccount => "This PC is not connected to a server",
            Self::AccountActive => "Disconnect from the server first",
            Self::NotConnected => "This PC is not connected to the server right now",
            Self::NeedsReauth => "The server signed this PC out. Connect again",
            Self::DeviceMismatch => {
                "The new address belongs to another server, or the server does not know this PC"
            }
            Self::NoPendingPairing => "No connection waits for an answer",
            Self::UserGameNotFound => "The server no longer has this game. Reload the list",
            Self::SgdbUnknown => "SteamGridDB does not know this game",
            Self::OffsetOutOfRange => {
                "The server does not accept the imported playtime of this game"
            }
            Self::RateLimited => "The server is busy. Try again in a moment",
        }
    }
}

/// An error from the desktop core.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    /// The record does not exist. A soft-deleted game counts as not found.
    #[error("{} not found", entity.label())]
    NotFound { entity: Entity, id: Option<String> },

    /// The input breaks a rule, for example a session that ends before it starts.
    #[error("{message}")]
    Validation {
        field: Option<String>,
        message: String,
    },

    /// `settings_set` named a key that the registry does not know.
    #[error("Unknown setting `{key}`")]
    UnknownSetting { key: String },

    /// The value does not have the setting's type, or is out of its range.
    #[error("Invalid value for setting `{key}`: {reason}")]
    InvalidSetting { key: String, reason: String },

    /// The change clashes with the current state, for example a second running session for one
    /// game. `id` names the record it clashes with, if there is one.
    #[error("{message}")]
    Conflict {
        entity: Entity,
        id: Option<String>,
        message: String,
    },

    /// A manual session overlaps a session of the same game ([ADR 0025]). The fields name the
    /// first overlapping session by `started_at`; `ended_at` is `None` for a running session or
    /// one the tracker has not written yet.
    ///
    /// [ADR 0025]: ../../docs/decisions/0025-manual-sessions-and-session-deletion.md
    #[error("{}", overlap_message(*session_source))]
    SessionOverlap {
        session_id: SessionId,
        started_at: Timestamp,
        ended_at: Option<Timestamp>,
        /// Not `source`: thiserror would take a field of that name for the error's cause.
        session_source: SessionSource,
    },

    /// The session still runs, so it cannot be deleted. `id` names it.
    #[error("The session is still running. It can be deleted after it ends")]
    SessionRunning { id: SessionId },

    /// The game is not deleted, so it cannot be purged or restored ([ADR 0050]). `id` names it.
    ///
    /// [ADR 0050]: ../../docs/decisions/0050-the-deleted-games-view-on-the-desktop.md
    #[error("The game is not deleted")]
    GameNotDeleted { id: GameId },

    /// A cloud account already exists. In M6 the desktop connects to one server: connecting to
    /// another needs **Forget server** first ([ADR 0044]).
    ///
    /// [ADR 0044]: ../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
    #[error("This PC is already connected to a server. Forget that server first")]
    CloudAccountExists,

    /// A cloud call failed ([`CloudFailure`]). `details` hold codes and numbers only, never a
    /// token or an address.
    #[error("{}", failure.message())]
    Cloud {
        failure: CloudFailure,
        details: Option<serde_json::Value>,
    },

    /// The launcher could not start a game. `details` names the launch config
    /// (`launch_config_id`), or the game (`game_id`) for [`LaunchFailure::NoLaunchConfig`]. The
    /// message never holds the target: it can be a path. A [`LaunchFailure::NotExecutable`] for a
    /// `.exe` on Linux also has `windows_exe: true`.
    #[error("{message}")]
    Launch {
        failure: LaunchFailure,
        details: serde_json::Value,
        message: String,
    },

    /// The record is read-only, for example a built-in theme. `id` names it.
    #[error("{message}")]
    ReadOnly {
        entity: Entity,
        id: String,
        message: String,
    },

    /// A database error. The detail stays in the log.
    #[error("Database error")]
    Database(#[from] sqlx::Error),

    /// A migration failed while the core opened the database. The detail stays in the log.
    #[error("Database migration failed")]
    Migration(#[from] sqlx::migrate::MigrateError),

    /// A file system error. The detail (which can hold a path) stays in the log.
    #[error("File system error")]
    Io(#[from] std::io::Error),

    /// A bug in the core: a state that should not be possible. The detail stays in the log.
    #[error("Internal error")]
    Internal { detail: String },

    /// No credential store can keep a secret: the OS store cannot be opened, and there is no
    /// fallback file (Windows never uses one). See [`crate::secrets`].
    #[error("No credential store is available on this system, so the key cannot be saved")]
    SecretsUnavailable,

    /// The OS credential store answered with an error, for example a locked keyring or a dismissed
    /// unlock prompt. The detail (never the secret) stays in the log.
    #[error("The system keyring refused the request. Unlock it and try again")]
    SecretStore { detail: String },

    /// The secrets file exists but is not safe to read, or is damaged. `reason` is a fixed text,
    /// never the file's content or its path.
    #[error("The saved key was not read because {reason}. Remove the key and save it again")]
    SecretFileRejected { reason: &'static str },

    /// A SteamGridDB call failed. The code is the client's own stable code (`sgdb.unauthorized`,
    /// `sgdb.rate_limited`, …), and its text never holds the key or a URL.
    #[error("{0}")]
    Sgdb(sgdb::SgdbError),

    /// A SteamGridDB lookup needs the user's API key, and none is stored.
    #[error("Add a SteamGridDB API key in the settings to fetch images")]
    SgdbKeyMissing,

    /// An image could not be used: it is damaged, too large, or not one of the formats the app
    /// reads. `reason` is a fixed text, never data from the file.
    #[error("The image cannot be used: {reason}")]
    ImageRejected { reason: &'static str },

    /// The source had no image to take: an executable without an icon, a game without an icon to
    /// make a hero from, or no image on SteamGridDB. `reason` is a fixed text.
    #[error("{reason}")]
    NoImage { reason: &'static str },

    /// The asset pipeline cannot do this yet, or not on this system. `reason` is a fixed text.
    #[error("{reason}")]
    AssetsUnsupported { reason: &'static str },

    /// The database backup before an import failed, so the import stopped before it wrote
    /// anything ([ADR 0026]). The detail (which can hold a path) stays in the log.
    ///
    /// [ADR 0026]: ../../docs/decisions/0026-database-backup.md
    #[error("The database could not be backed up, so nothing was imported")]
    BackupFailed { detail: String },

    /// An export file cannot be imported: it is no GTT export, it is damaged, or a value in it
    /// breaks a rule ([ADR 0024]). `details` name the array, the index and the field, never the
    /// value; the message is a fixed text with that location. Nothing was written.
    ///
    /// [ADR 0024]: ../../docs/decisions/0024-export-format-and-import-safety-in-m3.md
    #[error("{message}")]
    TransferInvalid {
        message: String,
        details: Option<serde_json::Value>,
    },

    /// An export file is larger than the import reads ([ADR 0024]).
    ///
    /// [ADR 0024]: ../../docs/decisions/0024-export-format-and-import-safety-in-m3.md
    #[error("The file is larger than {max_mib} MiB, so it cannot be an export of GTT")]
    TransferTooLarge { max_mib: u64 },

    /// An export file has a newer format version than this build reads ([ADR 0024]).
    ///
    /// [ADR 0024]: ../../docs/decisions/0024-export-format-and-import-safety-in-m3.md
    #[error(
        "The file uses export format version {found}, and this version of GTT reads up to \
         version {supported}. Update GTT to import it"
    )]
    TransferUnsupportedVersion { found: u64, supported: u64 },

    /// A replace import was asked while a game runs ([ADR 0024]): it would delete the game under
    /// the tracker.
    ///
    /// [ADR 0024]: ../../docs/decisions/0024-export-format-and-import-safety-in-m3.md
    #[error("A game is running. Close it, then replace the data")]
    TransferSessionRunning,
    /// The v2.0.0 importer cannot use the files ([ADR 0027]). The message is a fixed text for the
    /// failure, never data from the file or a path.
    ///
    /// [ADR 0027]: ../../docs/decisions/0027-v2-importer-in-m3.md
    #[error("{}", failure.message())]
    Legacy { failure: LegacyFailure },

    /// A save backup failed or was refused ([ADR 0028]). The message is a fixed text, never a
    /// path; `details` hold IDs and reason codes only.
    ///
    /// [ADR 0028]: ../../docs/decisions/0028-save-snapshots-and-restore.md
    #[error("{message}")]
    Backup {
        failure: BackupFailure,
        message: String,
        details: Option<serde_json::Value>,
    },
}

impl From<CloudFailure> for CoreError {
    fn from(failure: CloudFailure) -> Self {
        Self::Cloud {
            failure,
            details: None,
        }
    }
}

impl From<sgdb::SgdbError> for CoreError {
    fn from(error: sgdb::SgdbError) -> Self {
        Self::Sgdb(error)
    }
}

impl CoreError {
    #[must_use]
    pub fn not_found(entity: Entity, id: impl ToString) -> Self {
        Self::NotFound {
            entity,
            id: Some(id.to_string()),
        }
    }

    #[must_use]
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Validation {
            field: None,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn invalid_field(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Validation {
            field: Some(field.into()),
            message: message.into(),
        }
    }

    #[must_use]
    pub fn conflict(entity: Entity, id: impl ToString, message: impl Into<String>) -> Self {
        Self::Conflict {
            entity,
            id: Some(id.to_string()),
            message: message.into(),
        }
    }

    /// The stable error code that the UI branches on.
    #[must_use]
    pub fn code(&self) -> String {
        match self {
            Self::NotFound { entity, .. } => format!("{}.not_found", entity.as_str()),
            Self::Validation { .. } => "validation.invalid".to_owned(),
            Self::UnknownSetting { .. } => "settings.unknown_key".to_owned(),
            Self::InvalidSetting { .. } => "settings.invalid_value".to_owned(),
            Self::Conflict { entity, .. } => format!("{}.conflict", entity.as_str()),
            Self::SessionOverlap { .. } => "session.overlap".to_owned(),
            Self::SessionRunning { .. } => "session.running".to_owned(),
            Self::GameNotDeleted { .. } => "game.not_deleted".to_owned(),
            Self::CloudAccountExists => "cloud.account_exists".to_owned(),
            Self::Cloud { failure, .. } => format!("cloud.{}", failure.as_str()),
            Self::Launch { failure, .. } => format!("launcher.{}", failure.as_str()),
            Self::ReadOnly { entity, .. } => format!("{}.read_only", entity.as_str()),
            Self::Database(_) => "internal.database".to_owned(),
            Self::Migration(_) => "internal.migration".to_owned(),
            Self::Io(_) => "internal.io".to_owned(),
            Self::Internal { .. } => "internal.unexpected".to_owned(),
            Self::SecretsUnavailable => "secrets.unavailable".to_owned(),
            Self::SecretStore { .. } => "secrets.store_failed".to_owned(),
            Self::SecretFileRejected { .. } => "secrets.file_rejected".to_owned(),
            Self::Sgdb(error) => error.code().to_owned(),
            Self::SgdbKeyMissing => "sgdb.no_key".to_owned(),
            Self::ImageRejected { .. } => "assets.invalid_image".to_owned(),
            Self::NoImage { .. } => "assets.no_image".to_owned(),
            Self::AssetsUnsupported { .. } => "assets.unsupported".to_owned(),
            Self::BackupFailed { .. } => "transfer.backup_failed".to_owned(),
            Self::TransferInvalid { .. } => "transfer.invalid_file".to_owned(),
            Self::TransferTooLarge { .. } => "transfer.too_large".to_owned(),
            Self::TransferUnsupportedVersion { .. } => "transfer.unsupported_version".to_owned(),
            Self::TransferSessionRunning => "transfer.session_running".to_owned(),
            Self::Legacy { failure } => format!("legacy.{}", failure.as_str()),
            Self::Backup { failure, .. } => format!("backups.{}", failure.as_str()),
        }
    }

    /// True for errors that are bugs or environment failures, not the user's input.
    #[must_use]
    pub const fn is_internal(&self) -> bool {
        matches!(
            self,
            Self::Database(_)
                | Self::Migration(_)
                | Self::Io(_)
                | Self::Internal { .. }
                | Self::SecretStore { .. }
        )
    }

    /// True when SQLite reports that the database file is damaged or is no database at all
    /// (`SQLITE_CORRUPT`, `SQLITE_NOTADB`, with any extended code), when the core opens it or runs
    /// a migration. The shell then offers to move the file aside and start with an empty one.
    #[must_use]
    pub fn is_corrupt_database(&self) -> bool {
        /// `SQLITE_CORRUPT` and `SQLITE_NOTADB`, the primary result codes.
        const CORRUPT: i64 = 11;
        const NOTADB: i64 = 26;
        // An extended result code keeps the primary code in its low byte.
        self.sqlite_code()
            .is_some_and(|code| matches!(code & 0xff, CORRUPT | NOTADB))
    }

    /// The extended SQLite result code of a database error (also inside a migration error), for
    /// the log: `5` is `SQLITE_BUSY`, `8` `SQLITE_READONLY`, `26` `SQLITE_NOTADB`. It never holds
    /// a path or SQL.
    #[must_use]
    pub fn sqlite_code(&self) -> Option<i64> {
        let source = match self {
            Self::Database(source)
            | Self::Migration(
                sqlx::migrate::MigrateError::Execute(source)
                | sqlx::migrate::MigrateError::ExecuteMigration(source, _),
            ) => source,
            _ => return None,
        };
        source
            .as_database_error()
            .and_then(|e| e.code())
            .and_then(|code| code.parse::<i64>().ok())
    }

    fn details(&self) -> Option<serde_json::Value> {
        match self {
            Self::NotFound { id: Some(id), .. }
            | Self::Conflict { id: Some(id), .. }
            | Self::ReadOnly { id, .. } => Some(serde_json::json!({ "id": id })),
            Self::Validation {
                field: Some(field), ..
            } => Some(serde_json::json!({ "field": field })),
            Self::UnknownSetting { key } | Self::InvalidSetting { key, .. } => {
                Some(serde_json::json!({ "key": key }))
            }
            Self::Launch { details, .. } => Some(details.clone()),
            Self::SessionOverlap {
                session_id,
                started_at,
                ended_at,
                session_source,
            } => Some(serde_json::json!({
                "session_id": session_id,
                "started_at": started_at,
                "ended_at": ended_at,
                "source": session_source,
            })),
            Self::SessionRunning { id } => Some(serde_json::json!({ "id": id })),
            Self::GameNotDeleted { id } => Some(serde_json::json!({ "id": id })),
            Self::TransferInvalid { details, .. } => details.clone(),
            Self::TransferUnsupportedVersion { found, supported } => Some(serde_json::json!({
                "found": found,
                "supported": supported,
            })),
            Self::Sgdb(sgdb::SgdbError::RateLimited {
                retry_after: Some(after),
            }) => Some(serde_json::json!({ "retry_after_secs": after.as_secs() })),
            Self::Legacy { failure } => failure.details(),
            Self::Backup { details, .. } | Self::Cloud { details, .. } => details.clone(),
            _ => None,
        }
    }
}

/// The text of [`CoreError::SessionOverlap`]. It names the kind of session in the way; the UI shows
/// its times from the details, in the user's time zone.
fn overlap_message(source: SessionSource) -> &'static str {
    match source {
        SessionSource::Tracked => {
            "The time overlaps a tracked session of this game. Choose another time, or delete that session"
        }
        SessionSource::Manual => {
            "The time overlaps a manual session of this game. Choose another time, or delete that session"
        }
        SessionSource::Imported => {
            "The time overlaps the imported session of this game. Choose another time, or delete that session"
        }
    }
}

/// The error as the UI receives it: `{ code, message, details? }`. The Tauri shell sends it across
/// IPC unchanged.
#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
pub struct ErrorPayload {
    /// Stable dotted code, for example `game.not_found`. The UI branches on this.
    pub code: String,
    /// Text for a person to read. The UI must not parse it.
    pub message: String,
    /// Structured context, for example `{ "id": … }` or `{ "key": … }`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

impl From<&CoreError> for ErrorPayload {
    /// Logs the detail of an internal error, which the payload leaves out.
    fn from(error: &CoreError) -> Self {
        let code = error.code();
        match error {
            CoreError::Database(source) => {
                tracing::error!(%code, error = %source, "database error")
            }
            CoreError::Migration(source) => {
                tracing::error!(%code, error = %source, "migration error");
            }
            CoreError::Io(source) => tracing::error!(%code, error = %source, "i/o error"),
            CoreError::Internal { detail } => tracing::error!(%code, %detail, "internal error"),
            CoreError::SecretStore { detail } => {
                tracing::error!(%code, %detail, "credential store error");
            }
            CoreError::BackupFailed { detail } => {
                tracing::debug!(%code, %detail, "database backup error");
            }
            _ => {}
        }
        Self {
            message: error.to_string(),
            details: error.details(),
            code,
        }
    }
}

impl From<CoreError> for ErrorPayload {
    fn from(error: CoreError) -> Self {
        Self::from(&error)
    }
}

pub type CoreResult<T> = Result<T, CoreError>;

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(failure: LaunchFailure) -> CoreError {
        CoreError::Launch {
            failure,
            details: serde_json::json!({ "launch_config_id": "c" }),
            message: "m".into(),
        }
    }

    /// Every code the core can send. These are an IPC contract: change one only together with the UI,
    /// and on purpose.
    #[test]
    fn error_codes_are_stable() {
        let cases: Vec<(CoreError, &str)> = vec![
            (
                CoreError::not_found(Entity::LocalUser, "x"),
                "local_user.not_found",
            ),
            (CoreError::not_found(Entity::Game, "x"), "game.not_found"),
            (
                CoreError::not_found(Entity::Session, "x"),
                "session.not_found",
            ),
            (
                CoreError::not_found(Entity::LaunchConfig, "x"),
                "launch_config.not_found",
            ),
            (
                CoreError::not_found(Entity::Matcher, "x"),
                "matcher.not_found",
            ),
            (CoreError::invalid("x"), "validation.invalid"),
            (
                CoreError::UnknownSetting { key: "x".into() },
                "settings.unknown_key",
            ),
            (
                CoreError::InvalidSetting {
                    key: "x".into(),
                    reason: "y".into(),
                },
                "settings.invalid_value",
            ),
            (
                CoreError::conflict(Entity::LocalUser, "x", "m"),
                "local_user.conflict",
            ),
            (CoreError::conflict(Entity::Game, "x", "m"), "game.conflict"),
            (
                CoreError::conflict(Entity::Session, "x", "m"),
                "session.conflict",
            ),
            (
                CoreError::conflict(Entity::LaunchConfig, "x", "m"),
                "launch_config.conflict",
            ),
            (
                CoreError::conflict(Entity::Matcher, "x", "m"),
                "matcher.conflict",
            ),
            (CoreError::not_found(Entity::Theme, "x"), "theme.not_found"),
            (
                CoreError::SessionOverlap {
                    session_id: SessionId::from_uuid(uuid::Uuid::nil()),
                    started_at: 0,
                    ended_at: None,
                    session_source: SessionSource::Tracked,
                },
                "session.overlap",
            ),
            (
                CoreError::SessionRunning {
                    id: SessionId::from_uuid(uuid::Uuid::nil()),
                },
                "session.running",
            ),
            (
                CoreError::GameNotDeleted {
                    id: GameId::from_uuid(uuid::Uuid::nil()),
                },
                "game.not_deleted",
            ),
            (CoreError::CloudAccountExists, "cloud.account_exists"),
            (
                CoreError::conflict(Entity::Theme, "x", "m"),
                "theme.conflict",
            ),
            (
                CoreError::ReadOnly {
                    entity: Entity::Theme,
                    id: "x".into(),
                    message: "m".into(),
                },
                "theme.read_only",
            ),
            (
                CoreError::Database(sqlx::Error::PoolClosed),
                "internal.database",
            ),
            (
                launch(LaunchFailure::NoLaunchConfig),
                "launcher.no_launch_config",
            ),
            (
                launch(LaunchFailure::InvalidConfig),
                "launcher.invalid_config",
            ),
            (
                launch(LaunchFailure::TargetMissing),
                "launcher.target_missing",
            ),
            (
                launch(LaunchFailure::NotExecutable),
                "launcher.not_executable",
            ),
            (
                launch(LaunchFailure::WorkingDirectoryMissing),
                "launcher.working_directory_missing",
            ),
            (
                launch(LaunchFailure::SchemeRefused),
                "launcher.scheme_refused",
            ),
            (launch(LaunchFailure::SpawnFailed), "launcher.spawn_failed"),
            (
                launch(LaunchFailure::RestoreRunning),
                "launcher.restore_running",
            ),
            (
                CoreError::Migration(sqlx::migrate::MigrateError::VersionMissing(1)),
                "internal.migration",
            ),
            (CoreError::Io(std::io::Error::other("x")), "internal.io"),
            (
                CoreError::Internal { detail: "x".into() },
                "internal.unexpected",
            ),
            (CoreError::SecretsUnavailable, "secrets.unavailable"),
            (
                CoreError::SecretStore { detail: "x".into() },
                "secrets.store_failed",
            ),
            (
                CoreError::SecretFileRejected { reason: "x" },
                "secrets.file_rejected",
            ),
            (CoreError::Sgdb(sgdb::SgdbError::NotFound), "sgdb.not_found"),
            (
                CoreError::Sgdb(sgdb::SgdbError::Unauthorized),
                "sgdb.unauthorized",
            ),
            (CoreError::SgdbKeyMissing, "sgdb.no_key"),
            (
                CoreError::ImageRejected { reason: "x" },
                "assets.invalid_image",
            ),
            (CoreError::NoImage { reason: "x" }, "assets.no_image"),
            (
                CoreError::AssetsUnsupported { reason: "x" },
                "assets.unsupported",
            ),
            (
                CoreError::BackupFailed { detail: "x".into() },
                "transfer.backup_failed",
            ),
            (
                CoreError::TransferInvalid {
                    message: "x".into(),
                    details: None,
                },
                "transfer.invalid_file",
            ),
            (
                CoreError::TransferTooLarge { max_mib: 32 },
                "transfer.too_large",
            ),
            (
                CoreError::TransferUnsupportedVersion {
                    found: 2,
                    supported: 1,
                },
                "transfer.unsupported_version",
            ),
            (
                CoreError::TransferSessionRunning,
                "transfer.session_running",
            ),
            (
                CoreError::Legacy {
                    failure: LegacyFailure::NotFound,
                },
                "legacy.not_found",
            ),
            (
                CoreError::Legacy {
                    failure: LegacyFailure::FileRejected,
                },
                "legacy.file_rejected",
            ),
            (
                CoreError::Legacy {
                    failure: LegacyFailure::TooLarge,
                },
                "legacy.too_large",
            ),
            (
                CoreError::Legacy {
                    failure: LegacyFailure::Damaged,
                },
                "legacy.damaged",
            ),
            (
                CoreError::Legacy {
                    failure: LegacyFailure::UnsupportedVersion,
                },
                "legacy.unsupported_version",
            ),
        ];
        let mut cases = cases;
        for (failure, code) in [
            (BackupFailure::NoConfig, "backups.no_config"),
            (BackupFailure::SavePathMissing, "backups.save_path_missing"),
            (
                BackupFailure::SavePathRejected,
                "backups.save_path_rejected",
            ),
            (BackupFailure::UnsafePath, "backups.unsafe_path"),
            (BackupFailure::TooManyFiles, "backups.too_many_files"),
            (BackupFailure::NothingToBackUp, "backups.nothing_to_back_up"),
            (BackupFailure::FileChanged, "backups.file_changed"),
            (BackupFailure::BlobCorrupt, "backups.blob_corrupt"),
            (BackupFailure::GameRunning, "backups.game_running"),
            (BackupFailure::Busy, "backups.busy"),
            (BackupFailure::RootUnavailable, "backups.root_unavailable"),
            (BackupFailure::WriteFailed, "backups.write_failed"),
            (
                BackupFailure::SnapshotNotFound,
                "backups.snapshot_not_found",
            ),
            (BackupFailure::RootRejected, "backups.root_rejected"),
            (BackupFailure::MoveFailed, "backups.move_failed"),
        ] {
            cases.push((CoreError::from(failure), code));
        }
        for (failure, code) in [
            (CloudFailure::UrlInvalid, "cloud.url_invalid"),
            (CloudFailure::HttpsRequired, "cloud.https_required"),
            (CloudFailure::SchemeDowngrade, "cloud.scheme_downgrade"),
            (CloudFailure::Unreachable, "cloud.unreachable"),
            (CloudFailure::BadResponse, "cloud.bad_response"),
            (CloudFailure::ServerError, "cloud.server_error"),
            (CloudFailure::ServerTooOld, "cloud.server_too_old"),
            (CloudFailure::ServerTooNew, "cloud.server_too_new"),
            (CloudFailure::DesktopTooOld, "cloud.desktop_too_old"),
            (CloudFailure::ServerNotSetUp, "cloud.server_not_set_up"),
            (CloudFailure::PairingTimeout, "cloud.pairing_timeout"),
            (CloudFailure::PairingFailed, "cloud.pairing_failed"),
            (CloudFailure::OpenFailed, "cloud.open_failed"),
            (CloudFailure::NoAccount, "cloud.no_account"),
            (CloudFailure::AccountActive, "cloud.account_active"),
            (CloudFailure::NotConnected, "cloud.not_connected"),
            (CloudFailure::NeedsReauth, "cloud.needs_reauth"),
            (CloudFailure::DeviceMismatch, "cloud.device_mismatch"),
            (CloudFailure::NoPendingPairing, "cloud.no_pending_pairing"),
            (CloudFailure::UserGameNotFound, "cloud.user_game_not_found"),
            (CloudFailure::SgdbUnknown, "cloud.sgdb_unknown"),
            (CloudFailure::OffsetOutOfRange, "cloud.offset_out_of_range"),
            (CloudFailure::RateLimited, "cloud.rate_limited"),
        ] {
            cases.push((CoreError::from(failure), code));
        }
        for (error, code) in &cases {
            assert_eq!(error.code(), *code, "{error:?}");
        }
    }

    #[test]
    fn internal_errors_do_not_leak_their_detail() {
        let io = std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "/home/someone/.local/share/GameplayTimeTracker/gtt.db",
        );
        let errors = [
            CoreError::Io(io),
            CoreError::Database(sqlx::Error::Protocol("SELECT secret FROM table".into())),
            CoreError::Internal {
                detail: "SELECT 1".into(),
            },
            CoreError::SecretStore {
                detail: "/org/freedesktop/secrets SELECT".into(),
            },
        ];
        for error in &errors {
            assert!(error.is_internal());
            let payload = ErrorPayload::from(error);
            assert!(!payload.message.contains('/'), "{}", payload.message);
            assert!(!payload.message.contains("SELECT"), "{}", payload.message);
            assert_eq!(payload.details, None);
        }
    }

    #[test]
    fn payload_serializes_as_the_ipc_shape() {
        let payload = ErrorPayload::from(CoreError::not_found(Entity::Game, "abc"));
        let json = serde_json::to_value(&payload).unwrap_or_default();
        assert_eq!(
            json,
            serde_json::json!({
                "code": "game.not_found",
                "message": "Game not found",
                "details": { "id": "abc" },
            })
        );

        let payload = ErrorPayload::from(CoreError::invalid("Bad"));
        let json = serde_json::to_value(&payload).unwrap_or_default();
        assert_eq!(
            json,
            serde_json::json!({ "code": "validation.invalid", "message": "Bad" })
        );
    }

    #[test]
    fn launch_errors_carry_their_details() {
        let payload = ErrorPayload::from(launch(LaunchFailure::TargetMissing));
        assert_eq!(
            serde_json::to_value(&payload).unwrap_or_default(),
            serde_json::json!({
                "code": "launcher.target_missing",
                "message": "m",
                "details": { "launch_config_id": "c" },
            })
        );
    }

    #[test]
    fn sgdb_errors_keep_the_client_code_and_the_retry_delay() {
        let payload = ErrorPayload::from(CoreError::Sgdb(sgdb::SgdbError::RateLimited {
            retry_after: Some(std::time::Duration::from_secs(30)),
        }));
        assert_eq!(payload.code, "sgdb.rate_limited");
        assert_eq!(
            payload.details,
            Some(serde_json::json!({ "retry_after_secs": 30 }))
        );
        let payload = ErrorPayload::from(CoreError::Sgdb(sgdb::SgdbError::Server { status: 503 }));
        assert_eq!(payload.code, "sgdb.server_error");
        assert!(!payload.message.contains("http"), "{}", payload.message);
    }

    #[test]
    fn session_errors_carry_the_session() {
        let id = SessionId::from_uuid(uuid::Uuid::nil());
        let payload = ErrorPayload::from(CoreError::SessionOverlap {
            session_id: id,
            started_at: 1_000,
            ended_at: None,
            session_source: SessionSource::Imported,
        });
        assert_eq!(
            serde_json::to_value(&payload).unwrap_or_default(),
            serde_json::json!({
                "code": "session.overlap",
                "message": "The time overlaps the imported session of this game. Choose another time, or delete that session",
                "details": {
                    "session_id": "00000000-0000-0000-0000-000000000000",
                    "started_at": 1_000,
                    "ended_at": null,
                    "source": "imported",
                },
            })
        );
        let payload = ErrorPayload::from(CoreError::SessionRunning { id });
        assert_eq!(payload.code, "session.running");
        assert_eq!(
            payload.details,
            Some(serde_json::json!({ "id": "00000000-0000-0000-0000-000000000000" }))
        );
    }

    #[test]
    fn settings_errors_carry_the_key() {
        let payload = ErrorPayload::from(CoreError::InvalidSetting {
            key: "ui.layout".into(),
            reason: "expected one of horizontal, vertical, compact".into(),
        });
        assert_eq!(
            payload.details,
            Some(serde_json::json!({ "key": "ui.layout" }))
        );
        assert!(payload.message.contains("ui.layout"));
    }
}
