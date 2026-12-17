//! The checks on what the UI sends (docs/architecture/desktop.md § Webview hardening: the UI is not
//! trusted, so the core checks every value and every path).
//!
//! Each check returns `validation.invalid` and names the field, as the UI knows it. Checks return the
//! value to store, which can differ from the input: names and matcher values are trimmed, and an
//! empty optional value becomes `None`.
//!
//! **Paths are checked as text first** ([ADR 0014]). A typed path (a launch target, a working
//! directory, an `exe_path` matcher) is never touched on the file system here, and the file that
//! `games_add_via_picker` returns passes the same text checks before [`game_file`] reads it:
//!
//! - It is absolute: `/…` on Linux, `C:\…` (or `C:/…`) on Windows.
//! - On Windows it is no UNC or device path: nothing that starts with two separators (`\\server`,
//!   `\\?\`, `\\.\`, `//server`). Checking such a path makes Windows connect to the host, which
//!   sends the user's NetNTLM hash to it.
//! - On Windows it has no `:` after the drive (an alternate data stream, `game.exe:hidden`) and
//!   none of `<>"|?*`, and it is not drive-relative (`C:game.exe`).
//! - It has no control character, no Unicode format character (bidi overrides and isolates,
//!   zero-width characters, the BOM) and no line or paragraph separator (U+2028, U+2029). The
//!   same rule holds for names, URIs and matcher values: such characters make a text look like
//!   another one (`Safe\u{202e}exe.gnp` shows as `Safeplay.exe`).
//! - Names (of a game or a launch config) are text the user reads, never a path or a process
//!   name. They refuse control characters, the bidi controls and the line separators, but keep the
//!   other format characters: the zero-width joiner in emoji sequences, the zero-width non-joiner in
//!   Persian, and the tag characters of flag emoji.
//! - Launch arguments refuse control characters (a newline or an escape code) like any other text.
//!
//! The Windows rules take a [`Platform`], so that the tests run them on Linux too.
//!
//! [ADR 0014]: ../../../../docs/decisions/0014-file-paths-from-native-pickers.md

use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::Path;

use super::NoFolderReason;
use crate::error::{CoreError, CoreResult};
use crate::model::{LaunchKind, MatcherKind};

/// The longest game name, in characters.
pub(crate) const MAX_GAME_NAME_CHARS: usize = 200;
/// The longest launch config name, in characters.
pub(crate) const MAX_CONFIG_NAME_CHARS: usize = 100;
/// The longest `exe_name` value, in characters. The Windows limit for a path (`MAX_PATH`).
pub(super) const MAX_EXE_NAME_CHARS: usize = 260;
/// The longest `exe_path` or `cmdline_contains` value, in characters. The tracker compares every
/// value with every process on every poll, so a long value costs on each poll.
pub(super) const MAX_MATCHER_VALUE_CHARS: usize = 1024;
/// The shortest `cmdline_contains` value, in characters. A shorter text would match almost every
/// process, so the tracker would count the whole session of the PC as playtime.
pub(super) const MIN_CMDLINE_CHARS: usize = 3;
/// The longest path, URI or argument string, in characters. The Windows limit for a command
/// line, and more than any path.
pub(crate) const MAX_TEXT_CHARS: usize = 32_767;

/// Schemes that a launch config may never use. They run code (`javascript:`, `vbscript:`), carry
/// content (`data:`) or read local files (`file:`), and no game launcher needs them.
///
/// This is the only scheme check at the time a launch config is saved. The allowlist of game
/// launchers (`steam`, `heroic`, …) and the confirmation for any other scheme happen when the
/// launcher opens the URI (M2, desktop.md § Launcher).
const DENIED_URI_SCHEMES: &[&str] = &["javascript", "data", "vbscript", "file"];

/// Characters that are never part of a Windows path.
const WINDOWS_RESERVED_CHARS: &[char] = &['<', '>', '"', '|', '?', '*'];

/// Whose path rules apply. [`Platform::NATIVE`] in the app; the tests also run the other one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Platform {
    Windows,
    Unix,
}

impl Platform {
    /// The platform this build runs on.
    pub(crate) const NATIVE: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Unix
    };

    /// Whether names and paths compare without regard to case, as Windows file systems do.
    const fn ignores_case(self) -> bool {
        matches!(self, Self::Windows)
    }
}

fn too_long(field: &str, max_chars: usize) -> CoreError {
    CoreError::invalid_field(
        field,
        format!("The value cannot be longer than {max_chars} characters"),
    )
}

/// Unicode general category Cf (format characters), as of Unicode 16. They are invisible, and some
/// reorder the text around them: bidi embeddings, overrides and isolates (U+202A–U+202E,
/// U+2066–U+2069), zero-width characters (U+200B–U+200D, U+2060), the BOM (U+FEFF), tags.
const fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

/// A character that is invisible or breaks the line where a single line of text is shown: a
/// control character (Cc), a format character (Cf), or the line and paragraph separators.
/// The bidi controls: marks, embeddings, overrides and isolates. They reorder the text around them.
const fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// What a name refuses: see the module documentation.
pub(crate) fn is_hidden_in_name(c: char) -> bool {
    c.is_control() || is_bidi_control(c) || matches!(c, '\u{2028}' | '\u{2029}')
}

pub(crate) fn is_hidden(c: char) -> bool {
    c.is_control() || is_format(c) || matches!(c, '\u{2028}' | '\u{2029}')
}

/// Refuses control characters (line breaks, NUL, escape codes), Unicode format characters (bidi
/// overrides, zero-width characters, the BOM) and the line and paragraph separators in a value that
/// is shown or used as a name, path, URI or process text.
pub(crate) fn plain_text(field: &str, value: &str) -> CoreResult<()> {
    if value.chars().any(is_hidden) {
        return Err(CoreError::invalid_field(
            field,
            "Control characters, invisible formatting characters and line separators are not \
             allowed",
        ));
    }
    Ok(())
}

/// A name: 1 to `max_chars` characters after trimming, with no character that [`plain_text`]
/// refuses. Returns the trimmed name.
pub(crate) fn name(field: &str, value: &str, max_chars: usize) -> CoreResult<String> {
    let name = value.trim();
    let chars = name.chars().count();
    if chars == 0 || chars > max_chars {
        return Err(CoreError::invalid_field(
            field,
            format!("The name must have 1 to {max_chars} characters"),
        ));
    }
    if name.chars().any(is_hidden_in_name) {
        return Err(CoreError::invalid_field(
            field,
            "Control characters, text-direction characters and line separators are not allowed",
        ));
    }
    Ok(name.to_owned())
}

/// An absolute path, checked as text: see the module documentation. Whether it exists is not
/// checked, and the file system is not touched.
pub(crate) fn absolute_path(field: &str, value: &str) -> CoreResult<()> {
    absolute_path_on(field, value, MAX_TEXT_CHARS, Platform::NATIVE)
}

/// [`absolute_path`] with the platform and the length limit given.
pub(crate) fn absolute_path_on(
    field: &str,
    value: &str,
    max_chars: usize,
    platform: Platform,
) -> CoreResult<()> {
    if value.is_empty() {
        return Err(CoreError::invalid_field(field, "The path is empty"));
    }
    if value.chars().count() > max_chars {
        return Err(too_long(field, max_chars));
    }
    plain_text(field, value)?;
    match platform {
        Platform::Unix => {
            if !value.starts_with('/') {
                return Err(CoreError::invalid_field(field, "The path must be absolute"));
            }
        }
        Platform::Windows => windows_absolute(field, value)?,
    }
    Ok(())
}

fn is_windows_separator(c: char) -> bool {
    matches!(c, '\\' | '/')
}

/// The Windows rules of [`absolute_path`]: `X:\…` or `X:/…`, no UNC or device path, no `:` after
/// the drive, no reserved character.
fn windows_absolute(field: &str, value: &str) -> CoreResult<()> {
    let mut chars = value.chars();
    let (first, second, third) = (chars.next(), chars.next(), chars.next());
    if first.is_some_and(is_windows_separator) && second.is_some_and(is_windows_separator) {
        return Err(CoreError::invalid_field(
            field,
            "Network (UNC) and device paths are not allowed: use a path on a drive, such as \
             C:\\Games\\game.exe",
        ));
    }
    let has_drive = first.is_some_and(|c| c.is_ascii_alphabetic()) && second == Some(':');
    if !has_drive {
        return Err(CoreError::invalid_field(
            field,
            "The path must be absolute and start with a drive, such as C:\\",
        ));
    }
    if !third.is_some_and(is_windows_separator) {
        return Err(CoreError::invalid_field(
            field,
            "The path must have a separator after the drive, such as C:\\game.exe, not \
             C:game.exe",
        ));
    }
    // The drive letter and its colon are the first two bytes (both ASCII).
    if value[2..].contains(':') {
        return Err(CoreError::invalid_field(
            field,
            "The path cannot contain ':' after the drive",
        ));
    }
    if value.contains(WINDOWS_RESERVED_CHARS) {
        return Err(CoreError::invalid_field(
            field,
            "The path cannot contain < > \" | ? or *",
        ));
    }
    Ok(())
}

/// An optional absolute path. `None`, an empty string and a blank string all mean "not set". Any
/// other value is returned as typed.
pub(crate) fn optional_path(field: &str, value: Option<&str>) -> CoreResult<Option<String>> {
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
pub(crate) fn arguments(value: Option<&str>) -> CoreResult<Option<String>> {
    let Some(value) = value.filter(|v| !v.trim().is_empty()) else {
        return Ok(None);
    };
    if value.chars().count() > MAX_TEXT_CHARS {
        return Err(too_long("launch_arguments", MAX_TEXT_CHARS));
    }
    plain_text("launch_arguments", value)?;
    Ok(Some(value.to_owned()))
}

/// The target of a launch config, by kind: an absolute path (existing or not: the launcher's
/// "Locate…" flow handles a missing file) or a URI that [`uri`] accepts. On Windows an
/// executable target must end in `.exe`.
pub(crate) fn launch_target(kind: LaunchKind, value: &str) -> CoreResult<String> {
    launch_target_on(kind, value, Platform::NATIVE)
}

fn launch_target_on(kind: LaunchKind, value: &str, platform: Platform) -> CoreResult<String> {
    match kind {
        LaunchKind::Executable => {
            executable_path("target", value, platform)?;
            Ok(value.to_owned())
        }
        LaunchKind::Uri => uri("target", value),
    }
}

/// An absolute path to something that can be started: on Windows it must end in `.exe`.
pub(crate) fn executable_path(field: &str, value: &str, platform: Platform) -> CoreResult<()> {
    absolute_path_on(field, value, MAX_TEXT_CHARS, platform)?;
    if platform == Platform::Windows && !has_exe_extension(value) {
        return Err(CoreError::invalid_field(
            field,
            "The file must be an .exe file",
        ));
    }
    Ok(())
}

/// The text checks on the path that `games_add_via_picker` got from the picker, before
/// [`game_file`] reads the file.
pub(super) fn game_path(path: &str) -> CoreResult<()> {
    executable_path("path", path, Platform::NATIVE)
}

/// A URI with a scheme (RFC 3986: a letter, then letters, digits, `+`, `-` or `.`), something after
/// the scheme, no whitespace or character that [`plain_text`] refuses, and a scheme that is not in
/// [`DENIED_URI_SCHEMES`]. Returns the trimmed URI.
///
/// A scheme of one letter is refused: it is a Windows drive (`C:\Games\game.exe`), which belongs in an
/// `executable` config.
pub(crate) fn uri(field: &str, value: &str) -> CoreResult<String> {
    let uri = value.trim();
    if uri.chars().count() > MAX_TEXT_CHARS {
        return Err(too_long(field, MAX_TEXT_CHARS));
    }
    if uri.chars().any(|c| c.is_whitespace() || is_hidden(c)) {
        return Err(CoreError::invalid_field(
            field,
            "A URI cannot contain spaces, control characters or invisible formatting characters",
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

pub(crate) fn is_valid_scheme(scheme: &str) -> bool {
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme.len() >= 2
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// A process matcher value, by kind. Returns the trimmed value.
///
/// - `exe_name`: a file name of 1 to [`MAX_EXE_NAME_CHARS`] characters, without `/` or `\`
/// - `exe_path`: an absolute path (see [`absolute_path`]) of at most [`MAX_MATCHER_VALUE_CHARS`]
///   characters
/// - `exe_folder`: the same as `exe_path`, and not a root or a drive root, which would match every
///   process
/// - `cmdline_contains`: [`MIN_CMDLINE_CHARS`] to [`MAX_MATCHER_VALUE_CHARS`] characters after
///   trimming
///
/// No kind allows a character that [`plain_text`] refuses.
pub(crate) fn matcher(kind: MatcherKind, value: &str) -> CoreResult<String> {
    matcher_on(kind, value, Platform::NATIVE)
}

fn matcher_on(kind: MatcherKind, value: &str, platform: Platform) -> CoreResult<String> {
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
            plain_text("value", value)?;
        }
        MatcherKind::ExePath => {
            absolute_path_on("value", value, MAX_MATCHER_VALUE_CHARS, platform)?;
        }
        MatcherKind::ExeFolder => {
            absolute_path_on("value", value, MAX_MATCHER_VALUE_CHARS, platform)?;
            if path_parts(value, platform).1.is_empty() {
                return Err(CoreError::invalid_field(
                    "value",
                    "A whole drive cannot be a game's folder: every program would match",
                ));
            }
        }
        MatcherKind::CmdlineContains => {
            let chars = value.chars().count();
            if chars < MIN_CMDLINE_CHARS {
                return Err(CoreError::invalid_field(
                    "value",
                    format!(
                        "The command-line text must have at least {MIN_CMDLINE_CHARS} \
                         characters: a shorter text matches almost every process"
                    ),
                ));
            }
            if chars > MAX_MATCHER_VALUE_CHARS {
                return Err(too_long("value", MAX_MATCHER_VALUE_CHARS));
            }
            plain_text("value", value)?;
        }
    }
    Ok(value.to_owned())
}

/// The drive letter (Windows, upper-case) and the non-empty components of a path, for folder
/// comparisons. Lexical: `.` and `..` are components like any other.
fn path_parts(path: &str, platform: Platform) -> (Option<char>, Vec<&str>) {
    match platform {
        Platform::Unix => (None, path.split('/').filter(|c| !c.is_empty()).collect()),
        Platform::Windows => {
            let bytes = path.as_bytes();
            let (drive, rest) =
                if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                    // Two ASCII bytes: slicing after them is on a character boundary.
                    (Some(char::from(bytes[0].to_ascii_uppercase())), &path[2..])
                } else {
                    (None, path)
                };
            (
                drive,
                rest.split(is_windows_separator)
                    .filter(|c| !c.is_empty())
                    .collect(),
            )
        }
    }
}

/// The top-level Linux folders whose programs are never one game's (desktop.md § Matchers).
const UNIX_SYSTEM_FOLDERS: &[&str] = &["usr", "bin", "sbin", "lib", "lib64", "etc"];

fn is_program_files(component: &str) -> bool {
    component.eq_ignore_ascii_case("Program Files")
        || component.eq_ignore_ascii_case("Program Files (x86)")
}

/// Why `folder` is too broad to be a game's default `exe_folder` matcher (ADR 0015), or `None` if
/// it is not. `home` is the user's home folder. Text only: the file system is not touched.
pub(super) fn folder_too_broad(folder: &str, home: Option<&str>) -> Option<NoFolderReason> {
    folder_too_broad_on(folder, home, Platform::NATIVE)
}

fn folder_too_broad_on(
    folder: &str,
    home: Option<&str>,
    platform: Platform,
) -> Option<NoFolderReason> {
    let (_, parts) = path_parts(folder, platform);
    if parts.is_empty() {
        return Some(NoFolderReason::Root);
    }
    if home.is_some_and(|home| same_folder_on(folder, home, platform)) {
        return Some(NoFolderReason::Home);
    }
    match platform {
        Platform::Unix => {
            if UNIX_SYSTEM_FOLDERS.contains(&parts[0]) {
                return Some(NoFolderReason::System);
            }
        }
        Platform::Windows => {
            if parts[0].eq_ignore_ascii_case("windows") {
                return Some(NoFolderReason::System);
            }
            if parts.len() == 1 && is_program_files(parts[0]) {
                return Some(NoFolderReason::ProgramFiles);
            }
        }
    }
    // A Wine prefix's C: drive, wherever the prefix is.
    if let Some(at) = parts.iter().position(|c| c.eq_ignore_ascii_case("drive_c")) {
        let inside = &parts[at + 1..];
        match inside {
            [] => return Some(NoFolderReason::Root),
            [first, ..] if first.eq_ignore_ascii_case("windows") => {
                return Some(NoFolderReason::System);
            }
            [only] if is_program_files(only) => return Some(NoFolderReason::ProgramFiles),
            _ => {}
        }
    }
    None
}

/// Whether two folders are the same, compared by components: separators at the end and repeated
/// separators do not count, and on Windows `/` counts as `\` and case is ignored.
pub(super) fn same_folder(a: &str, b: &str) -> bool {
    same_folder_on(a, b, Platform::NATIVE)
}

fn same_folder_on(a: &str, b: &str, platform: Platform) -> bool {
    let (drive_a, parts_a) = path_parts(a, platform);
    let (drive_b, parts_b) = path_parts(b, platform);
    drive_a == drive_b
        && parts_a.len() == parts_b.len()
        && parts_a
            .iter()
            .zip(&parts_b)
            .all(|(x, y)| same_with(x, y, platform.ignores_case()))
}

/// Whether two matcher values are the same on this platform: ignoring case on Windows, whose file
/// systems ignore it, and exact elsewhere. The tracker uses the same rule to match processes.
pub(crate) fn same(a: &str, b: &str) -> bool {
    same_with(a, b, Platform::NATIVE.ignores_case())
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

/// The key under which an executable target is compared with the others
/// (`game_launch_config.target_key`). Two targets with the same key start the same file, as far as
/// the text tells:
///
/// - `.` components and repeated separators are dropped, and `..` removes the component before
///   it (never the root). This is lexical: a symbolic link before a `..` is not followed.
/// - On Windows `/` counts as `\`, the trailing dots and spaces of the last component are dropped
///   (Windows drops them when it opens the file), and case is ignored.
#[must_use]
pub(crate) fn target_key(path: &str) -> String {
    target_key_on(path, Platform::NATIVE)
}

fn target_key_on(path: &str, platform: Platform) -> String {
    let (prefix, rest, separator) = match platform {
        Platform::Unix => ("", path, '/'),
        Platform::Windows => {
            let has_drive = path.len() >= 2
                && path.as_bytes()[0].is_ascii_alphabetic()
                && path.as_bytes()[1] == b':';
            if has_drive {
                (&path[..2], &path[2..], '\\')
            } else {
                ("", path, '\\')
            }
        }
    };
    let rooted = rest.starts_with(|c| match platform {
        Platform::Unix => c == '/',
        Platform::Windows => is_windows_separator(c),
    });
    let mut parts: Vec<&str> = Vec::new();
    let split: Box<dyn Iterator<Item = &str>> = match platform {
        Platform::Unix => Box::new(rest.split('/')),
        Platform::Windows => Box::new(rest.split(is_windows_separator)),
    };
    for part in split {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() && !rooted {
                    parts.push("..");
                }
            }
            part => parts.push(part),
        }
    }
    if platform == Platform::Windows
        && let Some(last) = parts.last_mut()
    {
        let trimmed = last.trim_end_matches(['.', ' ']);
        if !trimmed.is_empty() {
            *last = trimmed;
        }
    }
    let mut key = String::with_capacity(path.len());
    key.push_str(prefix);
    if rooted {
        key.push(separator);
    }
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            key.push(separator);
        }
        key.push_str(part);
    }
    if platform.ignores_case() {
        key.chars().flat_map(char::to_lowercase).collect()
    } else {
        key
    }
}

/// Whether the last component of the path ends in `.exe`, in any case, after a non-empty stem.
/// Splits on both `/` and `\`, so that the Windows rule also runs in tests on Linux.
pub(crate) fn has_exe_extension(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
    name.rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && ext.eq_ignore_ascii_case("exe"))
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

/// Windows errors that a bad path causes: `ERROR_BAD_NETPATH` (53), `ERROR_BAD_NET_NAME` (67),
/// `ERROR_INVALID_NAME` (123), `ERROR_BAD_PATHNAME` (161), `ERROR_FILENAME_EXCED_RANGE` (206),
/// `ERROR_DIRECTORY` (267) and `ERROR_CANT_RESOLVE_FILENAME` (1921, a link loop).
const WINDOWS_BAD_PATH_ERRORS: &[i32] = &[53, 67, 123, 161, 206, 267, 1921];

/// Turns an error from reading the file the user picked into a `validation.invalid` (field
/// `field`) when the path caused it: it does not exist, is not readable, is too long, loops, or
/// is not a valid name. Those are logged at `debug` only. Any other error is a real failure and
/// stays `internal.io`.
pub(crate) fn file_error(field: &str, error: std::io::Error, platform: Platform) -> CoreError {
    let message = match error.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => "The file does not exist",
        ErrorKind::PermissionDenied => "The file cannot be read: permission denied",
        ErrorKind::InvalidFilename | ErrorKind::InvalidInput => {
            "The path is not valid: a name in it is too long or not allowed"
        }
        _ => match (platform, error.raw_os_error()) {
            (Platform::Unix, Some(code)) if is_unix_loop(code) => {
                "The path cannot be opened: it has a loop of symbolic links"
            }
            (Platform::Windows, Some(code)) if WINDOWS_BAD_PATH_ERRORS.contains(&code) => {
                "The path is not valid on this PC"
            }
            _ => return error.into(),
        },
    };
    // The error text can hold the path: only its kind is logged.
    tracing::debug!(kind = ?error.kind(), code = ?error.raw_os_error(), "the picked file cannot be read");
    CoreError::invalid_field(field, message)
}

/// `ELOOP`. `ErrorKind::FilesystemLoop` is not stable yet.
#[cfg(unix)]
const fn is_unix_loop(code: i32) -> bool {
    code == libc::ELOOP
}

#[cfg(not(unix))]
const fn is_unix_loop(_code: i32) -> bool {
    false
}

/// Whether `metadata` (of `path`) is the executable of this process, so that the app would track
/// itself. Compares the canonical paths, and on Linux also the file identity, which catches hard
/// links and a binary replaced since start.
fn is_own_executable(path: &str, metadata: &Metadata) -> bool {
    let canonical = |p: &Path| std::fs::canonicalize(p).ok();
    let own = std::env::current_exe().ok();
    if let (Some(own), Some(this)) = (
        own.as_deref().and_then(canonical),
        canonical(Path::new(path)),
    ) && own == this
    {
        return true;
    }
    same_file_as_self(metadata)
}

#[cfg(target_os = "linux")]
fn same_file_as_self(metadata: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self/exe")
        .is_ok_and(|own| own.dev() == metadata.dev() && own.ino() == metadata.ino())
}

#[cfg(not(target_os = "linux"))]
const fn same_file_as_self(_: &Metadata) -> bool {
    false
}

/// Checks the file that `games_add_via_picker` picked. Call [`game_path`] first: this function
/// reads the file system, so call it from a blocking thread.
///
/// The path must name an existing regular file. Symbolic links are followed: a link to a file
/// passes, a link to a folder does not. The file must be launchable, and must not be this app:
///
/// - Windows: its name ends in `.exe` ([`game_path`] checks it). `.lnk` and `.url` files come in
///   M2.
/// - Linux: it has an execute bit, or its name ends in `.exe` (a Wine or Proton game picked from a
///   prefix, which is no native executable). The check reads the permission bits, not the process
///   user, so a file that only another group may run also passes. The launcher reports a real
///   refusal.
pub(super) fn game_file(path: &str) -> CoreResult<()> {
    let metadata =
        std::fs::metadata(path).map_err(|error| file_error("path", error, Platform::NATIVE))?;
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
    if !has_exe_extension(path) && !has_execute_bit(&metadata) {
        let message = if cfg!(windows) {
            "The file must be an .exe file"
        } else {
            "The file is not executable and does not end in .exe"
        };
        return Err(CoreError::invalid_field("path", message));
    }
    if is_own_executable(path, &metadata) {
        return Err(CoreError::invalid_field(
            "path",
            "This is Gameplay Time Tracker itself, not a game",
        ));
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

    /// Bidi overrides and isolates, zero-width characters, the BOM, soft hyphen, tags, and the
    /// line and paragraph separators.
    const HIDDEN: &[char] = &[
        '\u{202E}',
        '\u{202A}',
        '\u{2066}',
        '\u{2069}',
        '\u{200B}',
        '\u{200D}',
        '\u{200E}',
        '\u{2060}',
        '\u{FEFF}',
        '\u{00AD}',
        '\u{061C}',
        '\u{E0041}',
        '\u{2028}',
        '\u{2029}',
        '\u{0085}',
        '\u{001B}',
        '\0',
    ];

    #[test]
    fn names_keep_joiners_and_tags_but_refuse_bidi_controls() {
        for good in [
            "Family \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}",
            "\u{0645}\u{06CC}\u{200C}\u{062E}\u{0648}\u{0627}\u{0647}\u{0645}",
            "Flag \u{1F3F4}\u{E0067}\u{E0062}\u{E0073}\u{E0063}\u{E0074}\u{E007F}",
        ] {
            assert!(name("name", good, 100).is_ok(), "{good:?}");
        }
        for bad in [
            "Safe\u{202E}gnp",
            "a\u{2066}b",
            "a\u{200F}b",
            "a\u{2028}b",
            "a\tb",
        ] {
            assert!(name("name", bad, 100).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn arguments_refuse_control_characters() {
        for bad in ["-a\nrm", "-a\u{1B}[2J", "-a\rb", "a\u{202E}b"] {
            assert!(arguments(Some(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn hidden_characters_are_refused_in_names_paths_uris_and_matchers() {
        let windows_path = r"C:\Games\x.exe";
        for c in HIDDEN {
            let text = format!("Safe{c}exe.gnp");
            assert_eq!(
                name("name", &text, 100).is_err(),
                is_hidden_in_name(*c),
                "{c:?} in a name"
            );
            assert!(
                absolute_path_on("target", &format!("/g/{text}"), 100, Platform::Unix).is_err(),
                "{c:?} in a Linux path"
            );
            let path = windows_path.replace('x', &text);
            assert!(
                absolute_path_on("target", &path, 100, Platform::Windows).is_err(),
                "{c:?} in a Windows path"
            );
            assert!(
                uri("target", &format!("steam://run{c}x")).is_err(),
                "{c:?} in a URI"
            );
            for kind in [
                MatcherKind::ExeName,
                MatcherKind::ExePath,
                MatcherKind::ExeFolder,
                MatcherKind::CmdlineContains,
            ] {
                let value = if matches!(kind, MatcherKind::ExePath | MatcherKind::ExeFolder) {
                    format!("/g/{text}")
                } else {
                    text.clone()
                };
                assert!(
                    matcher_on(kind, &value, Platform::Unix).is_err(),
                    "{c:?} in {kind:?}"
                );
            }
        }
        // Visible characters outside ASCII are fine.
        assert!(name("name", "Ōkami – 大神 ½", 100).is_ok());
        assert!(absolute_path_on("p", "/g/Ōkami/大神", 100, Platform::Unix).is_ok());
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
    fn linux_paths_start_with_a_slash() {
        for good in ["/", "/usr/bin/true", "/a b/c:d/e?f", "/x/../y"] {
            assert!(
                absolute_path_on("p", good, 100, Platform::Unix).is_ok(),
                "{good}"
            );
        }
        for bad in ["usr/bin", "~/game", r"C:\Games\game.exe", r"\\server\share"] {
            assert!(
                absolute_path_on("p", bad, 100, Platform::Unix).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn windows_paths_need_a_drive_and_refuse_unc_streams_and_drive_relative_forms() {
        for good in [
            r"C:\Games\game.exe",
            "c:/Games/game.exe",
            r"Z:\home\me\game.exe",
            r"D:\",
            r"C:\Games\..\x\.\game.exe",
        ] {
            assert!(
                absolute_path_on("target", good, 100, Platform::Windows).is_ok(),
                "{good}"
            );
        }
        for bad in [
            // UNC, and the device and verbatim prefixes.
            r"\\attacker.example\share\a.exe",
            "//attacker.example/share/a.exe",
            r"\/attacker.example\share\a.exe",
            r"\\?\C:\Games\game.exe",
            r"\\?\UNC\host\share\a.exe",
            r"\\.\pipe\x",
            r"\\.\C:\game.exe",
            // Alternate data streams.
            r"C:\Games\game.exe:hidden",
            r"C:\Games\game.exe::$DATA",
            r"C:\Games:x\game.exe",
            // Drive-relative and root-relative.
            "C:game.exe",
            "C:",
            r"\Games\game.exe",
            "/Games/game.exe",
            // Relative.
            "game.exe",
            r"Games\game.exe",
            // Reserved characters.
            r"C:\Games\ga?e.exe",
            r"C:\Games\*.exe",
            r#"C:\Games\"game".exe"#,
            r"C:\Games\a<b.exe",
            r"C:\Games\a|b.exe",
            // Not a drive letter.
            r"1:\game.exe",
            r"é:\game.exe",
        ] {
            let error = absolute_path_on("target", bad, 100, Platform::Windows).expect_err(bad);
            assert_eq!(field(&error), Some("target"), "{bad}");
        }
    }

    #[test]
    fn windows_executable_targets_end_in_exe() {
        for good in [r"C:\Games\game.exe", r"C:\Games\GAME.EXE", "C:/g/a.b.Exe"] {
            assert!(
                launch_target_on(LaunchKind::Executable, good, Platform::Windows).is_ok(),
                "{good}"
            );
        }
        for bad in [
            r"C:\Games\game",
            r"C:\Games\game.bat",
            r"C:\Games\game.lnk",
            r"C:\Games\game.exe.txt",
            r"C:\Games\game.exe ",
            r"C:\Games\.exe",
            r"C:\Games\x.exe\",
        ] {
            let error =
                launch_target_on(LaunchKind::Executable, bad, Platform::Windows).expect_err(bad);
            assert_eq!(field(&error), Some("target"), "{bad}");
        }
        // Linux runs files without an extension.
        assert!(launch_target_on(LaunchKind::Executable, "/usr/bin/true", Platform::Unix).is_ok());
        // A URI target has no extension rule.
        assert!(
            launch_target_on(LaunchKind::Uri, "steam://rungameid/1", Platform::Windows).is_ok()
        );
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
            "steam://run\u{202e}gnp.exe",
        ] {
            let error = uri("target", bad).expect_err(bad);
            assert_eq!(field(&error), Some("target"), "{bad}");
        }
    }

    #[test]
    fn matcher_values_are_checked_by_kind() {
        for platform in [Platform::Unix, Platform::Windows] {
            let abs = match platform {
                Platform::Windows => r"C:\g\game.exe",
                Platform::Unix => "/g/game.exe",
            };
            let m = |kind, value: &str| matcher_on(kind, value, platform);
            assert_eq!(
                m(MatcherKind::ExeName, " Game.exe ").ok().as_deref(),
                Some("Game.exe")
            );
            assert!(m(MatcherKind::ExeName, &"x".repeat(260)).is_ok());
            for bad in ["", "  ", "dir/game.exe", r"dir\game.exe", "/game.exe"] {
                assert!(m(MatcherKind::ExeName, bad).is_err(), "{bad}");
            }
            assert!(m(MatcherKind::ExeName, &"x".repeat(261)).is_err());

            assert!(m(MatcherKind::ExePath, abs).is_ok());
            assert!(m(MatcherKind::ExePath, "game.exe").is_err());
            assert!(m(MatcherKind::ExePath, "").is_err());
            // A matcher is a path the tracker compares, not one it opens, so it needs no .exe.
            let long_ok = format!("{abs}{}", "x".repeat(1024 - abs.len()));
            assert!(m(MatcherKind::ExePath, &long_ok).is_ok());
            assert!(m(MatcherKind::ExePath, &format!("{long_ok}x")).is_err());

            assert!(m(MatcherKind::CmdlineContains, "abc").is_ok());
            assert_eq!(
                m(MatcherKind::CmdlineContains, "  abc  ").ok().as_deref(),
                Some("abc")
            );
            for bad in ["", "ab", "  ab  ", "a  "] {
                assert!(m(MatcherKind::CmdlineContains, bad).is_err(), "{bad:?}");
            }
            assert!(m(MatcherKind::CmdlineContains, &"x".repeat(1024)).is_ok());
            let error = m(MatcherKind::CmdlineContains, &"x".repeat(1025)).expect_err("1025");
            assert_eq!(field(&error), Some("value"));
        }
        assert!(matcher_on(MatcherKind::ExePath, r"\\host\s\a.exe", Platform::Windows).is_err());
        assert!(matcher_on(MatcherKind::ExePath, r"C:\a.exe:ads", Platform::Windows).is_err());
    }

    #[test]
    fn an_exe_folder_is_an_absolute_path_that_is_not_a_root() {
        let unix = |v: &str| matcher_on(MatcherKind::ExeFolder, v, Platform::Unix);
        let windows = |v: &str| matcher_on(MatcherKind::ExeFolder, v, Platform::Windows);
        assert_eq!(unix(" /games/foo/ ").ok().as_deref(), Some("/games/foo/"));
        assert!(windows(r"C:\Games\Foo").is_ok());
        assert!(windows("C:/Games/Foo/").is_ok());
        for bad in ["", "games/foo", "/", "//"] {
            assert!(unix(bad).is_err(), "{bad:?}");
        }
        for bad in [r"C:\", "C:/", r"\\nas\games\foo", r"Games\Foo"] {
            assert!(windows(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn folders_that_are_too_broad_get_no_folder_matcher() {
        use NoFolderReason::{Home, ProgramFiles, Root, System};
        let unix = |f: &str| folder_too_broad_on(f, Some("/home/me"), Platform::Unix);
        let windows = |f: &str| folder_too_broad_on(f, Some(r"C:\Users\Me"), Platform::Windows);

        for (folder, reason) in [
            ("/", Some(Root)),
            ("/home/me", Some(Home)),
            ("/home/me/", Some(Home)),
            ("/usr/bin", Some(System)),
            ("/usr/games", Some(System)),
            ("/bin", Some(System)),
            ("/etc/foo", Some(System)),
            ("/games/pfx/drive_c", Some(Root)),
            ("/games/pfx/drive_c/windows/system32", Some(System)),
            ("/games/pfx/drive_c/Program Files (x86)", Some(ProgramFiles)),
            ("/games/pfx/drive_c/program files", Some(ProgramFiles)),
            // Fine: a game's own folder, at any depth.
            (
                "/games/pfx/drive_c/Program Files (x86)/EA GAMES/NFSU2",
                None,
            ),
            ("/home/me/Games/Foo", None),
            ("/mnt/data/Games/Cyberpunk 2077", None),
            ("/opt/foo", None),
            ("/usrlocal/foo", None),
        ] {
            assert_eq!(unix(folder), reason, "{folder}");
        }
        for (folder, reason) in [
            (r"C:\", Some(Root)),
            ("D:", Some(Root)),
            (r"c:\users\me", Some(Home)),
            (r"C:\Windows\System32", Some(System)),
            (r"C:\Program Files", Some(ProgramFiles)),
            ("C:/Program Files (x86)/", Some(ProgramFiles)),
            (r"C:\Program Files (x86)\Steam\steamapps\common\Foo", None),
            (r"D:\Games\Foo", None),
        ] {
            assert_eq!(windows(folder), reason, "{folder}");
        }
        assert_eq!(folder_too_broad_on("/home/me", None, Platform::Unix), None);
    }

    #[test]
    fn folders_compare_by_components_and_the_case_rule() {
        assert!(same_folder_on("/games/foo", "/games/foo/", Platform::Unix));
        assert!(same_folder_on("/games//foo", "/games/foo", Platform::Unix));
        assert!(!same_folder_on("/games/foo", "/games/Foo", Platform::Unix));
        assert!(!same_folder_on(
            "/games/foo",
            "/games/foo/bar",
            Platform::Unix
        ));
        assert!(same_folder_on(
            r"C:\Games\Foo",
            "c:/games/foo/",
            Platform::Windows
        ));
        assert!(!same_folder_on(
            r"C:\Games\Foo",
            r"D:\Games\Foo",
            Platform::Windows
        ));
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
    fn target_keys_normalise_the_path_as_text() {
        let unix = |p| target_key_on(p, Platform::Unix);
        for same in [
            "/usr/bin/true",
            "/usr/bin/./true",
            "/usr/bin//true",
            "/usr//bin/././/true",
            "/usr/bin/../bin/true",
            "/usr/lib/../../usr/bin/true",
            "/../usr/bin/true",
            "/usr/bin/true/",
        ] {
            assert_eq!(unix(same), "/usr/bin/true", "{same}");
        }
        assert_ne!(unix("/usr/bin/True"), unix("/usr/bin/true"));
        assert_ne!(unix("/usr/bin/true "), unix("/usr/bin/true"));
        assert_eq!(unix("/"), "/");

        let windows = |p| target_key_on(p, Platform::Windows);
        for same in [
            r"C:\Games\Game.exe",
            r"c:\games\game.EXE",
            "C:/Games/Game.exe",
            r"C:\Games\\.\Game.exe",
            r"C:\Other\..\Games\Game.exe",
            r"C:\Games/Sub\../Game.exe",
            r"C:\Games\Game.exe.",
            r"C:\Games\Game.exe . .",
            r"C:\ÄÖ\..\Games\GAME.exe",
        ] {
            assert_eq!(windows(same), r"c:\games\game.exe", "{same}");
        }
        assert_ne!(windows(r"D:\Games\Game.exe"), windows(r"C:\Games\Game.exe"));
        assert_eq!(windows(r"C:\ÄÖ\x.exe"), r"c:\äö\x.exe");
    }

    #[test]
    fn the_exe_extension_is_checked_in_any_case() {
        for yes in [
            "a.exe",
            "a.EXE",
            "a.Exe",
            "/x/y.z.exe",
            r"C:\x\y.exe",
            "C:/x.y/z.exe",
        ] {
            assert!(has_exe_extension(yes), "{yes}");
        }
        for no in [
            "a",
            "a.exe.txt",
            "a.lnk",
            "a.url",
            "exe",
            ".exe",
            "a.exe2",
            r"C:\x.exe\y",
            "/x.exe/",
        ] {
            assert!(!has_exe_extension(no), "{no}");
        }
    }

    fn os_error(kind: ErrorKind) -> std::io::Error {
        std::io::Error::new(kind, "/home/someone/secret path")
    }

    #[test]
    fn file_errors_caused_by_the_path_are_validation_errors() {
        for platform in [Platform::Unix, Platform::Windows] {
            for kind in [
                ErrorKind::NotFound,
                ErrorKind::NotADirectory,
                ErrorKind::PermissionDenied,
                ErrorKind::InvalidFilename,
                ErrorKind::InvalidInput,
            ] {
                let error = file_error("path", os_error(kind), platform);
                assert_eq!(error.code(), "validation.invalid", "{kind:?}");
                assert_eq!(field(&error), Some("path"));
                assert!(!error.to_string().contains("secret"));
            }
            // A real failure stays internal.
            let error = file_error("path", os_error(ErrorKind::Other), platform);
            assert_eq!(error.code(), "internal.io");
        }
        for code in WINDOWS_BAD_PATH_ERRORS {
            let error = std::io::Error::from_raw_os_error(*code);
            assert_eq!(
                file_error("path", error, Platform::Windows).code(),
                "validation.invalid",
                "{code}"
            );
        }
        // ERROR_DISK_FULL (112) is no path problem.
        let error = std::io::Error::from_raw_os_error(112);
        assert_eq!(
            file_error("path", error, Platform::Windows).code(),
            "internal.io"
        );
        #[cfg(unix)]
        {
            let error = std::io::Error::from_raw_os_error(libc::ELOOP);
            assert_eq!(
                file_error("path", error, Platform::Unix).code(),
                "validation.invalid"
            );
            let error = std::io::Error::from_raw_os_error(libc::EIO);
            assert_eq!(
                file_error("path", error, Platform::Unix).code(),
                "internal.io"
            );
        }
    }
}
