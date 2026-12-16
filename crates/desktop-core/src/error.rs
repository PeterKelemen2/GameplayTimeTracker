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

/// The kind of record that an error is about. It is the first part of a `*.not_found` or
/// `*.conflict` code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Entity {
    LocalUser,
    Game,
    Session,
    LaunchConfig,
    Matcher,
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
            Self::Database(_) => "internal.database".to_owned(),
            Self::Migration(_) => "internal.migration".to_owned(),
            Self::Io(_) => "internal.io".to_owned(),
            Self::Internal { .. } => "internal.unexpected".to_owned(),
            Self::SecretsUnavailable => "secrets.unavailable".to_owned(),
            Self::SecretStore { .. } => "secrets.store_failed".to_owned(),
            Self::SecretFileRejected { .. } => "secrets.file_rejected".to_owned(),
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
            Self::NotFound { id: Some(id), .. } | Self::Conflict { id: Some(id), .. } => {
                Some(serde_json::json!({ "id": id }))
            }
            Self::Validation {
                field: Some(field), ..
            } => Some(serde_json::json!({ "field": field })),
            Self::UnknownSetting { key } | Self::InvalidSetting { key, .. } => {
                Some(serde_json::json!({ "key": key }))
            }
            _ => None,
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
            (
                CoreError::Database(sqlx::Error::PoolClosed),
                "internal.database",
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
        ];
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
