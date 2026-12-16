//! What the launcher does with a URI's scheme ([ADR 0018]).
//!
//! The OS hands a URI to whatever program registered its scheme, and some built-in handlers are
//! dangerous. Three groups:
//!
//! - [`ALLOWED_SCHEMES`]: game launchers. They open without asking. Each one starts or shows a
//!   game in its own launcher, which has its own checks.
//! - [`REFUSED_SCHEMES`]: schemes that run code, read local or remote files, or have a record of
//!   such attacks. They are never opened, not even after a confirmation: no game launcher needs
//!   them, and a user who clicks through a dialog would be exposed.
//! - Every other scheme (`http`, `https`, a launcher this list does not know) opens only after
//!   the native confirmation, once for each launch config.
//!
//! [ADR 0018]: ../../../../docs/decisions/0018-launch-confirmations.md

/// Game launchers whose URIs open without a confirmation, in lower case.
pub const ALLOWED_SCHEMES: &[&str] = &[
    // Steam: steam://rungameid/<id>
    "steam",
    // Heroic Games Launcher: heroic://launch/<runner>/<app>
    "heroic",
    // Epic Games Launcher: com.epicgames.launcher://apps/<id>?action=launch
    "com.epicgames.launcher",
    // Lutris: lutris:rungame/<slug>
    "lutris",
    // itch app: itch://caves/<id>/launch
    "itch",
    // Ubisoft Connect: uplay://launch/<id>
    "uplay",
    // GOG Galaxy: goggalaxy://openGameView/<id>
    "goggalaxy",
    // EA app and Origin: origin2://game/launch?offerIds=<id>, origin://launchgame/<id>
    "origin2",
    "origin",
    // Battle.net: battlenet://<game>
    "battlenet",
    // Amazon Games: amazon-games://play/<id>
    "amazon-games",
];

/// Schemes the launcher never opens, in lower case. The saved-config check already refuses the
/// first four ([`crate::games`]); the launcher checks them again, because a stored config may
/// come from anywhere.
pub const REFUSED_SCHEMES: &[&str] = &[
    // Run script or carry content.
    "javascript",
    "vbscript",
    "data",
    // Open local or network files, which is how an SMB host gets the user's NetNTLM hash.
    "file",
    "smb",
    // Windows handlers with known remote code execution or file access: Follina (ms-msdt), remote
    // search results (search-ms, search), Office documents from a URL (ms-officecmd, ms-word,
    // ms-excel, ms-powerpoint), the App Installer (ms-appinstaller), the Help Center (hcp), compiled
    // help (ms-its, its, mk), and Explorer's own folders and apps (shell).
    "ms-msdt",
    "search-ms",
    "search",
    "ms-officecmd",
    "ms-word",
    "ms-excel",
    "ms-powerpoint",
    "ms-appinstaller",
    "hcp",
    "ms-its",
    "its",
    "mk",
    "shell",
    // Java archives from a URL.
    "jar",
];

/// What the launcher does with a scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemePolicy {
    /// A game launcher: open without asking.
    Allowed,
    /// Ask once for each launch config.
    Confirm,
    /// Never open.
    Refused,
}

/// The policy for `scheme`, compared without regard to ASCII case (schemes are case-insensitive,
/// RFC 3986 § 3.1).
#[must_use]
pub fn policy(scheme: &str) -> SchemePolicy {
    let is = |list: &[&str]| list.iter().any(|s| s.eq_ignore_ascii_case(scheme));
    if is(REFUSED_SCHEMES) {
        SchemePolicy::Refused
    } else if is(ALLOWED_SCHEMES) {
        SchemePolicy::Allowed
    } else {
        SchemePolicy::Confirm
    }
}

/// The scheme of a URI that the config checks accepted: the text before the first `:`.
#[must_use]
pub fn scheme_of(uri: &str) -> &str {
    uri.split_once(':').map_or(uri, |(scheme, _)| scheme)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launchers_are_allowed_in_any_case() {
        for scheme in [
            "steam",
            "STEAM",
            "Heroic",
            "com.epicgames.launcher",
            "lutris",
            "itch",
        ] {
            assert_eq!(policy(scheme), SchemePolicy::Allowed, "{scheme}");
        }
    }

    #[test]
    fn dangerous_schemes_are_refused_in_any_case() {
        for scheme in [
            "file",
            "FILE",
            "javascript",
            "JavaScript",
            "data",
            "vbscript",
            "ms-msdt",
            "MS-MSDT",
            "search-ms",
            "search",
            "ms-officecmd",
            "shell",
            "smb",
            "hcp",
        ] {
            assert_eq!(policy(scheme), SchemePolicy::Refused, "{scheme}");
        }
    }

    #[test]
    fn everything_else_asks() {
        for scheme in [
            "http",
            "https",
            "mailto",
            "ftp",
            "steam2",
            "steamx",
            "xsteam",
            "ms-settings",
        ] {
            assert_eq!(policy(scheme), SchemePolicy::Confirm, "{scheme}");
        }
    }

    #[test]
    fn the_lists_are_lower_case_and_disjoint() {
        for scheme in ALLOWED_SCHEMES.iter().chain(REFUSED_SCHEMES) {
            assert_eq!(*scheme, scheme.to_ascii_lowercase());
        }
        for scheme in ALLOWED_SCHEMES {
            assert!(!REFUSED_SCHEMES.contains(scheme), "{scheme}");
        }
    }

    #[test]
    fn the_scheme_is_the_text_before_the_first_colon() {
        assert_eq!(scheme_of("steam://rungameid/1"), "steam");
        assert_eq!(scheme_of("lutris:rungame/x"), "lutris");
        assert_eq!(scheme_of("a:b:c"), "a");
        assert_eq!(scheme_of("none"), "none");
    }
}
