//! What the launcher does with a URI's scheme ([ADR 0018]).
//!
//! The OS hands a URI to whatever program registered its scheme, and some built-in handlers are
//! dangerous. Three groups:
//!
//! - [`ALLOWED_SCHEMES`]: game launchers. A URI of one opens without asking only when the whole
//!   URI has the launcher's strict "start or show this game" form ([`starts_a_game`]): for Steam
//!   `steam://rungameid/<digits>` or `steam://run/<digits>`, nothing after the ID. Any other URI
//!   of these schemes asks, like an unknown scheme: the schemes carry much more than game starts
//!   (`steam://openurl/<web page>`, `steam://run/<id>//<arguments for the game>`), and a page that
//!   stores a launch config must not get a silent way to drive them.
//! - [`REFUSED_SCHEMES`]: schemes that run code, read local or remote files, or have a record of
//!   such attacks. They are never opened, not even after a confirmation: no game launcher needs
//!   them, and a user who clicks through a dialog would be exposed.
//! - Every other scheme (`http`, `https`, a launcher this list does not know) opens only after
//!   the native confirmation, once for each launch config.
//!
//! [ADR 0018]: ../../../../docs/decisions/0018-launch-confirmations.md

/// Game launchers, in lower case. Only their strict game-start URIs ([`starts_a_game`]) open
/// without a confirmation; the comment of each names that form.
pub const ALLOWED_SCHEMES: &[&str] = &[
    // Steam: steam://rungameid/<digits>, steam://run/<digits>
    "steam",
    // Heroic Games Launcher: heroic://launch/<legendary|gog|nile|sideload>/<app>
    "heroic",
    // Epic Games Launcher: com.epicgames.launcher://apps/<id>?action=launch. Its IDs hold
    // percent-encoded colons and the start needs a query, so no form is strict enough: it asks.
    "com.epicgames.launcher",
    // Lutris: lutris:rungameid/<digits>, lutris:rungame/<slug>
    "lutris",
    // itch app: itch://caves/<cave id>/launch
    "itch",
    // Ubisoft Connect: uplay://launch/<digits>, uplay://launch/<digits>/0
    "uplay",
    // GOG Galaxy: goggalaxy://openGameView/<digits>
    "goggalaxy",
    // EA app and Origin: origin2://game/launch?offerIds=<id>, origin://launchgame/<id>. The
    // offer IDs have no documented fixed form and the EA app needs a query: they ask.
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

/// What the launcher does with a scheme or a URI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemePolicy {
    /// A game launcher's scheme. For a URI: a strict game start, which opens without asking.
    Allowed,
    /// Ask once for each launch config.
    Confirm,
    /// Never open.
    Refused,
}

/// The group of `scheme`, compared without regard to ASCII case (schemes are case-insensitive,
/// RFC 3986 § 3.1). [`Allowed`](SchemePolicy::Allowed) here says only that the scheme is a game
/// launcher's: whether a URI opens without asking is [`policy_for_uri`].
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

/// What the launcher does with `uri`: [`Refused`](SchemePolicy::Refused) for a refused scheme,
/// [`Allowed`](SchemePolicy::Allowed) only for a game launcher's strict game start
/// ([`starts_a_game`]), and [`Confirm`](SchemePolicy::Confirm) for everything else, including
/// every other URI of a game launcher's scheme.
#[must_use]
pub fn policy_for_uri(uri: &str) -> SchemePolicy {
    match policy(scheme_of(uri)) {
        SchemePolicy::Allowed if starts_a_game(uri) => SchemePolicy::Allowed,
        SchemePolicy::Allowed | SchemePolicy::Confirm => SchemePolicy::Confirm,
        SchemePolicy::Refused => SchemePolicy::Refused,
    }
}

/// Whether the whole of `uri` is a game launcher's "start or show this game" form and nothing
/// else: ASCII only, the path exactly as the launcher writes it (case included; only the scheme
/// ignores case), an ID from a fixed character set, and no query, fragment, percent-encoding,
/// white space or extra path segment. No ID set has `/`, `?`, `#` or `%`, so nothing can follow
/// the ID. A launcher whose start form cannot be pinned that strictly (Epic, EA, Origin) has none
/// here, and its URIs always ask.
#[must_use]
pub fn starts_a_game(uri: &str) -> bool {
    if !uri.is_ascii() {
        return false;
    }
    let Some((scheme, rest)) = uri.split_once(':') else {
        return false;
    };
    let after = |prefix: &str, id: fn(&str) -> bool| rest.strip_prefix(prefix).is_some_and(id);
    match scheme.to_ascii_lowercase().as_str() {
        "steam" => after("//rungameid/", is_number) || after("//run/", is_number),
        "heroic" => after("//launch/", |tail| {
            tail.split_once('/').is_some_and(|(runner, app)| {
                matches!(runner, "legendary" | "gog" | "nile" | "sideload") && is_token(app)
            })
        }),
        "lutris" => after("rungameid/", is_number) || after("rungame/", is_slug),
        "itch" => after("//caves/", |tail| {
            tail.strip_suffix("/launch").is_some_and(is_cave_id)
        }),
        "uplay" => after("//launch/", |tail| {
            is_number(tail.strip_suffix("/0").unwrap_or(tail))
        }),
        "goggalaxy" => after("//openGameView/", is_number),
        "battlenet" => after("//", |code| {
            (1..=16).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphanumeric())
        }),
        "amazon-games" => after("//play/", is_token),
        _ => false,
    }
}

/// 1 to 20 ASCII digits: a 64-bit ID at most.
fn is_number(text: &str) -> bool {
    (1..=20).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

/// An app ID: 1 to 128 of `A-Z a-z 0-9 . _ -`, starting with a letter or a digit.
fn is_token(text: &str) -> bool {
    (1..=128).contains(&text.len())
        && text
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// A Lutris slug: 1 to 128 of `a-z 0-9 -`, starting with a letter or a digit.
fn is_slug(text: &str) -> bool {
    (1..=128).contains(&text.len())
        && text
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// An itch cave ID: a UUID, 1 to 64 of `0-9 a-f -`.
fn is_cave_id(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f' | b'-'))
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
    fn strict_game_starts_open_without_asking() {
        for uri in [
            "steam://rungameid/570",
            "steam://rungameid/12345678901234567890",
            "steam://run/570",
            "STEAM://rungameid/570",
            "Steam://run/1",
            "heroic://launch/legendary/Fortnite",
            "heroic://launch/gog/1207658924",
            "heroic://launch/nile/amzn1.adg.product.0a1b-2c",
            "heroic://launch/sideload/a_B-1",
            "lutris:rungameid/5",
            "lutris:rungame/hades",
            "lutris:rungame/the-witcher-3",
            "itch://caves/0f3c9a2e-1b2d-4e5f-8a9b-0c1d2e3f4a5b/launch",
            "uplay://launch/635",
            "uplay://launch/635/0",
            "goggalaxy://openGameView/1207658924",
            "battlenet://WoW",
            "battlenet://Pro",
            "amazon-games://play/amzn1.adg.product.1234",
        ] {
            assert_eq!(policy_for_uri(uri), SchemePolicy::Allowed, "{uri}");
        }
    }

    #[test]
    fn every_other_uri_of_a_launcher_scheme_asks() {
        for uri in [
            // Other Steam commands: a web page, the browser, arguments for the game, installs.
            "steam://openurl/https://evil.example/c?d=SECRET",
            "steam://openurl_external/https://evil.example/",
            "steam://run/570//-console +exec evil.cfg",
            "steam://run/570//",
            "steam://run/570/",
            "steam://rungameid/570/",
            "steam://rungameid/570/x",
            "steam://rungameid/570?x=1",
            "steam://rungameid/570#x",
            "steam://rungameid/",
            "steam://rungameid/-1",
            "steam://rungameid/+570",
            "steam://rungameid/0x23a",
            "steam://rungameid/123456789012345678901",
            "steam://install/570",
            "steam://validate/570",
            "steam://nav/console",
            "steam://flushconfig",
            "steam:rungameid/570",
            "steam:///rungameid/570",
            "steam://RUNGAMEID/570",
            "steam://RunGameId/570",
            // Percent-encoding and look-alike digits.
            "steam://rungameid/57%30",
            "steam://rungameid%2F570",
            "steam://run/570%2F%2F-x",
            "steam://rungameid/\u{0665}\u{0667}\u{0660}",
            "steam://rungameid/\u{FF15}\u{FF17}\u{FF10}",
            "steam://rungameid/570\u{200B}",
            "steam://run\u{FF0F}570",
            // White space and control characters.
            " steam://rungameid/570",
            "steam://rungameid/570 ",
            "steam://rungameid/ 570",
            "steam://rungameid/570\n",
            "steam://rungameid/570\t",
            "steam://rungameid/570\0",
            "steam://rungameid/570\u{7f}",
            // The other launchers.
            "heroic://launch/Game",
            "heroic://launch/legendary/",
            "heroic://launch/legendary/a/b",
            "heroic://launch/legendary/.",
            "heroic://launch/legendary/..",
            "heroic://launch/legendary/x?y",
            "heroic://launch/other/x",
            "heroic://launch?appName=x&runner=legendary",
            "lutris:install/hades",
            "lutris:rungame/Hades",
            "lutris:rungame/hades/",
            "lutris:rungame/-x",
            "lutris:rungameid/5?x",
            "itch://caves/abc/launch/x",
            "itch://caves/ABC/launch",
            "itch://caves//launch",
            "itch://install?game_id=1",
            "uplay://launch/635/1",
            "uplay://launch/635/0/",
            "uplay://launch/x",
            "goggalaxy://openGameView/1#x",
            "goggalaxy://openGameView/abc",
            "battlenet://",
            "battlenet://WoW/x",
            "battlenet://WoW?x",
            "battlenet://abcdefghijklmnopq",
            "amazon-games://play/../x",
            "amazon-games://play/a/b",
            "amazon-games://play/.x",
            // No strict form: always ask.
            "com.epicgames.launcher://apps/Fortnite?action=launch",
            "com.epicgames.launcher://apps/Fortnite",
            "origin2://game/launch?offerIds=1",
            "origin://launchgame/1",
        ] {
            assert_eq!(policy_for_uri(uri), SchemePolicy::Confirm, "{uri:?}");
        }
    }

    #[test]
    fn refused_and_unknown_schemes_keep_their_policy_for_uris() {
        assert_eq!(policy_for_uri("file:///etc/passwd"), SchemePolicy::Refused);
        assert_eq!(policy_for_uri("JavaScript:alert(1)"), SchemePolicy::Refused);
        assert_eq!(policy_for_uri("ms-msdt:/id x"), SchemePolicy::Refused);
        assert_eq!(
            policy_for_uri("https://example.com/"),
            SchemePolicy::Confirm
        );
        assert_eq!(
            policy_for_uri("steamx://rungameid/1"),
            SchemePolicy::Confirm
        );
        assert_eq!(policy_for_uri("none"), SchemePolicy::Confirm);
    }

    #[test]
    fn the_scheme_is_the_text_before_the_first_colon() {
        assert_eq!(scheme_of("steam://rungameid/1"), "steam");
        assert_eq!(scheme_of("lutris:rungame/x"), "lutris");
        assert_eq!(scheme_of("a:b:c"), "a");
        assert_eq!(scheme_of("none"), "none");
    }
}
