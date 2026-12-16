//! Icons from the local system: an executable's resources, an image file, or an icon theme name
//! (desktop.md § Assets, ADR 0019 § Icons, ADR 0020).
//!
//! Every path here comes from the database or a shortcut, so it is untrusted. It is checked as
//! text first, like a typed launch target ([ADR 0014]): absolute, no UNC or device path on
//! Windows, no control or invisible characters. Only then does the core open it:
//!
//! - The path must name a regular file before it is opened, so a device node is never opened (an
//!   open alone can have effects on one). On Linux the file is then opened without blocking, and
//!   the opened handle must be a regular file too, so a FIFO cannot hang the reader and a file
//!   swapped after the first check is still refused.
//! - A PE file is read in parts ([`pe`](super::pe)); an image file is read whole, at most
//!   [`MAX_IMAGE_FILE_BYTES`]; any other file (a native ELF program, a script, an SVG) has no icon
//!   the core can use.
//!
//! An icon theme name (`Icon=steam_icon_570` in a `.desktop` file) is looked up in the `hicolor`
//! theme only, in PNG sizes from large to small, in a bounded list of folders: `$XDG_DATA_HOME`
//! and at most [`MAX_DATA_DIRS`] entries of `$XDG_DATA_DIRS`, then `/usr/share/pixmaps`. SVG icons
//! are skipped: the core has no rasteriser and does not add one for this.
//!
//! Everything here blocks. Call it from `spawn_blocking`.
//!
//! [ADR 0014]: ../../../docs/decisions/0014-file-paths-from-native-pickers.md

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use image::RgbaImage;
use serde::{Deserialize, Serialize};

use super::decode::{self, Format};
use super::pe;
use crate::error::{CoreError, CoreResult};
use crate::games::validate;
use crate::shortcuts::{IconHint, open_for_reading};

/// The largest image file read: the same cap as an SGDB download.
pub(crate) const MAX_IMAGE_FILE_BYTES: u64 = 20 * 1024 * 1024;

/// The longest icon theme name kept (the same cap as the `.desktop` parser).
const MAX_THEME_NAME_CHARS: usize = 255;

/// The most `$XDG_DATA_DIRS` entries searched.
const MAX_DATA_DIRS: usize = 16;

/// The `hicolor` sizes searched, largest first.
const HICOLOR_SIZES: &[&str] = &[
    "512x512", "256x256", "192x192", "128x128", "96x96", "64x64", "48x48", "32x32",
];

/// Where a game's icon can come from locally: the icon hint of the shortcut the game was added
/// from (ADR 0019), as stored in `game.icon_source` (ADR 0020). JSON in the database:
/// `{"file":{"path":"…","index":0}}` or `{"theme":{"name":"…"}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum IconSource {
    File { path: String, index: i32 },
    Theme { name: String },
}

impl IconSource {
    /// Checks a hint as text, like a typed launch target, and makes it a source.
    ///
    /// # Errors
    ///
    /// `validation.invalid` (field `icon`) for a path that is not absolute, is a UNC or device
    /// path on Windows, or has hidden characters, and for a theme name that is empty, too long,
    /// has a `/` or a hidden character, or is `.` or `..`.
    pub(crate) fn from_hint(hint: &IconHint) -> CoreResult<Self> {
        let source = match hint {
            IconHint::File { path, index } => Self::File {
                path: path.clone(),
                index: *index,
            },
            IconHint::Theme { name } => Self::Theme { name: name.clone() },
        };
        source.check()?;
        Ok(source)
    }

    /// The source in `game.icon_source`, or `None` for a value that does not parse or fails the
    /// checks (logged; the game then has no stored hint).
    pub(crate) fn from_stored(text: &str) -> Option<Self> {
        let source: Self = serde_json::from_str(text).ok()?;
        match source.check() {
            Ok(()) => Some(source),
            Err(_) => {
                tracing::warn!("ignoring a stored icon source that fails the checks");
                None
            }
        }
    }

    /// The JSON for `game.icon_source`.
    pub(crate) fn to_stored(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    fn check(&self) -> CoreResult<()> {
        match self {
            Self::File { path, .. } => validate::absolute_path("icon", path),
            Self::Theme { name } => {
                validate::plain_text("icon", name)?;
                if name.trim().is_empty()
                    || name.chars().count() > MAX_THEME_NAME_CHARS
                    || name.contains(['/', '\\'])
                    || name == "."
                    || name == ".."
                {
                    return Err(CoreError::invalid_field(
                        "icon",
                        "The icon name is not a valid icon theme name",
                    ));
                }
                Ok(())
            }
        }
    }
}

fn no_icon(reason: &'static str) -> CoreError {
    CoreError::NoImage { reason }
}

/// The first icon that one of `sources` gives, in order. An error of a source is logged and the
/// next is tried; if none gives one, the error of the first source is returned.
///
/// # Errors
///
/// `assets.no_image` if there is no source; otherwise the first source's error.
pub(crate) fn first_icon(sources: &[IconSource]) -> CoreResult<RgbaImage> {
    let mut first_error = None;
    for source in sources {
        match icon_from(source) {
            Ok(image) => return Ok(image),
            Err(error) => {
                tracing::debug!(code = %error.code(), "a local icon source gave no icon");
                first_error.get_or_insert(error);
            }
        }
    }
    Err(first_error.unwrap_or_else(|| no_icon("The game has no program file or icon to read")))
}

fn icon_from(source: &IconSource) -> CoreResult<RgbaImage> {
    source.check()?;
    match source {
        IconSource::File { path, index } => icon_from_file(path, *index),
        IconSource::Theme { .. } if cfg!(windows) => {
            Err(no_icon("Icon theme names are used on Linux only"))
        }
        IconSource::Theme { name } => {
            let path = find_theme_icon(name, &icon_dirs()).ok_or_else(|| {
                no_icon("No PNG icon with this name is installed in the icon theme")
            })?;
            let path = path
                .to_str()
                .ok_or_else(|| no_icon("The icon file has a path that is not valid Unicode"))?;
            icon_from_file(path, 0)
        }
    }
}

/// The icon of a file: a PE file's icon resource at `index`, or the image in an image file.
///
/// # Errors
///
/// - `validation.invalid` (field `icon`) for a path that fails the text checks, or a file that
///   does not exist or cannot be opened
/// - `assets.no_image` for a file with no usable icon (a native ELF program, an SVG, a PE file
///   without icons)
/// - `assets.invalid_image` for a damaged image or one that breaks the limits
pub(crate) fn icon_from_file(path: &str, index: i32) -> CoreResult<RgbaImage> {
    validate::absolute_path("icon", path)?;
    let (mut file, len) = open_regular("icon", path)?;
    let mut head = [0_u8; 16];
    let read = read_up_to(&mut file, &mut head)?;
    let head = &head[..read];
    if pe::is_pe(head) {
        return pe::extract_icon(&mut file, index);
    }
    if Format::sniff(head).is_none() {
        return Err(no_icon(
            "The file is not a Windows program or a PNG, JPEG, WebP or ICO image",
        ));
    }
    if len > MAX_IMAGE_FILE_BYTES {
        return Err(CoreError::ImageRejected {
            reason: "the file is larger than 20 MiB",
        });
    }
    file.seek(SeekFrom::Start(0))?;
    let bytes = read_capped(file, MAX_IMAGE_FILE_BYTES)?;
    decode::decode(&bytes, Format::ALL)
}

/// Reads an image file the user picked, at most [`MAX_IMAGE_FILE_BYTES`].
///
/// # Errors
///
/// `validation.invalid` (field `path`) for a path that fails the text checks or cannot be opened,
/// `assets.invalid_image` for a file over the cap.
pub(crate) fn read_image_file(path: &str) -> CoreResult<Vec<u8>> {
    validate::absolute_path("path", path)?;
    let (file, len) = open_regular("path", path)?;
    if len > MAX_IMAGE_FILE_BYTES {
        return Err(CoreError::ImageRejected {
            reason: "the file is larger than 20 MiB",
        });
    }
    read_capped(file, MAX_IMAGE_FILE_BYTES)
}

/// Reads to the end, and fails if there is more than `cap` bytes (the file grew).
fn read_capped(file: File, cap: u64) -> CoreResult<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(cap + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > cap {
        return Err(CoreError::ImageRejected {
            reason: "the file is larger than 20 MiB",
        });
    }
    Ok(bytes)
}

/// Fills as much of `buf` as the file has.
fn read_up_to(file: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

/// Opens a regular file for reading and returns it with its length. The path is checked with
/// `stat` first, so a device node, a FIFO or a folder is never opened; the opened handle is
/// checked again with `fstat`, in case the path changed in between.
fn open_regular(field: &str, path: &str) -> CoreResult<(File, u64)> {
    let not_regular = || CoreError::invalid_field(field, "The path is not a regular file");
    let before = std::fs::metadata(path)
        .map_err(|error| validate::file_error(field, error, validate::Platform::NATIVE))?;
    if !before.is_file() {
        return Err(not_regular());
    }
    let file = open_for_reading(path)
        .map_err(|error| validate::file_error(field, error, validate::Platform::NATIVE))?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(not_regular());
    }
    Ok((file, metadata.len()))
}

/// The folders searched for icon themes, in order: `$XDG_DATA_HOME/icons` (default
/// `~/.local/share/icons`), `<dir>/icons` for each of the first entries of `$XDG_DATA_DIRS`
/// (default `/usr/local/share:/usr/share`). Relative entries are skipped, as the spec says. Empty
/// on Windows, which has no icon themes.
fn icon_dirs() -> Vec<PathBuf> {
    if cfg!(windows) {
        return Vec::new();
    }
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(".local/share")));
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    theme_dirs(data_home, &data_dirs)
}

/// [`icon_dirs`] from given values, for tests.
pub(crate) fn theme_dirs(data_home: Option<PathBuf>, data_dirs: &str) -> Vec<PathBuf> {
    data_home
        .into_iter()
        .chain(
            data_dirs
                .split(':')
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .take(MAX_DATA_DIRS),
        )
        .map(|dir| dir.join("icons"))
        .collect()
}

/// The first existing PNG for the theme icon `name`: `<dir>/hicolor/<size>/apps/<name>.png` for
/// each folder and size (largest first), then `/usr/share/pixmaps/<name>.png`. A name that ends in
/// `.png` is used without it, as some `.desktop` files write it.
pub(crate) fn find_theme_icon(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let name = name.strip_suffix(".png").unwrap_or(name);
    if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
        return None;
    }
    let file = format!("{name}.png");
    dirs.iter()
        .flat_map(|dir| {
            HICOLOR_SIZES
                .iter()
                .map(move |size| dir.join("hicolor").join(size).join("apps"))
        })
        .chain(std::iter::once(
            Path::new("/usr/share/pixmaps").to_path_buf(),
        ))
        .map(|dir| dir.join(&file))
        .find(|path| path.is_file())
}
