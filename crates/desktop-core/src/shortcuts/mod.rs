//! Parsers for shortcut files: Windows `.lnk` (MS-SHLLINK) and `.url` (Internet Shortcut) files,
//! and freedesktop `.desktop` entries ([ADR 0019], desktop.md § Launcher).
//!
//! A shortcut file is untrusted input: the user picks it, but anyone can have written it. So:
//!
//! - The parsers are pure functions over bytes. They never touch the file system. What they need
//!   from the system (environment variables for `.lnk`, the `PATH` lookup for `.desktop`) comes
//!   through [`ShortcutEnv`], so the tests are deterministic and run every format on every platform.
//! - Every read is bounds-checked, nothing panics on any input, and no allocation is larger than the
//!   input (which is capped: [`MAX_LNK_BYTES`], [`MAX_TEXT_SHORTCUT_BYTES`]).
//! - Every value in the result passes the same text checks as a launch config that the user types
//!   (`games/validate.rs`): absolute paths, no UNC or device path, no control or bidi characters, a
//!   valid URI. A value that fails refuses the whole shortcut, with `validation.invalid` and a field
//!   name. No error message repeats a value from the file.
//!
//! Paths follow the rules of the format's own platform: Windows rules for `.lnk` and for a
//! `file:` URL in a `.url`, Linux rules for `.desktop`. Which formats the add-game flow offers on
//! which platform is its own decision (ADR 0019).
//!
//! [ADR 0019]: ../../../../docs/decisions/0019-shortcut-import.md

mod desktop;
mod lnk;
mod url;

#[cfg(test)]
pub(crate) mod tests;

use std::io::Read;

use crate::error::{CoreError, CoreResult};
use crate::games::validate::{self, Platform};

/// The largest `.lnk` file that is read. Real ones are a few KiB; the format's own fields allow
/// about 450 KiB (five strings of 65 535 UTF-16 characters).
pub const MAX_LNK_BYTES: u64 = 1024 * 1024;
/// The largest `.url` or `.desktop` file that is read. Real ones are well under 4 KiB.
pub const MAX_TEXT_SHORTCUT_BYTES: u64 = 64 * 1024;

/// The Windows environment variables that a `.lnk` file may use as `%NAME%`. All of them are
/// folders. Any other `%NAME%` stays as written, as `ExpandEnvironmentStrings` keeps an unknown
/// name. Names compare without regard to case, as on Windows.
pub const HONOURED_VARIABLES: &[&str] = &[
    "SystemDrive",
    "SystemRoot",
    "windir",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "CommonProgramFiles",
    "CommonProgramFiles(x86)",
    "CommonProgramW6432",
    "ProgramData",
    "ALLUSERSPROFILE",
    "PUBLIC",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
];

/// The field of structural errors (a damaged file, a missing entry), as opposed to a value that
/// fails its check.
const SHORTCUT_FIELD: &str = "shortcut";
const TARGET_FIELD: &str = "target";
const WORKING_DIRECTORY_FIELD: &str = "working_directory";
const ICON_FIELD: &str = "icon";
const NAME_FIELD: &str = "name";
/// The longest icon theme name, in characters. Theme names are file names without extension.
const MAX_ICON_NAME_CHARS: usize = 255;

/// The format of a shortcut file, from its extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutFormat {
    /// A Windows Shell Link (`.lnk`).
    Lnk,
    /// A Windows Internet Shortcut (`.url`).
    Url,
    /// A freedesktop Desktop Entry (`.desktop`).
    Desktop,
}

impl ShortcutFormat {
    /// The format for a file name or path, by its extension in any case. `None` for any other file.
    #[must_use]
    pub fn from_path(path: &str) -> Option<Self> {
        let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
        let (stem, extension) = name.rsplit_once('.')?;
        if stem.is_empty() {
            return None;
        }
        [
            ("lnk", Self::Lnk),
            ("url", Self::Url),
            ("desktop", Self::Desktop),
        ]
        .into_iter()
        .find(|(known, _)| extension.eq_ignore_ascii_case(known))
        .map(|(_, format)| format)
    }

    /// The largest file of this format that is read.
    #[must_use]
    pub const fn max_bytes(self) -> u64 {
        match self {
            Self::Lnk => MAX_LNK_BYTES,
            Self::Url | Self::Desktop => MAX_TEXT_SHORTCUT_BYTES,
        }
    }
}

/// What a shortcut file resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    pub target: ShortcutTarget,
    /// Where the asset pipeline can find an icon, if the file names one.
    pub icon: Option<IconHint>,
    /// The display name the file gives (`Name` of a `.desktop` entry, not localised). `.lnk` and
    /// `.url` files have none: their file name is the name.
    pub name: Option<String>,
}

/// The launch target of a shortcut: the fields of an `executable` or a `uri` launch config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutTarget {
    Executable {
        /// The absolute path of the program.
        path: String,
        /// The arguments as the user would type them, so that the launcher's splitting gives the
        /// same argument vector: a Windows command line for `.lnk`, POSIX shell words for
        /// `.desktop`. `None` when there are none.
        arguments: Option<String>,
        working_directory: Option<String>,
        /// Set when the program is not the game itself but starts it (or something else):
        /// `env`, `flatpak`, a game launcher, Wine, a shell. Such a target gets no default
        /// matchers (ADR 0019).
        wrapper: Option<WrapperKind>,
    },
    /// A URI for the OS to open. The launcher's allowlist decides later whether it opens without a
    /// confirmation.
    Uri { uri: String },
}

impl ShortcutTarget {
    /// Whether the target is the game's own executable, which gets the default matchers of a
    /// picked exe (ADR 0015, ADR 0016). A wrapper or a URI gets none (ADR 0019).
    #[must_use]
    pub const fn is_direct_executable(&self) -> bool {
        matches!(self, Self::Executable { wrapper: None, .. })
    }
}

/// A program that starts another program, so that its name and folder say nothing about the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrapperKind {
    /// `env VAR=value program …`
    Env,
    /// `flatpak run app.id …`
    Flatpak,
    /// Hands a file or URI to the desktop: `xdg-open`, `gio open`, `kde-open`, `explorer.exe`.
    Opener,
    /// A game launcher or store client: Steam, Lutris, Heroic, Epic, GOG Galaxy, …
    Launcher,
    /// Wine, Proton or `umu-run`.
    Wine,
    /// A tool that runs the program under it: `gamemoderun`, `mangohud`, `gamescope`, `prime-run`,
    /// …
    Tool,
    /// A shell, script host or language runtime: `sh`, `bash`, `cmd.exe`, `powershell`, `java`, …
    Interpreter,
}

/// Where the asset pipeline can find an icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IconHint {
    /// An icon in a file: an `.ico` or image, or the icon with this index in the resources of an
    /// `.exe` or `.dll` (a negative index is a resource ID, as in Windows).
    File { path: String, index: i32 },
    /// A name in the freedesktop icon theme (`Icon=steam_icon_570` in a `.desktop` file).
    Theme { name: String },
}

/// What the parsers need from the system, injected so that tests are deterministic.
pub trait ShortcutEnv {
    /// The value of a Windows environment variable, for `%NAME%` in a `.lnk` file. It is called
    /// only with a name from [`HONOURED_VARIABLES`], spelt as there.
    fn var(&self, name: &str) -> Option<String>;

    /// For a `.desktop` file: a bare program name (`steam`) is searched in `PATH`, and an absolute
    /// path is returned when it is an executable file. `None` when no such program exists.
    fn find_program(&self, program: &str) -> Option<String>;
}

/// The real environment of this process.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemEnv;

impl ShortcutEnv for SystemEnv {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    /// Touches the file system: call it from a blocking thread. Only absolute `PATH` entries are
    /// searched (an entry such as `.` would depend on the current folder). On Windows it finds
    /// nothing, because `.desktop` files are a Linux format and a path from one must not reach the
    /// Windows file system (a `//host/share` path would connect to the host, ADR 0014).
    fn find_program(&self, program: &str) -> Option<String> {
        if !cfg!(unix) || validate::plain_text(TARGET_FIELD, program).is_err() {
            return None;
        }
        if program.starts_with('/') {
            return is_executable_file(program).then(|| program.to_owned());
        }
        if program.contains('/') || program == "." || program == ".." {
            return None;
        }
        let path = std::env::var("PATH").ok()?;
        path.split(':')
            .filter(|dir| dir.starts_with('/'))
            .map(|dir| format!("{}/{program}", dir.trim_end_matches('/')))
            .find(|candidate| is_executable_file(candidate))
    }
}

#[cfg(unix)]
fn is_executable_file(path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
const fn is_executable_file(_: &str) -> bool {
    false
}

/// Parses a shortcut file of the given format. `bytes` larger than the format's cap are refused.
///
/// # Errors
///
/// `validation.invalid` when the file is damaged, too large, or resolves to nothing usable, or
/// when a value in it fails its check. `details.field` names the value: `shortcut` for the file
/// as a whole, else `target`, `launch_arguments`, `working_directory`, `icon` or `name`.
pub fn parse(format: ShortcutFormat, bytes: &[u8], env: &dyn ShortcutEnv) -> CoreResult<Shortcut> {
    if bytes.len() as u64 > format.max_bytes() {
        return Err(too_large(format.max_bytes()));
    }
    match format {
        ShortcutFormat::Lnk => lnk::parse(bytes, env),
        ShortcutFormat::Url => url::parse(bytes),
        ShortcutFormat::Desktop => desktop::parse(bytes, env),
    }
}

/// Reads a shortcut file that the user picked, with the cap of its format: the format comes from
/// the extension. See [`read_capped`].
///
/// # Errors
///
/// As [`read_capped`], and `validation.invalid` when the extension is not `.lnk`, `.url` or
/// `.desktop`.
pub fn read_shortcut_file(path: &str) -> CoreResult<(ShortcutFormat, Vec<u8>)> {
    let format = ShortcutFormat::from_path(path).ok_or_else(|| {
        CoreError::invalid_field("path", "The file is not a .lnk, .url or .desktop shortcut")
    })?;
    Ok((format, read_capped(path, format.max_bytes())?))
}

/// Reads at most `max_bytes` of a file. The path is checked as text first, so a UNC path never
/// reaches the file system (ADR 0014). A larger file is refused from its size, without reading
/// it; a file that grows while it is read is refused after `max_bytes + 1` bytes. On Linux the file
/// is opened without blocking, so a FIFO cannot hang the call; anything that is not a regular
/// file is refused. Touches the file system: call it from a blocking thread.
///
/// # Errors
///
/// `validation.invalid` (field `path`) for a bad path, a missing or unreadable file, a folder or
/// other non-regular file, or a file larger than `max_bytes`. `internal.io` for other read errors.
pub fn read_capped(path: &str, max_bytes: u64) -> CoreResult<Vec<u8>> {
    validate::absolute_path("path", path)?;
    let file = open_for_reading(path)
        .map_err(|error| validate::file_error("path", error, Platform::NATIVE))?;
    let metadata = file.metadata()?;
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
    if metadata.len() > max_bytes {
        return Err(too_large_file(max_bytes));
    }
    // The capacity is at most `max_bytes`, which the caller chose.
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(too_large_file(max_bytes));
    }
    Ok(bytes)
}

/// Opens a file for reading without blocking on it: on Linux with `O_NONBLOCK`, so a FIFO opens
/// at once instead of waiting for a writer, and `O_NOCTTY`, so a terminal never becomes GTT's.
/// The caller must still check that the handle is a regular file (`fstat` through
/// [`File::metadata`](std::fs::File::metadata)) before it reads. Shared by every reader of a
/// path that came from outside: shortcuts, local icons and images, theme files.
#[cfg(unix)]
pub(crate) fn open_for_reading(
    path: impl AsRef<std::path::Path>,
) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
}

/// See the Linux version. Windows has no FIFOs to hang on through a file path.
#[cfg(not(unix))]
pub(crate) fn open_for_reading(
    path: impl AsRef<std::path::Path>,
) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

fn too_large(max_bytes: u64) -> CoreError {
    CoreError::invalid_field(
        SHORTCUT_FIELD,
        format!("The shortcut file is larger than {} KiB", max_bytes / 1024),
    )
}

fn too_large_file(max_bytes: u64) -> CoreError {
    CoreError::invalid_field(
        "path",
        format!("The shortcut file is larger than {} KiB", max_bytes / 1024),
    )
}

/// A structural error: the file does not follow its format. `what` is fixed text, never a value
/// from the file.
fn damaged(what: &str) -> CoreError {
    CoreError::invalid_field(
        SHORTCUT_FIELD,
        format!("The shortcut file is damaged: {what}"),
    )
}

/// A shortcut that parses but cannot become a launch config. `why` is fixed text.
fn unusable(why: &str) -> CoreError {
    CoreError::invalid_field(TARGET_FIELD, why.to_owned())
}

/// Decodes a text shortcut (`.url`, `.desktop`): UTF-8, with or without a BOM. A NUL anywhere is
/// refused: no text format has one, and readers disagree about where the text ends.
fn decode_utf8(bytes: &[u8]) -> CoreResult<&str> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let text = std::str::from_utf8(bytes)
        .map_err(|_| damaged("it is not UTF-8 text (a legacy code page is not supported)"))?;
    if text.contains('\0') {
        return Err(damaged("it contains a NUL character"));
    }
    Ok(text)
}

/// The little-endian UTF-16 code units in `bytes`; a last odd byte is ignored.
fn utf16_units(bytes: &[u8]) -> impl Iterator<Item = u16> + '_ {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
}

/// The lines of a text shortcut, with `\n` or `\r\n` endings.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
}

/// The file name in a path: after the last `/`, and on Windows also after the last `\`.
fn file_name(path: &str, platform: Platform) -> &str {
    match platform {
        Platform::Windows => path.rsplit(['/', '\\']).next().unwrap_or_default(),
        Platform::Unix => path.rsplit('/').next().unwrap_or_default(),
    }
}

/// What kind of wrapper a program is, by its file name. On Windows the name compares without
/// regard to case and without its `.exe`.
pub(crate) fn wrapper_kind(program: &str, platform: Platform) -> Option<WrapperKind> {
    const TABLE: &[(WrapperKind, &[&str])] = &[
        (WrapperKind::Env, &["env"]),
        (WrapperKind::Flatpak, &["flatpak"]),
        (
            WrapperKind::Opener,
            &[
                "xdg-open",
                "gio",
                "kde-open",
                "kde-open5",
                "kde-open6",
                "gnome-open",
                "exo-open",
                "explorer",
            ],
        ),
        (
            WrapperKind::Launcher,
            &[
                "steam",
                "lutris",
                "heroic",
                "legendary",
                "gogdl",
                "itch",
                "minigalaxy",
                "bottles",
                "bottles-cli",
                "epicgameslauncher",
                "galaxyclient",
                "upc",
                "ubisoftconnect",
                "origin",
                "eadesktop",
                "battle.net",
                "battle.net launcher",
                "playnite.desktopapp",
                "playnite.fullscreenapp",
            ],
        ),
        (
            WrapperKind::Wine,
            &[
                "wine",
                "wine64",
                "wine-stable",
                "wine-staging",
                "proton",
                "umu-run",
            ],
        ),
        (
            WrapperKind::Tool,
            &[
                "gamemoderun",
                "mangohud",
                "gamescope",
                "prime-run",
                "primusrun",
                "optirun",
                "strangle",
                "obs-gamecapture",
                "nice",
                "taskset",
                "firejail",
                "bwrap",
                "systemd-run",
                "dbus-launch",
                "sudo",
                "pkexec",
            ],
        ),
        (
            WrapperKind::Interpreter,
            &[
                "sh",
                "bash",
                "dash",
                "zsh",
                "fish",
                "ksh",
                "csh",
                "tcsh",
                "cmd",
                "powershell",
                "pwsh",
                "wscript",
                "cscript",
                "mshta",
                "rundll32",
                "conhost",
                "python",
                "python3",
                "perl",
                "java",
                "javaw",
                "mono",
                "dotnet",
                "node",
            ],
        ),
    ];
    let name = file_name(program, platform);
    let name = match platform {
        Platform::Windows => {
            let lower = name.to_ascii_lowercase();
            lower
                .strip_suffix(".exe")
                .map_or_else(|| lower.clone(), str::to_owned)
        }
        Platform::Unix => name.to_owned(),
    };
    TABLE
        .iter()
        .find(|(_, names)| names.contains(&name.as_str()))
        .map(|(kind, _)| *kind)
}

/// Whether a text starts like a URI: a scheme of at least two characters, then `:`. A Windows
/// drive (`C:\…`) has a one-letter scheme and is not one.
fn looks_like_uri(text: &str) -> bool {
    text.split_once(':')
        .is_some_and(|(scheme, _)| validate::is_valid_scheme(scheme))
}

/// Checks the parts of an executable target and builds it.
fn executable(
    platform: Platform,
    path: &str,
    arguments: Option<&str>,
    working_directory: Option<&str>,
    wrapper: Option<WrapperKind>,
) -> CoreResult<ShortcutTarget> {
    validate::executable_path(TARGET_FIELD, path, platform)?;
    let arguments = validate::arguments(arguments)?;
    let working_directory = match working_directory {
        Some(dir) if !dir.trim().is_empty() => {
            validate::absolute_path_on(
                WORKING_DIRECTORY_FIELD,
                dir,
                validate::MAX_TEXT_CHARS,
                platform,
            )?;
            Some(dir.to_owned())
        }
        _ => None,
    };
    Ok(ShortcutTarget::Executable {
        path: path.to_owned(),
        arguments,
        working_directory,
        wrapper,
    })
}

/// Checks a URI target and builds it.
fn uri_target(uri: &str) -> CoreResult<ShortcutTarget> {
    Ok(ShortcutTarget::Uri {
        uri: validate::uri(TARGET_FIELD, uri)?,
    })
}

/// An icon file hint. The icon is optional and is only read, never run, so a location that is
/// merely unusable (empty, relative, an unexpanded `%VAR%`, a web URL) gives no hint. A location
/// that looks hostile (control or bidi characters, a UNC or device path, which would make Windows
/// connect to a host when the asset pipeline reads it) refuses the whole shortcut.
fn icon_file(path: &str, index: i32, platform: Platform) -> CoreResult<Option<IconHint>> {
    if path.trim().is_empty() {
        return Ok(None);
    }
    validate::plain_text(ICON_FIELD, path)?;
    let mut chars = path.chars();
    if platform == Platform::Windows
        && chars.next().is_some_and(|c| matches!(c, '\\' | '/'))
        && chars.next().is_some_and(|c| matches!(c, '\\' | '/'))
    {
        return Err(CoreError::invalid_field(
            ICON_FIELD,
            "Network (UNC) and device paths are not allowed for the icon",
        ));
    }
    Ok(
        validate::absolute_path_on(ICON_FIELD, path, validate::MAX_TEXT_CHARS, platform)
            .ok()
            .map(|()| IconHint::File {
                path: path.to_owned(),
                index,
            }),
    )
}
