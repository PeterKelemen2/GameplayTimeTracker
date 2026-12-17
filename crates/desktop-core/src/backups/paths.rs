//! The path rules of a snapshot's relative paths ([cloud.md § Snapshots], [ADR 0028]).
//!
//! One pure function, [`check_relative_path`]: the walk skips a file whose path breaks a rule
//! (`invalid_path`), and the restore checks every stored path again before it writes. A
//! snapshot must restore on Windows, so the rules are Windows' on every platform. The function
//! never touches the file system.
//!
//! The rules are a little stricter than cloud.md's: they also refuse the characters that Windows
//! cannot store in a name (`< > " | ? *`), and the device names `COM0` and `LPT0`, which
//! Microsoft lists as reserved too. A snapshot made on Linux could otherwise fail half way when
//! it is restored on Windows.
//!
//! [cloud.md § Snapshots]: ../../../../docs/architecture/cloud.md#snapshots
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md

/// The longest relative path, in bytes.
pub const MAX_RELATIVE_PATH_BYTES: usize = 1024;

/// Why a relative path breaks the rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathRule {
    /// The path is empty.
    Empty,
    /// More than [`MAX_RELATIVE_PATH_BYTES`] bytes.
    TooLong,
    /// It starts with `/`.
    Absolute,
    /// It holds a `\`.
    Backslash,
    /// It holds a `:` (a drive prefix, or an alternate data stream on Windows).
    Colon,
    /// It holds one of `< > " | ? *`, which Windows cannot store in a name.
    ReservedCharacter,
    /// It holds NUL or another control character.
    Control,
    /// Two `/` in a row, or a `/` at the end.
    EmptySegment,
    /// A segment ends in a dot or a space (`.` and `..` included).
    TrailingDotOrSpace,
    /// A segment is a Windows device name, with or without an extension.
    DeviceName,
}

/// The Windows device names, in upper case. `CONIN$` and `CONOUT$` are devices on current
/// Windows too; the cloud's list leaves them out, and refusing more here is safe.
const DEVICE_NAMES: &[&str] = &["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

/// The characters besides `\`, `:` and the control characters that Windows cannot store in a
/// name.
const RESERVED_CHARACTERS: [char; 6] = ['<', '>', '"', '|', '?', '*'];

/// Checks a `/`-separated relative path. See the module documentation.
///
/// # Errors
///
/// The first rule that the path breaks.
pub fn check_relative_path(path: &str) -> Result<(), PathRule> {
    if path.is_empty() {
        return Err(PathRule::Empty);
    }
    if path.len() > MAX_RELATIVE_PATH_BYTES {
        return Err(PathRule::TooLong);
    }
    if path.starts_with('/') {
        return Err(PathRule::Absolute);
    }
    if path.chars().any(char::is_control) {
        return Err(PathRule::Control);
    }
    if path.contains('\\') {
        return Err(PathRule::Backslash);
    }
    if path.contains(':') {
        return Err(PathRule::Colon);
    }
    if path.contains(RESERVED_CHARACTERS) {
        return Err(PathRule::ReservedCharacter);
    }
    for segment in path.split('/') {
        check_segment(segment)?;
    }
    Ok(())
}

fn check_segment(segment: &str) -> Result<(), PathRule> {
    if segment.is_empty() {
        return Err(PathRule::EmptySegment);
    }
    // `.` and `..` end in a dot too.
    if segment.ends_with(['.', ' ']) {
        return Err(PathRule::TrailingDotOrSpace);
    }
    if is_device_name(segment) {
        return Err(PathRule::DeviceName);
    }
    Ok(())
}

/// Whether Windows reads the segment as a device: the part before the first dot, without
/// trailing spaces, is a device name in any case (`con`, `Aux.txt`, `COM1 .log`, `lpt¹`).
fn is_device_name(segment: &str) -> bool {
    let base = segment
        .split('.')
        .next()
        .unwrap_or(segment)
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if DEVICE_NAMES.contains(&base.as_str()) {
        return true;
    }
    let numbered = base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"));
    // COM0 to COM9 and LPT0 to LPT9; Windows also reads the superscript digits ¹, ² and ³.
    // Microsoft lists COM0 and LPT0 as reserved; the cloud's list leaves them out.
    numbered.is_some_and(|digit| {
        matches!(
            digit,
            "0" | "1"
                | "2"
                | "3"
                | "4"
                | "5"
                | "6"
                | "7"
                | "8"
                | "9"
                | "\u{b9}"
                | "\u{b2}"
                | "\u{b3}"
        )
    })
}

/// The key under which two paths clash on Windows: the path in lower case. Windows compares
/// names without regard to case.
pub(crate) fn case_key(path: &str) -> String {
    path.to_lowercase()
}
