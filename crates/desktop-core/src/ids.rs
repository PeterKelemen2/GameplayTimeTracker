//! Typed IDs. Every primary key is a UUIDv7, made in Rust, stored in SQLite as `BLOB(16)`
//! (docs/architecture/overview.md § Identifiers).
//!
//! Each ID is its own type, so a `GameId` cannot be passed where a `SessionId` is expected. In
//! TypeScript (through specta) and JSON they are plain UUID strings.

use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash,
            Serialize, Deserialize, specta::Type, sqlx::Type,
        )]
        #[serde(transparent)]
        #[specta(transparent)]
        #[sqlx(transparent)]
        pub struct $name(Uuid);

        impl $name {
            /// A new UUIDv7, which sorts by creation time.
            #[must_use]
            pub fn generate() -> Self {
                Self(Uuid::now_v7())
            }

            /// Wraps an existing UUID, for example one derived from legacy data (UUIDv5).
            #[must_use]
            pub const fn from_uuid(uuid: Uuid) -> Self {
                Self(uuid)
            }

            #[must_use]
            pub const fn as_uuid(&self) -> Uuid {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

id_type!(
    /// A row of `local_users`.
    LocalUserId
);
id_type!(
    /// A row of `game`.
    GameId
);
id_type!(
    /// A row of `game_session`.
    SessionId
);
id_type!(
    /// A row of `game_launch_config`.
    LaunchConfigId
);
id_type!(
    /// A row of `game_processes` (a process matcher).
    MatcherId
);
id_type!(
    /// A row of `theme_profile`. The built-in themes have fixed ids (see `themes`).
    ThemeProfileId
);
id_type!(
    /// A row of `backup_snapshot`.
    SnapshotId
);
id_type!(
    /// A row of `cloud_accounts`.
    CloudAccountId
);
id_type!(
    /// A row of `sync_outbox`.
    OutboxEntryId
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_version_7_and_sort_by_creation() {
        let a = GameId::generate();
        let b = GameId::generate();
        assert_eq!(a.as_uuid().get_version_num(), 7);
        assert!(a < b);
    }

    #[test]
    fn ids_serialize_as_plain_uuid_strings() {
        let id = SessionId::from_uuid(Uuid::nil());
        assert_eq!(
            serde_json::to_string(&id).unwrap_or_default(),
            "\"00000000-0000-0000-0000-000000000000\""
        );
    }
}
