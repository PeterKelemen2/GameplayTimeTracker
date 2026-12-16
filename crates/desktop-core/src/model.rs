//! Small value types shared by several modules. Each enum is stored in SQLite as its snake_case
//! name, which is also its JSON and TypeScript form.

use serde::{Deserialize, Serialize};

/// A point in time: UTC, Unix epoch milliseconds (docs/architecture/overview.md § Time).
pub type Timestamp = i64;

macro_rules! text_enum {
    ($(#[$doc:meta])* $name:ident { $($(#[$vdoc:meta])* $variant:ident),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, Hash,
            Serialize, Deserialize, specta::Type, sqlx::Type,
        )]
        #[serde(rename_all = "snake_case")]
        #[sqlx(type_name = "TEXT", rename_all = "snake_case")]
        pub enum $name {
            $($(#[$vdoc])* $variant),+
        }
    };
}

text_enum!(
    /// How a process matcher compares (desktop.md § Matchers).
    MatcherKind {
        /// The executable file name equals the value. Case-insensitive on Windows.
        ExeName,
        /// The full executable path equals the value.
        ExePath,
        /// The executable is in the folder or in a folder below it (ADR 0015).
        ExeFolder,
        /// The command line contains the value.
        CmdlineContains,
    }
);

text_enum!(
    /// Where a session came from.
    SessionSource {
        Tracked,
        Manual,
        Imported,
    }
);

text_enum!(
    /// Who may see a session once it syncs; fixed at session start.
    Visibility { Public, Private }
);

text_enum!(
    /// What a launch config starts.
    LaunchKind { Executable, Uri }
);
