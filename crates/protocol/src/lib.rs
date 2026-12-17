//! Request and response types shared by `desktop-core` and `cloud-server`.
//!
//! Field names are snake_case. Every type derives `specta::Type`, so the web UI's bindings include them.

use serde::{Deserialize, Serialize};
use specta::Type;

/// The lowest desktop version that a server of this version supports.
pub const MIN_DESKTOP_VERSION: &str = "3.0.0";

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
    /// Whether the SteamGridDB proxy is on. Always `false` until it exists.
    pub sgdb_proxy: bool,
    /// `true` while the server has no user, so the web UI can show the setup page.
    pub setup_required: bool,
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
}
