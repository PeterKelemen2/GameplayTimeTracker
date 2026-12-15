//! The checks on what the UI sends (docs/architecture/desktop.md § Webview hardening: the UI is not
//! trusted, so the core checks every value and every path).
//!
//! Each check returns `validation.invalid` and names the field, as the UI knows it. Checks return the
//! value to store, which can differ from the input: names and matcher values are trimmed, and an
//! empty optional value becomes `None`.

use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::Path;

use crate::error::{CoreError, CoreResult};
use crate::model::{LaunchKind, MatcherKind};

/// The longest game name, in characters.
pub(super) const MAX_GAME_NAME_CHARS: usize = 200;
/// The longest launch config name, in characters.
pub(super) const MAX_CONFIG_NAME_CHARS: usize = 100;
/// The longest `exe_name` value, in characters. The Windows limit for a path (`MAX_PATH`).
pub(super) const MAX_EXE_NAME_CHARS: usize = 260;
/// The shortest `cmdline_contains` value, in characters. A shorter text would match almost every
/// process, so the tracker would count the whole session of the PC as playtime.
pub(super) const MIN_CMDLINE_CHARS: usize = 3;
/// The longest path, URI, argument string or matcher value, in characters. The Windows limit for a
/// command line, and more than any path.
const MAX_TEXT_CHARS: usize = 32_767;

/// Schemes that a launch config may never use. They run code (`javascript:`, `vbscript:`), carry
/// content (`data:`) or read local files (`file:`), and no game launcher needs them.
///
/// This is the only scheme check at the time a launch config is saved. The allowlist of game
/// launchers (`steam`, `heroic`, …) and the confirmation for any other scheme happen when the
/// launcher opens the URI (M2, desktop.md § Launcher).
const DENIED_URI_SCHEMES: &[&str] = &["javascript", "data", "vbscript", "file"];

fn too_long(field: &str) -> CoreError {
    CoreError::invalid_field(
        field,
        format!("The value cannot be longer than {MAX_TEXT_CHARS} characters"),
    )
}

/// Refuses control characters (line breaks, NUL, escape codes) in a value that is shown or used as a
/// name, path or process text.
pub(super) fn no_control(field: &str, value: &str) -> CoreResult<()> {
    if value.chars().any(char::is_control) {
        return Err(CoreError::invalid_field(
            field,
            "Control characters are not allowed",
        ));
    }
    Ok(())
}

/// A name: 1 to `max_chars` characters after trimming, without control characters. Returns the
/// trimmed name.
pub(super) fn name(field: &str, value: &str, max_chars: usize) -> CoreResult<String> {
    let name = value.trim();
    let chars = name.chars().count();
    if chars == 0 || chars > max_chars {
        return Err(CoreError::invalid_field(
            field,
            format!("The name must have 1 to {max_chars} characters"),
        ));
    }
    no_control(field, name)?;
    Ok(name.to_owned())
}

/// An absolute path. Whether it exists is not checked.
pub(super) fn absolute_path(field: &str, value: &str) -> CoreResult<()> {
    if value.is_empty() {
        return Err(CoreError::invalid_field(field, "The path is empty"));
    }
    if value.chars().count() > MAX_TEXT_CHARS {
        return Err(too_long(field));
    }
    no_control(field, value)?;
    if !Path::new(value).is_absolute() {
        return Err(CoreError::invalid_field(field, "The path must be absolute"));
    }
    Ok(())
}

/// An optional absolute path. `None`, an empty string and a blank string all mean "not set". Any
/// other value is returned as typed.
pub(super) fn optional_path(field: &str, value: Option<&str>) -> CoreResult<Option<String>> {
    match value {
        Some(value) if !value.trim().is_empty() => {
            absolute_path(field, value)?;
            Ok(Some(value.to_owned()))
        }
        _ => Ok(None),
    }
}

/// Launch arguments. `None`, an empty string and a blank string all mean "no arguments". Any other
/// value is returned exactly as typed: the launcher splits it (desktop.md § Launcher).
pub(super) fn arguments(value: Option<&str>) -> CoreResult<Option<String>> {
    let Some(value) = value.filter(|v| !v.trim().is_empty()) else {
        return Ok(None);
    };
    if value.chars().count() > MAX_TEXT_CHARS {
        return Err(too_long("launch_arguments"));
    }
    if value.contains('\0') {
        return Err(CoreError::invalid_field(
            "launch_arguments",
            "The arguments cannot contain a NUL character",
        ));
    }
    Ok(Some(value.to_owned()))
}

/// The target of a launch config, by kind: an absolute path (existing or not: the launcher's
/// "Locate…" flow handles a missing file) or a URI that [`uri`] accepts.
pub(super) fn launch_target(kind: LaunchKind, value: &str) -> CoreResult<String> {
    match kind {
        LaunchKind::Executable => {
            absolute_path("target", value)?;
            Ok(value.to_owned())
        }
        LaunchKind::Uri => uri("target", value),
    }
}

/// A URI with a scheme (RFC 3986: a letter, then letters, digits, `+`, `-` or `.`), something after
/// the scheme, no whitespace or control characters, and a scheme that is not in
/// [`DENIED_URI_SCHEMES`]. Returns the trimmed URI.
///
/// A scheme of one letter is refused: it is a Windows drive (`C:\Games\game.exe`), which belongs in an
/// `executable` config.
pub(super) fn uri(field: &str, value: &str) -> CoreResult<String> {
    let uri = value.trim();
    if uri.chars().count() > MAX_TEXT_CHARS {
        return Err(too_long(field));
    }
    if uri.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(CoreError::invalid_field(
            field,
            "A URI cannot contain spaces or control characters",
        ));
    }
    let Some((scheme, rest)) = uri.split_once(':') else {
        return Err(CoreError::invalid_field(
            field,
            "Enter a URI with a scheme, such as steam://rungameid/123",
        ));
    };
    if !is_valid_scheme(scheme) {
        return Err(CoreError::invalid_field(
            field,
            "The scheme must start with a letter, have at least 2 characters, and use only \
             letters, digits, +, - and .",
        ));
    }
    if DENIED_URI_SCHEMES
        .iter()
        .any(|denied| scheme.eq_ignore_ascii_case(denied))
    {
        return Err(CoreError::invalid_field(
            field,
            format!("The {scheme}: scheme is not allowed"),
        ));
    }
    if rest.is_empty() {
        return Err(CoreError::invalid_field(
            field,
            "The URI has nothing after the scheme",
        ));
    }
    Ok(uri.to_owned())
}

fn is_valid_scheme(scheme: &str) -> bool {
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme.len() >= 2
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// A process matcher value, by kind. Returns the trimmed value.
///
/// - `exe_name`: a file name of 1 to [`MAX_EXE_NAME_CHARS`] characters, without `/` or `\`
/// - `exe_path`: an absolute path
/// - `cmdline_contains`: at least [`MIN_CMDLINE_CHARS`] characters after trimming
pub(super) fn matcher(kind: MatcherKind, value: &str) -> CoreResult<String> {
    let value = value.trim();
    match kind {
        MatcherKind::ExeName => {
            let chars = value.chars().count();
            if chars == 0 || chars > MAX_EXE_NAME_CHARS {
                return Err(CoreError::invalid_field(
                    "value",
                    format!("The executable name must have 1 to {MAX_EXE_NAME_CHARS} characters"),
                ));
            }
            if value.contains(['/', '\\']) {
                return Err(CoreError::invalid_field(
                    "value",
                    "Enter a file name without a folder: it cannot contain / or \\",
                ));
            }
            no_control("value", value)?;
        }
        MatcherKind::ExePath => absolute_path("value", value)?,
        MatcherKind::CmdlineContains => {
            if value.chars().count() < MIN_CMDLINE_CHARS {
                return Err(CoreError::invalid_field(
                    "value",
                    format!(
                        "The command-line text must have at least {MIN_CMDLINE_CHARS} \
                         characters: a shorter text matches almost every process"
                    ),
                ));
            }
            if value.chars().count() > MAX_TEXT_CHARS {
                return Err(too_long("value"));
            }
            no_control("value", value)?;
        }
    }
    Ok(value.to_owned())
}

/// Whether two names or paths are the same on this platform: ignoring case on Windows, whose file
/// systems ignore it, and exact elsewhere. The tracker uses the same rule to match processes.
pub(super) fn same(a: &str, b: &str) -> bool {
    same_with(a, b, cfg!(windows))
}

/// [`same`] with the case rule given, so that tests run both rules on every platform.
fn same_with(a: &str, b: &str, ignore_case: bool) -> bool {
    if ignore_case {
        a.chars()
            .flat_map(char::to_lowercase)
            .eq(b.chars().flat_map(char::to_lowercase))
    } else {
        a == b
    }
}

/// Whether the path ends in `.exe`, in any case.
fn has_exe_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

/// Whether any execute bit is set (owner, group or other). On Linux only: a Windows file has no such
/// bit, and there `.exe` is the only accepted extension.
#[cfg(unix)]
fn has_execute_bit(metadata: &Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
const fn has_execute_bit(_: &Metadata) -> bool {
    false
}

/// Checks the file that `games_create_from_path` was given. Reads the file system, so call it from
/// a blocking thread.
///
/// The path must be absolute and must name an existing regular file. Symbolic links are followed: a
/// link to a file passes, a link to a folder does not. The file must be launchable:
///
/// - Windows: its name ends in `.exe`. `.lnk` and `.url` files come in M2.
/// - Linux: it has an execute bit, or its name ends in `.exe` (a Wine or Proton game picked from a
///   prefix, which is no native executable). The check reads the permission bits, not the process
///   user, so a file that only another group may run also passes. The launcher reports a real
///   refusal.
pub(super) fn game_file(path: &str) -> CoreResult<()> {
    absolute_path("path", path)?;
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Err(CoreError::invalid_field("path", "The file does not exist"));
        }
        Err(error) if error.kind() == ErrorKind::PermissionDenied => {
            return Err(CoreError::invalid_field(
                "path",
                "The file cannot be read: permission denied",
            ));
        }
        Err(error) => return Err(error.into()),
    };
    if metadata.is_dir() {
        return Err(CoreError::invalid_field(
            "path",
            "The path is a folder, not a file",
        ));
    }
    if !metadata.is_file() {
        return Err(CoreError::invalid_field(
            "path",
            "The path is not a regular file",
        ));
    }
    if !has_exe_extension(Path::new(path)) && !has_execute_bit(&metadata) {
        let message = if cfg!(windows) {
            "The file must be an .exe file"
        } else {
            "The file is not executable and does not end in .exe"
        };
        return Err(CoreError::invalid_field("path", message));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(error: &CoreError) -> Option<&str> {
        match error {
            CoreError::Validation { field, .. } => field.as_deref(),
            _ => None,
        }
    }

    #[test]
    fn names_are_trimmed_and_limited() {
        assert_eq!(name("name", "  Game  ", 10).as_deref().ok(), Some("Game"));
        assert!(name("name", "", 10).is_err());
        assert!(name("name", "   ", 10).is_err());
        assert!(name("name", &"x".repeat(10), 10).is_ok());
        assert!(name("name", &"x".repeat(11), 10).is_err());
        // Characters, not bytes.
        assert!(name("name", &"é".repeat(10), 10).is_ok());
        assert!(name("name", "a\nb", 10).is_err());
        let error = name("name", "", 10).expect_err("empty");
        assert_eq!(field(&error), Some("name"));
    }

    #[test]
    fn absolute_paths_are_required_but_need_not_exist() {
        let absolute = if cfg!(windows) {
            r"C:\Games\none.exe"
        } else {
            "/games/none.exe"
        };
        assert!(absolute_path("target", absolute).is_ok());
        for bad in ["", "game.exe", "./game.exe", "../game.exe", "a\0b"] {
            let error = absolute_path("target", bad).expect_err(bad);
            assert_eq!(field(&error), Some("target"), "{bad}");
        }
        assert_eq!(optional_path("w", None).ok(), Some(None));
        assert_eq!(optional_path("w", Some("  ")).ok(), Some(None));
        assert_eq!(
            optional_path("w", Some(absolute)).ok(),
            Some(Some(absolute.to_owned()))
        );
        assert!(optional_path("w", Some("relative")).is_err());
    }

    #[test]
    fn arguments_are_kept_as_typed() {
        let typed = r#"  --name "a b"  -x"#;
        assert_eq!(arguments(Some(typed)).ok(), Some(Some(typed.to_owned())));
        assert_eq!(arguments(Some("   ")).ok(), Some(None));
        assert_eq!(arguments(None).ok(), Some(None));
        assert!(arguments(Some("a\0b")).is_err());
    }

    #[test]
    fn uris_need_a_scheme_and_refuse_the_dangerous_ones() {
        for good in [
            "steam://rungameid/123",
            "  heroic://launch/abc  ",
            "com.epicgames.launcher://apps/x?action=launch",
            "my+app.v1-x://anything",
            "mailto:someone",
        ] {
            assert!(uri("target", good).is_ok(), "{good}");
        }
        assert_eq!(
            uri("target", "  steam://rungameid/1 ").ok().as_deref(),
            Some("steam://rungameid/1")
        );
        for bad in [
            "",
            "no scheme",
            "no-scheme",
            "://x",
            "1abc://x",
            "-abc://x",
            "ab_c://x",
            "ste am://x",
            "steam://run game",
            "steam://x\ny",
            "steam:",
            "s://x",
            r"C:\Games\game.exe",
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "JAVASCRIPT:alert(1)",
            "data:text/html,<script>",
            "vbscript:msgbox(1)",
            "file:///etc/passwd",
            "FILE:///etc/passwd",
        ] {
            let error = uri("target", bad).expect_err(bad);
            assert_eq!(field(&error), Some("target"), "{bad}");
        }
    }

    #[test]
    fn matcher_values_are_checked_by_kind() {
        let abs = if cfg!(windows) {
            r"C:\g\game.exe"
        } else {
            "/g/game.exe"
        };
        assert_eq!(
            matcher(MatcherKind::ExeName, " Game.exe ").ok().as_deref(),
            Some("Game.exe")
        );
        assert!(matcher(MatcherKind::ExeName, &"x".repeat(260)).is_ok());
        for bad in ["", "  ", "dir/game.exe", r"dir\game.exe", "/game.exe"] {
            assert!(matcher(MatcherKind::ExeName, bad).is_err(), "{bad}");
        }
        assert!(matcher(MatcherKind::ExeName, &"x".repeat(261)).is_err());

        assert!(matcher(MatcherKind::ExePath, abs).is_ok());
        assert!(matcher(MatcherKind::ExePath, "game.exe").is_err());
        assert!(matcher(MatcherKind::ExePath, "").is_err());

        assert!(matcher(MatcherKind::CmdlineContains, "abc").is_ok());
        assert_eq!(
            matcher(MatcherKind::CmdlineContains, "  abc  ")
                .ok()
                .as_deref(),
            Some("abc")
        );
        for bad in ["", "ab", "  ab  ", "a  "] {
            assert!(
                matcher(MatcherKind::CmdlineContains, bad).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn names_and_paths_compare_by_the_case_rule() {
        assert!(same_with("Game.exe", "game.exe", true));
        assert!(same_with("ÄÖ.exe", "äö.exe", true));
        assert!(!same_with("Game.exe", "game.exe", false));
        assert!(same_with("Game.exe", "Game.exe", false));
        assert!(!same_with("Game.exe", "Game2.exe", true));
        assert_eq!(same("Game.exe", "game.exe"), cfg!(windows));
    }

    #[test]
    fn the_exe_extension_is_checked_in_any_case() {
        for yes in ["a.exe", "a.EXE", "a.Exe", "/x/y.z.exe"] {
            assert!(has_exe_extension(Path::new(yes)), "{yes}");
        }
        for no in ["a", "a.exe.txt", "a.lnk", "a.url", "exe", ".exe", "a.exe2"] {
            assert!(!has_exe_extension(Path::new(no)), "{no}");
        }
    }
}
