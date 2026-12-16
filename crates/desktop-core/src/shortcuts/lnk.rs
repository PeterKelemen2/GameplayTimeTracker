//! Windows Shell Link (`.lnk`) files, per [MS-SHLLINK].
//!
//! Hand-written rather than a crate: the parser needs five structures of the format (the header,
//! the skipped ID list, `LinkInfo`, `StringData`, and two `ExtraData` blocks), and a hand-written
//! reader over a byte slice can show on one page that every read is bounds-checked, never
//! panics and never allocates more than the input. The maintained crates either parse much more
//! of the format than needed (every shell item of the ID list) or read from a `File` themselves.
//!
//! Every offset and length from the file goes through [`Reader`], which returns `None` past the
//! end; all arithmetic is checked. Each string is at most as long as the input, and the input is at
//! most [`MAX_LNK_BYTES`](super::MAX_LNK_BYTES). The `ExtraData` loop advances by at least 8 bytes
//! per block, so it ends.
//!
//! The target is, in order of preference:
//!
//! 1. the `EnvironmentVariableDataBlock` target, when the `HasExpString` flag is set (Unicode
//!    variant first), with `%VAR%` expanded: this is what the Windows shell uses
//! 2. the `LinkInfo` local base path plus the common path suffix (Unicode variants first)
//!
//! The first one that is a valid absolute path wins. A target only in the ID list (a shell item
//! such as a Store app) or on a network share is refused.
//!
//! [MS-SHLLINK]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-shllink/

use super::{
    HONOURED_VARIABLES, IconHint, Shortcut, ShortcutEnv, ShortcutTarget, TARGET_FIELD, WrapperKind,
    damaged, executable, icon_file, looks_like_uri, unusable, uri_target, utf16_units,
    wrapper_kind,
};
use crate::error::{CoreError, CoreResult};
use crate::games::validate::{self, Platform};

const HEADER_SIZE: usize = 0x4C;
/// `00021401-0000-0000-C000-000000000046`, as stored (the first three fields little-endian).
const LINK_CLSID: [u8; 16] = [
    0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];

const HAS_LINK_TARGET_ID_LIST: u32 = 1 << 0;
const HAS_LINK_INFO: u32 = 1 << 1;
const HAS_NAME: u32 = 1 << 2;
const HAS_RELATIVE_PATH: u32 = 1 << 3;
const HAS_WORKING_DIR: u32 = 1 << 4;
const HAS_ARGUMENTS: u32 = 1 << 5;
const HAS_ICON_LOCATION: u32 = 1 << 6;
const IS_UNICODE: u32 = 1 << 7;
const FORCE_NO_LINK_INFO: u32 = 1 << 8;
const HAS_EXP_STRING: u32 = 1 << 9;
const HAS_EXP_ICON: u32 = 1 << 14;

const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

const LINK_INFO_MIN_HEADER: u32 = 0x1C;
/// A `LinkInfo` header this size or larger has the Unicode offsets.
const LINK_INFO_UNICODE_HEADER: u32 = 0x24;
const VOLUME_ID_AND_LOCAL_BASE_PATH: u32 = 1 << 0;
const COMMON_NETWORK_RELATIVE_LINK: u32 = 1 << 1;

const ENVIRONMENT_VARIABLE_BLOCK: u32 = 0xA000_0001;
const ICON_ENVIRONMENT_BLOCK: u32 = 0xA000_0007;
/// Both environment blocks: size, signature, 260 ANSI bytes, 520 UTF-16 bytes.
const ENVIRONMENT_BLOCK_SIZE: usize = 0x314;

/// Expanded text longer than this is refused, so that `%VAR%` with long values cannot blow up.
const MAX_EXPANDED_BYTES: usize = 4 * validate::MAX_TEXT_CHARS;

/// Bounds-checked little-endian reads from a byte slice.
#[derive(Clone, Copy)]
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(self, offset: usize, len: usize) -> Option<&'a [u8]> {
        self.0.get(offset..offset.checked_add(len)?)
    }

    fn u16(self, offset: usize) -> Option<u16> {
        self.bytes(offset, 2)?
            .try_into()
            .ok()
            .map(u16::from_le_bytes)
    }

    fn u32(self, offset: usize) -> Option<u32> {
        self.bytes(offset, 4)?
            .try_into()
            .ok()
            .map(u32::from_le_bytes)
    }

    fn i32(self, offset: usize) -> Option<i32> {
        self.bytes(offset, 4)?
            .try_into()
            .ok()
            .map(i32::from_le_bytes)
    }

    /// The bytes from `offset` up to the first NUL byte, without it. `None` if there is no NUL.
    fn ansi_z(self, offset: usize) -> Option<&'a [u8]> {
        let rest = self.0.get(offset..)?;
        let end = rest.iter().position(|&b| b == 0)?;
        rest.get(..end)
    }

    /// The UTF-16 code units from `offset` up to the first NUL unit, without it. `None` if there
    /// is no NUL unit.
    fn utf16_z(self, offset: usize) -> Option<Vec<u16>> {
        let rest = self.0.get(offset..)?;
        let mut units = Vec::new();
        for unit in utf16_units(rest) {
            if unit == 0 {
                return Some(units);
            }
            units.push(unit);
        }
        None
    }
}

fn truncated() -> CoreError {
    damaged("a length or offset points past the end of the file")
}

/// Text from a code page. Only ASCII is decoded: the code page of the PC that wrote the file is
/// unknown, so any other byte has no reliable meaning. `None` for such text.
fn ansi(bytes: &[u8]) -> Option<String> {
    bytes
        .is_ascii()
        .then(|| String::from_utf8_lossy(bytes).into_owned())
}

fn utf16(units: &[u16]) -> CoreResult<String> {
    char::decode_utf16(units.iter().copied())
        .collect::<Result<String, _>>()
        .map_err(|_| damaged("a text is not valid UTF-16"))
}

/// A string that may be missing for a reason the user should hear about.
#[derive(Debug, Default)]
enum Text {
    #[default]
    Absent,
    /// Present in a legacy code page that cannot be decoded.
    CodePage,
    Present(String),
}

impl Text {
    fn from_ansi(bytes: &[u8]) -> Self {
        ansi(bytes).map_or(Self::CodePage, Self::Present)
    }

    fn present(self) -> Option<String> {
        match self {
            Self::Present(text) => Some(text),
            _ => None,
        }
    }
}

/// The fields of a `.lnk` file that the parser uses, before they are checked.
#[derive(Debug, Default)]
struct RawLink {
    flags: u32,
    attributes: u32,
    icon_index: i32,
    has_id_list: bool,
    local_path: Text,
    network_only: bool,
    working_dir: Option<String>,
    arguments: Option<String>,
    icon_location: Option<String>,
    env_target: Text,
    icon_env_target: Text,
}

pub(super) fn parse(data: &[u8], env: &dyn ShortcutEnv) -> CoreResult<Shortcut> {
    let raw = parse_raw(data)?;
    resolve(raw, env)
}

fn parse_raw(data: &[u8]) -> CoreResult<RawLink> {
    let r = Reader(data);
    if data.len() < HEADER_SIZE {
        return Err(damaged("it is shorter than a shortcut header"));
    }
    if r.u32(0) != Some(HEADER_SIZE as u32) || r.bytes(4, 16) != Some(&LINK_CLSID[..]) {
        return Err(damaged("it is not a Windows shortcut (.lnk) file"));
    }
    let mut link = RawLink {
        flags: r.u32(20).ok_or_else(truncated)?,
        attributes: r.u32(24).ok_or_else(truncated)?,
        icon_index: r.i32(56).ok_or_else(truncated)?,
        ..RawLink::default()
    };
    let flags = link.flags;
    let mut cursor = HEADER_SIZE;

    if flags & HAS_LINK_TARGET_ID_LIST != 0 {
        let size = r.u16(cursor).ok_or_else(truncated)?;
        cursor = cursor
            .checked_add(2 + usize::from(size))
            .filter(|&end| end <= data.len())
            .ok_or_else(truncated)?;
        link.has_id_list = true;
    }

    if flags & HAS_LINK_INFO != 0 {
        let size = r.u32(cursor).ok_or_else(truncated)?;
        let size = usize::try_from(size).map_err(|_| truncated())?;
        let info = r.bytes(cursor, size).ok_or_else(truncated)?;
        cursor += size;
        if flags & FORCE_NO_LINK_INFO == 0 {
            parse_link_info(Reader(info), &mut link)?;
        }
    }

    // StringData, in this order. Each is a count of characters, then the characters.
    let unicode = flags & IS_UNICODE != 0;
    for flag in [
        HAS_NAME,
        HAS_RELATIVE_PATH,
        HAS_WORKING_DIR,
        HAS_ARGUMENTS,
        HAS_ICON_LOCATION,
    ] {
        if flags & flag == 0 {
            continue;
        }
        let count = usize::from(r.u16(cursor).ok_or_else(truncated)?);
        let len = if unicode { count * 2 } else { count };
        let bytes = r.bytes(cursor + 2, len).ok_or_else(truncated)?;
        cursor += 2 + len;
        // The name and the relative path are not used, so they are not decoded.
        let slot = match flag {
            HAS_WORKING_DIR => &mut link.working_dir,
            HAS_ARGUMENTS => &mut link.arguments,
            HAS_ICON_LOCATION => &mut link.icon_location,
            _ => continue,
        };
        *slot = Some(if unicode {
            let units: Vec<u16> = utf16_units(bytes).collect();
            utf16(&units)?
        } else {
            ansi(bytes).ok_or_else(|| {
                damaged("it stores text in a legacy code page, which cannot be read")
            })?
        });
    }

    parse_extra_data(r, cursor, &mut link)?;
    Ok(link)
}

/// Reads the local path from a `LinkInfo` structure (`info` holds exactly `LinkInfoSize` bytes).
fn parse_link_info(info: Reader<'_>, link: &mut RawLink) -> CoreResult<()> {
    let size = info.0.len();
    let header_size = info.u32(4).ok_or_else(truncated)?;
    if !(header_size == LINK_INFO_MIN_HEADER || header_size >= LINK_INFO_UNICODE_HEADER)
        || header_size as usize > size
    {
        return Err(damaged("the link information has an invalid header size"));
    }
    let header_size = header_size as usize;
    let info_flags = info.u32(8).ok_or_else(truncated)?;
    // An offset must point after the header, inside the structure: an offset into the header
    // would read the header's own numbers as text.
    let offset_at = |field: usize| -> CoreResult<Option<usize>> {
        let offset = info.u32(field).ok_or_else(truncated)? as usize;
        if offset == 0 {
            return Ok(None);
        }
        if offset < header_size || offset >= size {
            return Err(damaged("the link information has an offset outside it"));
        }
        Ok(Some(offset))
    };
    let unterminated = || damaged("a text in the link information has no end");

    if info_flags & VOLUME_ID_AND_LOCAL_BASE_PATH != 0 {
        // Every offset is checked, also those of the variants that are not used.
        let unicode_offsets = header_size >= LINK_INFO_UNICODE_HEADER as usize;
        offset_at(0x0C)?.ok_or_else(|| damaged("the link information has no volume"))?;
        let base =
            offset_at(0x10)?.ok_or_else(|| damaged("the link information has no local path"))?;
        let suffix = offset_at(0x18)?;
        let base_unicode = if unicode_offsets {
            offset_at(0x1C)?
        } else {
            None
        };
        let suffix_unicode = if unicode_offsets {
            offset_at(0x20)?
        } else {
            None
        };
        let base = info.ansi_z(base).ok_or_else(unterminated)?;
        let suffix = match suffix {
            Some(suffix) => info.ansi_z(suffix).ok_or_else(unterminated)?,
            None => &[],
        };
        let path = if let Some(base_unicode) = base_unicode {
            let mut path = utf16(&info.utf16_z(base_unicode).ok_or_else(unterminated)?)?;
            if let Some(suffix) = suffix_unicode {
                path.push_str(&utf16(&info.utf16_z(suffix).ok_or_else(unterminated)?)?);
            }
            Text::Present(path)
        } else {
            match (ansi(base), ansi(suffix)) {
                (Some(base), Some(suffix)) => Text::Present(base + &suffix),
                _ => Text::CodePage,
            }
        };
        link.local_path = path;
    } else if info_flags & COMMON_NETWORK_RELATIVE_LINK != 0 {
        link.network_only = true;
    }
    Ok(())
}

/// Walks the `ExtraData` blocks from `cursor` and keeps the two environment blocks.
fn parse_extra_data(r: Reader<'_>, mut cursor: usize, link: &mut RawLink) -> CoreResult<()> {
    let mut seen_env = false;
    let mut seen_icon_env = false;
    // Some writers leave out the terminal block: the end of the file also ends the list.
    while let Some(size) = r.u32(cursor) {
        let size = size as usize;
        if size < 4 {
            break; // TerminalBlock
        }
        if size < 8 {
            return Err(damaged("an extra data block is too small"));
        }
        let block = Reader(r.bytes(cursor, size).ok_or_else(truncated)?);
        let signature = block.u32(4).ok_or_else(truncated)?;
        let (slot, seen) = match signature {
            ENVIRONMENT_VARIABLE_BLOCK => (&mut link.env_target, &mut seen_env),
            ICON_ENVIRONMENT_BLOCK => (&mut link.icon_env_target, &mut seen_icon_env),
            _ => {
                cursor += size;
                continue;
            }
        };
        if size != ENVIRONMENT_BLOCK_SIZE {
            return Err(damaged("an environment block has the wrong size"));
        }
        if std::mem::replace(seen, true) {
            return Err(damaged("an environment block appears twice"));
        }
        *slot = environment_block_target(block)?;
        cursor += size;
    }
    Ok(())
}

/// The target of an environment block: the Unicode text if it is not empty, else the ANSI text.
/// Both fields are fixed-size and may fill it without a NUL.
fn environment_block_target(block: Reader<'_>) -> CoreResult<Text> {
    let unicode = block.bytes(268, 520).ok_or_else(truncated)?;
    let units: Vec<u16> = utf16_units(unicode).take_while(|&unit| unit != 0).collect();
    if !units.is_empty() {
        return Ok(Text::Present(utf16(&units)?));
    }
    let ansi_bytes = block.bytes(8, 260).ok_or_else(truncated)?;
    let end = ansi_bytes
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(ansi_bytes.len());
    let ansi_bytes = &ansi_bytes[..end];
    Ok(if ansi_bytes.is_empty() {
        Text::Absent
    } else {
        Text::from_ansi(ansi_bytes)
    })
}

/// Expands `%NAME%` for the names in [`HONOURED_VARIABLES`], in one pass: a value is never
/// expanded again, so `%A%` whose value is `%A%` cannot loop. An unknown name stays as written,
/// and the search goes on from its closing `%`, as `ExpandEnvironmentStrings` does.
pub(super) fn expand(text: &str, env: &dyn ShortcutEnv) -> CoreResult<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push('%');
            out.push_str(after);
            rest = "";
            break;
        };
        let name = &after[..end];
        let value = HONOURED_VARIABLES
            .iter()
            .find(|known| known.eq_ignore_ascii_case(name))
            .and_then(|known| env.var(known));
        if let Some(value) = value {
            out.push_str(&value);
            rest = &after[end + 1..];
        } else {
            out.push('%');
            out.push_str(name);
            rest = &after[end..];
        }
        if out.len() > MAX_EXPANDED_BYTES {
            return Err(CoreError::invalid_field(
                TARGET_FIELD,
                "The shortcut's environment variables expand to a text that is too long",
            ));
        }
    }
    out.push_str(rest);
    Ok(out)
}

fn resolve(link: RawLink, env: &dyn ShortcutEnv) -> CoreResult<Shortcut> {
    let platform = Platform::Windows;
    let use_env = link.flags & HAS_EXP_STRING != 0;
    let code_page = (use_env && matches!(link.env_target, Text::CodePage))
        || matches!(link.local_path, Text::CodePage);
    let mut candidates = Vec::new();
    if use_env && let Some(target) = link.env_target.present() {
        candidates.push(expand(&target, env)?);
    }
    if let Some(path) = link.local_path.present() {
        candidates.push(path);
    }
    if candidates.is_empty() {
        return Err(unusable(if code_page {
            "The shortcut stores its target in a legacy code page, which cannot be read. Pick the \
             program itself instead"
        } else if link.network_only {
            "The shortcut points to a network location, which is not supported. Map the share to \
             a drive letter, or pick the program itself"
        } else if link.has_id_list {
            "The shortcut points to an item that has no file path (for example an app from the \
             Microsoft Store)"
        } else {
            "The shortcut has no target"
        }));
    }
    // The first candidate that is a valid path wins; if none is, the first one's error is shown.
    let first_error = match candidates.iter().position(|path| {
        validate::absolute_path_on(TARGET_FIELD, path, validate::MAX_TEXT_CHARS, platform).is_ok()
    }) {
        Some(index) => {
            candidates.swap(0, index);
            None
        }
        None => validate::absolute_path_on(
            TARGET_FIELD,
            &candidates[0],
            validate::MAX_TEXT_CHARS,
            platform,
        )
        .err(),
    };
    if let Some(error) = first_error {
        return Err(error);
    }
    let path = candidates.swap_remove(0);
    if link.attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return Err(unusable("The shortcut points to a folder, not a program"));
    }
    if !validate::has_exe_extension(&path) {
        return Err(unusable(
            "The shortcut points to a file that is not a program (.exe)",
        ));
    }

    let arguments = link
        .arguments
        .as_deref()
        .map(|a| expand(a, env))
        .transpose()?;
    let working_dir = link
        .working_dir
        .as_deref()
        .map(|d| expand(d, env))
        .transpose()?;
    let icon_location = if link.flags & HAS_EXP_ICON != 0
        && let Some(location) = link.icon_env_target.present()
    {
        Some(location)
    } else {
        link.icon_location
    };
    let icon = match icon_location {
        Some(location) => icon_file(&expand(&location, env)?, link.icon_index, platform)?,
        None => None,
    };

    let wrapper = wrapper_kind(&path, platform);
    let target = match (wrapper, hand_off_uri(arguments.as_deref())) {
        (Some(WrapperKind::Opener | WrapperKind::Launcher), Some(uri)) => uri_target(uri)?,
        _ => executable(
            platform,
            &path,
            arguments.as_deref(),
            working_dir.as_deref(),
            wrapper,
        )?,
    };
    // A shortcut without an icon shows its target's icon. A wrapper's icon (Steam's, Explorer's)
    // says nothing about the game, so it is no hint.
    let icon = icon.or_else(|| match &target {
        ShortcutTarget::Executable {
            path,
            wrapper: None,
            ..
        } => Some(IconHint::File {
            path: path.clone(),
            index: 0,
        }),
        _ => None,
    });
    Ok(Shortcut {
        target,
        icon,
        name: None,
    })
}

/// The URI in arguments that consist of one URI and nothing else (optionally in double quotes),
/// as in `explorer.exe steam://rungameid/570`.
fn hand_off_uri(arguments: Option<&str>) -> Option<&str> {
    let text = arguments?.trim();
    let text = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(text);
    (!text.is_empty()
        && !text.contains(|c: char| c.is_whitespace() || c == '"')
        && looks_like_uri(text))
    .then_some(text)
}
