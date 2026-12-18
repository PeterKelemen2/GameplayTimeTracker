//! Request and response types shared by `desktop-core` and `cloud-server`.
//!
//! Field names are snake_case. Every type derives `specta::Type`, so the web UI's bindings can include them. IDs are
//! UUIDs. Times are [`WireTime`]: RFC 3339 UTC strings with milliseconds. Request bodies refuse unknown fields.
//!
//! Integers: the web UI's bindings refuse 64-bit integers (they would be a lossy `number` or a `bigint`), so seconds
//! and counts are `u32`, and the SGDB ID (`u64`) overrides its TypeScript type to `number` (see [`MAX_SGDB_ID`]).
//!
//! The modules follow the M6 ADRs: [`oauth`] (0043), [`devices`] (0043), [`games`] (0045), [`sgdb`] (0046),
//! [`sessions`] (0047, 0048) and [`stats`] (0048). Everything is re-exported from the root.

use serde::{Deserialize, Serialize};
use specta::Type;

pub mod codes;
pub mod devices;
pub mod games;
pub mod oauth;
mod secret;
pub mod sessions;
pub mod sgdb;
pub mod stats;
mod wire_time;

pub use devices::*;
pub use games::*;
pub use oauth::*;
pub use secret::SecretToken;
pub use sessions::*;
pub use sgdb::*;
pub use stats::*;
pub use wire_time::{WireTime, WireTimeError};

/// The lowest desktop version that a server of this version supports.
pub const MIN_DESKTOP_VERSION: &str = "3.0.0";

/// The version of the sync API that this code speaks: [`ServerInfo::api_version`]. M6 is `1`. The desktop syncs only
/// with a server of exactly this version ([ADR 0044]).
///
/// [ADR 0044]: ../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
pub const API_VERSION: u32 = 1;

/// Who can create an account on the server ([ADR 0037]). Stored in `server_settings.registration_mode`; a server
/// without the setting is `closed`.
///
/// [ADR 0037]: ../../../docs/decisions/0037-accounts-passwords-bootstrap-registration-invites.md
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum RegistrationMode {
    /// Only admins create accounts.
    #[default]
    Closed,
    /// Registration needs a single-use invite.
    Invite,
    /// Anyone can register. An invite that is given is still used, and its role applies.
    Open,
}

impl RegistrationMode {
    /// The value as stored and sent: `closed`, `invite` or `open`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Invite => "invite",
            Self::Open => "open",
        }
    }

    /// Parses [`RegistrationMode::as_str`]'s output.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "closed" => Some(Self::Closed),
            "invite" => Some(Self::Invite),
            "open" => Some(Self::Open),
            _ => None,
        }
    }
}

/// `GET /api/v1/server-info`: public, no login needed ([ADR 0039]). The desktop reads it before it pairs.
///
/// [ADR 0039]: ../../../docs/decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ServerInfo {
    /// The server's version.
    pub version: String,
    /// The lowest supported desktop version: [`MIN_DESKTOP_VERSION`].
    pub min_desktop_version: String,
    pub registration_mode: RegistrationMode,
    /// Whether this request came over TLS, as seen through the trusted proxies.
    pub tls: bool,
    /// Whether the SteamGridDB proxy is on: the server has `GTT_SGDB_API_KEY` (ADR 0046).
    pub sgdb_proxy: bool,
    /// `true` while the server has no user, so the web UI can show the setup page.
    pub setup_required: bool,
    /// The sync API version: [`API_VERSION`]. An M5 server does not send it and reads as `0`.
    #[serde(default)]
    pub api_version: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_modes_round_trip_as_lower_case_strings() {
        for mode in [
            RegistrationMode::Closed,
            RegistrationMode::Invite,
            RegistrationMode::Open,
        ] {
            assert_eq!(
                serde_json::to_value(mode).unwrap(),
                serde_json::Value::from(mode.as_str())
            );
            assert_eq!(RegistrationMode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(RegistrationMode::parse("Open"), None);
        assert_eq!(RegistrationMode::default(), RegistrationMode::Closed);
    }

    #[test]
    fn server_info_without_api_version_reads_as_zero() {
        let m5 = serde_json::json!({
            "version": "3.0.0",
            "min_desktop_version": "3.0.0",
            "registration_mode": "closed",
            "tls": true,
            "sgdb_proxy": false,
            "setup_required": false,
        });
        let info: ServerInfo = serde_json::from_value(m5.clone()).unwrap();
        assert_eq!(info.api_version, 0);

        let mut m6 = m5;
        m6["api_version"] = serde_json::json!(API_VERSION);
        let info: ServerInfo = serde_json::from_value(m6.clone()).unwrap();
        assert_eq!(info.api_version, 1);
        assert_eq!(serde_json::to_value(&info).unwrap(), m6);
    }
}
