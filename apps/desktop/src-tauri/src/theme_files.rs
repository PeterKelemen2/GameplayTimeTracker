//! The native pickers for importing and exporting a theme file ([ADR 0014]), and the file work
//! around them.
//!
//! As with the game picker ([`crate::picker`]), the page sets no option: no start folder, no file
//! name, no filter, and it never sees a path. It learns only whether a theme was imported or
//! exported. Both pickers share the one-picker-at-a-time guard of `picker.rs`, so a page that calls
//! them (or the game picker) in a loop gets a single dialog.
//!
//! The core does the reading and the checking of a theme: `Themes::import_file` and
//! `Themes::export_document`. This module only opens the dialogs, turns a theme name into a file
//! name, and writes the exported text without ever leaving a half-written file behind.
//!
//! [ADR 0014]: ../../../../docs/decisions/0014-file-paths-from-native-pickers.md

use std::io::Write;
use std::path::{Path, PathBuf};

use tauri::{WebviewWindow, Wry};
use tauri_plugin_dialog::{DialogExt, FilePath};

/// The ending of an exported theme file, and of the default name in the save dialog.
pub(crate) const FILE_EXTENSION: &str = ".gtt-theme.json";

/// The longest theme name part of a file name, in bytes. File systems allow 255 bytes (and NTFS
/// 255 UTF-16 units) for the whole name, which also holds [`FILE_EXTENSION`]. 200 keeps a wide
/// margin for both.
const MAX_STEM_BYTES: usize = 200;

/// What a theme without a usable name is called on disk.
const FALLBACK_STEM: &str = "theme";

/// Device names that Windows reserves in every folder, with or without an extension.
const WINDOWS_RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Lets the user pick a theme file to import, in a picker that is modal to `window`. It lists
/// `*.gtt-theme.json` files first and has a second filter for every `*.json` file.
///
/// Returns `None` when the user cancels, when a picker is already open, or when the picker
/// returned no local path. See [`crate::picker::pick_game_file`] for how the dialog runs without
/// blocking the async runtime or the event loop.
pub(crate) async fn pick_theme_to_import(window: &WebviewWindow<Wry>) -> Option<PathBuf> {
    let _guard = crate::picker::begin()?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_title("Import a theme")
        .set_parent(window)
        .add_filter("GTT theme", &["gtt-theme.json"])
        .add_filter("JSON file", &["json"])
        .pick_file(move |picked| {
            // The receiver is gone if the command was dropped: nothing to do.
            let _ = tx.send(picked);
        });
    local_path(rx.await.ok().flatten())
}

/// Lets the user choose where to save an exported theme, in a save dialog that is modal to
/// `window`. The file name offered comes from the theme's name ([`export_file_name`]).
///
/// Returns `None` when the user cancels, when a picker is already open, or when the picker
/// returned no local path.
pub(crate) async fn pick_theme_to_export(
    window: &WebviewWindow<Wry>,
    theme_name: &str,
) -> Option<PathBuf> {
    let _guard = crate::picker::begin()?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_title("Export the theme")
        .set_parent(window)
        .set_file_name(export_file_name(theme_name))
        .add_filter("GTT theme", &["gtt-theme.json"])
        .add_filter("JSON file", &["json"])
        .save_file(move |picked| {
            let _ = tx.send(picked);
        });
    local_path(rx.await.ok().flatten())
}

fn local_path(picked: Option<FilePath>) -> Option<PathBuf> {
    match picked?.into_path() {
        Ok(path) => Some(path),
        Err(error) => {
            tracing::warn!(%error, "the picker returned no local path");
            None
        }
    }
}

/// The default file name for exporting a theme: its name made safe for file systems, then
/// [`FILE_EXTENSION`].
///
/// The user can still change it in the dialog; this only makes sure the offer is a legal name on
/// Windows and Linux, and cannot be read as a folder or a hidden file:
///
/// - the characters that Windows forbids (`< > : " / \ | ? *`), control characters and invisible
///   format characters (bidi overrides, zero-width characters) become `_`
/// - leading dots and spaces, and trailing dots and spaces, are dropped
/// - a Windows device name (`CON`, `NUL`, `COM1` …) gets a `_` in front, because Windows reserves
///   it also with an extension
/// - the name is cut to [`MAX_STEM_BYTES`] bytes, on a character boundary
/// - a name that is empty after all this becomes `theme`
pub(crate) fn export_file_name(theme_name: &str) -> String {
    let replaced: String = theme_name
        .chars()
        .map(|c| {
            if is_forbidden(c) || c.is_control() || is_invisible(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = replaced.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let mut stem = String::new();
    for c in trimmed.chars() {
        if stem.len() + c.len_utf8() > MAX_STEM_BYTES {
            break;
        }
        stem.push(c);
    }
    // The cut can leave a trailing dot or space.
    let mut stem = stem
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
        .to_owned();
    if stem.is_empty() {
        stem = FALLBACK_STEM.to_owned();
    }
    if is_reserved(&stem) {
        stem.insert(0, '_');
    }
    stem.push_str(FILE_EXTENSION);
    stem
}

/// The characters that Windows does not allow in a file name. Linux allows all but `/`.
fn is_forbidden(c: char) -> bool {
    matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
}

/// Format characters (bidi controls, zero-width space, joiners, the byte-order mark) and line and
/// paragraph separators: they reorder or hide parts of a name. The core refuses most of them in a
/// theme name already; a file name gets the same care because it is shown in dialogs and shells.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
    )
}

/// Whether Windows reserves the name: the part before the first dot, without trailing spaces, is
/// a device name, in any case.
fn is_reserved(stem: &str) -> bool {
    let device = stem.split('.').next().unwrap_or(stem).trim_end();
    WINDOWS_RESERVED
        .iter()
        .any(|reserved| device.eq_ignore_ascii_case(reserved))
}

/// Writes `contents` to `path` so that a reader sees either the old file or the whole new one,
/// never a part: the text goes to a new file in the same folder, is flushed to disk, and then
/// replaces `path` with a rename. The rename replaces an existing file, also on Windows. If
/// anything fails, the temporary file is removed and `path` is untouched.
///
/// Blocking. The user chose `path` in a save dialog, which asked about replacing an existing file.
pub(crate) fn write_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let folder = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let (temporary, file) = create_temporary(folder)?;
    let result = fill(file, contents).and_then(|()| std::fs::rename(&temporary, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

/// Writes and flushes the temporary file, then closes it (Windows cannot rename or remove an open
/// file).
fn fill(mut file: std::fs::File, contents: &[u8]) -> std::io::Result<()> {
    file.write_all(contents)?;
    file.sync_all()
}

/// A new, empty file with a name nobody else uses, in `folder` (so that the rename stays on one
/// file system). `create_new` fails instead of opening a file that exists, so a planted file or
/// link of that name is never written through. On Unix the file is created `0600` (only the
/// user can read it), whatever the umask: an export holds the whole library, and the rename
/// keeps the mode. Theme exports get the same mode; the user can widen it.
fn create_temporary(folder: &Path) -> std::io::Result<(PathBuf, std::fs::File)> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let mut last = None;
    for attempt in 0..16_u32 {
        let name = format!(".gtt-export-{}-{nanos}-{attempt}.tmp", std::process::id());
        let candidate = folder.join(name);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        match options.open(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => last = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no temporary file name was free")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ordinary_name_gets_the_theme_extension() {
        assert_eq!(export_file_name("Dark"), "Dark.gtt-theme.json");
        assert_eq!(
            export_file_name("My night theme (v2)"),
            "My night theme (v2).gtt-theme.json"
        );
        assert_eq!(export_file_name("Cafe Creme"), "Cafe Creme.gtt-theme.json");
    }

    #[test]
    fn letters_of_other_scripts_stay() {
        assert_eq!(export_file_name("Téma 夜"), "Téma 夜.gtt-theme.json");
    }

    #[test]
    fn characters_that_a_file_system_refuses_become_underscores() {
        assert_eq!(
            export_file_name(r#"a<b>c:d"e/f\g|h?i*j"#),
            "a_b_c_d_e_f_g_h_i_j.gtt-theme.json"
        );
    }

    #[test]
    fn path_tricks_cannot_make_a_folder_or_a_parent() {
        for name in [
            "../../etc/passwd",
            "..\\..\\Windows\\win.ini",
            "/etc/x",
            "C:\\x",
        ] {
            let file = export_file_name(name);
            assert!(!file.contains('/') && !file.contains('\\'), "{file}");
            assert!(!file.contains(':'), "{file}");
            assert!(!file.starts_with('.'), "{file}");
            assert!(file.ends_with(FILE_EXTENSION), "{file}");
        }
        assert_eq!(
            export_file_name("../../etc/passwd"),
            "_.._etc_passwd.gtt-theme.json"
        );
    }

    #[test]
    fn control_and_invisible_characters_are_replaced() {
        assert_eq!(export_file_name("a\nb\tc\0d"), "a_b_c_d.gtt-theme.json");
        assert_eq!(export_file_name("a\u{202E}b"), "a_b.gtt-theme.json");
        assert_eq!(
            export_file_name("a\u{200B}b\u{FEFF}"),
            "a_b_.gtt-theme.json"
        );
        assert_eq!(export_file_name("a\u{2028}b"), "a_b.gtt-theme.json");
        assert_eq!(export_file_name("a\u{7F}b"), "a_b.gtt-theme.json");
    }

    #[test]
    fn leading_and_trailing_dots_and_spaces_are_dropped() {
        assert_eq!(export_file_name("  .hidden. "), "hidden.gtt-theme.json");
        assert_eq!(export_file_name("night..."), "night.gtt-theme.json");
        assert_eq!(export_file_name(" a b "), "a b.gtt-theme.json");
    }

    #[test]
    fn an_empty_name_becomes_theme() {
        for name in ["", " ", "...", " . . "] {
            assert_eq!(export_file_name(name), "theme.gtt-theme.json", "{name:?}");
        }
        // Invisible characters become `_`, which is a usable name.
        assert_eq!(export_file_name("\u{200B}\u{200B}"), "__.gtt-theme.json");
    }

    #[test]
    fn windows_device_names_are_not_used_as_they_are() {
        for name in [
            "CON", "con", "Nul", "AUX", "PRN", "COM1", "lpt9", "CON.txt", "con.x.y",
        ] {
            let file = export_file_name(name);
            assert!(file.starts_with('_'), "{name} -> {file}");
        }
        assert_eq!(export_file_name("CON"), "_CON.gtt-theme.json");
        // Not a device name: only the exact names are.
        assert_eq!(export_file_name("CONSOLE"), "CONSOLE.gtt-theme.json");
        assert_eq!(export_file_name("COM10"), "COM10.gtt-theme.json");
        assert_eq!(export_file_name("Dark CON"), "Dark CON.gtt-theme.json");
    }

    #[test]
    fn a_long_name_is_cut_on_a_character_boundary() {
        let long = "x".repeat(1000);
        let file = export_file_name(&long);
        assert_eq!(file.len(), MAX_STEM_BYTES + FILE_EXTENSION.len());

        // Each of these is 3 bytes: a cut at 200 bytes must not split one.
        let wide = "夜".repeat(300);
        let file = export_file_name(&wide);
        assert!(file.len() <= MAX_STEM_BYTES + FILE_EXTENSION.len());
        assert!(file.starts_with('夜') && file.ends_with(FILE_EXTENSION));
        assert_eq!(file.trim_end_matches(FILE_EXTENSION).chars().count(), 66);
    }

    #[test]
    fn a_cut_that_ends_on_a_dot_leaves_no_trailing_dot() {
        let name = format!("{}.{}", "x".repeat(199), "y".repeat(50));
        let file = export_file_name(&name);
        assert!(file.ends_with("x.gtt-theme.json"), "{file}");
        assert!(!file.contains("..") && !file.contains(". "), "{file}");
    }

    #[test]
    fn every_name_gives_a_name_with_no_forbidden_character() {
        let samples = [
            "Dark",
            "\u{1F319} night",
            "a\\b",
            "\u{202E}gnp.exe",
            "name.gtt-theme.json",
            "CON",
            "  ",
            "line\u{2029}break",
        ];
        for name in samples {
            let file = export_file_name(name);
            assert!(
                file.chars()
                    .all(|c| !is_forbidden(c) && !c.is_control() && !is_invisible(c)),
                "{name:?} -> {file:?}"
            );
            assert!(file.len() <= 255);
        }
    }

    #[test]
    fn write_atomic_creates_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gtt-theme.json");
        write_atomic(&path, b"{\"version\":1}\n").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"version\":1}\n");
    }

    #[test]
    fn write_atomic_replaces_an_existing_file_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gtt-theme.json");
        std::fs::write(&path, b"old and much longer text").unwrap();
        write_atomic(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["a.gtt-theme.json"]);
    }

    #[test]
    fn write_atomic_writes_non_ascii_text_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.json");
        let text = "{\"name\":\"Téma 夜\"}\n";
        write_atomic(&path, text.as_bytes()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn a_failed_write_keeps_the_old_file_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        // The destination is a folder: the rename must fail.
        let target = dir.path().join("taken");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("inside"), b"keep").unwrap();
        assert!(write_atomic(&target, b"new").is_err());
        assert_eq!(std::fs::read(target.join("inside")).unwrap(), b"keep");
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["taken"], "the temporary file must be removed");
    }

    #[test]
    fn write_atomic_fails_when_the_folder_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing").join("a.json");
        assert!(write_atomic(&path, b"x").is_err());
        assert!(!dir.path().join("missing").exists());
    }

    #[test]
    fn temporary_files_never_reuse_a_name_that_exists() {
        let dir = tempfile::tempdir().unwrap();
        let (first, _open) = create_temporary(dir.path()).unwrap();
        std::fs::write(&first, b"planted").unwrap();
        // Even if the clock gave the same name, `create_new` refuses to open an existing file.
        for _ in 0..20 {
            let (next, _file) = create_temporary(dir.path()).unwrap();
            assert_ne!(next, first);
        }
        assert_eq!(std::fs::read(&first).unwrap(), b"planted");
    }

    /// M3 security finding 1: `transfer_export_via_picker` writes the whole library (every
    /// session, launch path and argument) with `write_atomic`, whose temporary file got the
    /// process umask (`0644` under the usual `022`). The export was then readable by every local
    /// user wherever it lands (`~` is `0755` on many distributions, or a shared folder), unlike
    /// the database, its backups (`0600`, ADR 0026) and `secrets.json`. Replacing an existing
    /// private export also widened it, because the rename puts a new inode in its place.
    #[cfg(unix)]
    #[test]
    fn an_export_is_never_readable_by_other_users() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();

        let new = dir.path().join("gtt-export-2026-12-17.json");
        write_atomic(&new, b"{}").unwrap();
        let mode = std::fs::metadata(&new).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "a new export has mode {mode:o}");

        let private = dir.path().join("private.json");
        std::fs::write(&private, b"old").unwrap();
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o600)).unwrap();
        write_atomic(&private, b"{}").unwrap();
        let mode = std::fs::metadata(&private).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "a replaced 0600 export has mode {mode:o}");
    }
}
