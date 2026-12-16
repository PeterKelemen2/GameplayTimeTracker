//! Windows Internet Shortcut (`.url`) files: an INI file with an `[InternetShortcut]` section
//! that holds `URL=`, `IconFile=` and `IconIndex=`.
//!
//! Read as Windows reads INI files: section and key names compare without regard to case, values
//! are trimmed and lose one pair of surrounding double quotes, `;` starts a comment, and lines
//! without `=` are skipped. Stricter than Windows: the file must be UTF-8 (with or without a BOM)
//! or UTF-16LE with a BOM, a second `[InternetShortcut]` section or a repeated key is refused
//! (Windows silently takes the first, other readers the last), and the `[InternetShortcut.W]`
//! section (UTF-7) is ignored.
//!
//! A `file:` URL to an `.exe` on a local drive becomes an executable target. Any other `file:`
//! URL is refused, and every other URL stays a URI for the launcher's allowlist to judge.

use super::{
    Shortcut, ShortcutTarget, damaged, decode_utf8, executable, icon_file, lines, looks_like_uri,
    unusable, uri_target, utf16_units, wrapper_kind,
};
use crate::error::{CoreError, CoreResult};
use crate::games::validate::{self, Platform};

pub(super) fn parse(bytes: &[u8]) -> CoreResult<Shortcut> {
    let text = decode(bytes)?;
    let fields = read_section(&text)?;
    let url = fields
        .url
        .filter(|url| !url.is_empty())
        .ok_or_else(|| damaged("it has no URL"))?;
    let target = if url
        .split_once(':')
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("file"))
    {
        file_target(url)?
    } else {
        uri_target(url)?
    };
    let index = match fields.icon_index {
        Some(index) if !index.is_empty() => index
            .parse::<i32>()
            .map_err(|_| damaged("IconIndex is not a number"))?,
        _ => 0,
    };
    let icon = match fields.icon_file {
        // A web icon is never fetched.
        Some(file) if looks_like_uri(file) => None,
        Some(file) => icon_file(file, index, Platform::Windows)?,
        None => None,
    };
    Ok(Shortcut {
        target,
        icon,
        name: None,
    })
}

/// UTF-16LE with a BOM (as some tools write), else UTF-8.
fn decode(bytes: &[u8]) -> CoreResult<String> {
    if let Some(rest) = bytes.strip_prefix(b"\xFF\xFE") {
        if rest.len() % 2 != 0 {
            return Err(damaged("it is not valid UTF-16 text"));
        }
        let units = utf16_units(rest);
        let text = char::decode_utf16(units)
            .collect::<Result<String, _>>()
            .map_err(|_| damaged("it is not valid UTF-16 text"))?;
        if text.contains('\0') {
            return Err(damaged("it contains a NUL character"));
        }
        return Ok(text);
    }
    decode_utf8(bytes).map(str::to_owned)
}

#[derive(Default)]
struct Fields<'a> {
    url: Option<&'a str>,
    icon_file: Option<&'a str>,
    icon_index: Option<&'a str>,
}

fn read_section(text: &str) -> CoreResult<Fields<'_>> {
    let mut fields = Fields::default();
    let mut in_section = false;
    let mut seen_section = false;
    for line in lines(text) {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_section = name.trim().eq_ignore_ascii_case("InternetShortcut");
            if in_section && std::mem::replace(&mut seen_section, true) {
                return Err(damaged("the [InternetShortcut] section appears twice"));
            }
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let slot = if key.eq_ignore_ascii_case("URL") {
            &mut fields.url
        } else if key.eq_ignore_ascii_case("IconFile") {
            &mut fields.icon_file
        } else if key.eq_ignore_ascii_case("IconIndex") {
            &mut fields.icon_index
        } else {
            continue;
        };
        if slot.is_some() {
            return Err(damaged(
                "a key appears twice in the [InternetShortcut] section",
            ));
        }
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        *slot = Some(value);
    }
    if !seen_section {
        return Err(damaged("it has no [InternetShortcut] section"));
    }
    Ok(fields)
}

/// A `file:` URL to an `.exe` on a local drive: `file:///C:/Games/game.exe`,
/// `file://localhost/C:/…`, `file:/C:/…`, `file:C:/…`, or the old `C|` form. A host other than
/// `localhost` is a network share, which is refused like a UNC path.
fn file_target(url: &str) -> CoreResult<ShortcutTarget> {
    let rest = &url["file:".len()..];
    if rest.contains(['?', '#']) {
        return Err(unusable(
            "A file: URL with a query or fragment is not supported",
        ));
    }
    let path = match rest.strip_prefix("//") {
        Some(after) => {
            let (host, path) = after.split_once('/').unwrap_or((after, ""));
            if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
                return Err(CoreError::invalid_field(
                    "target",
                    "The shortcut points to a network location, which is not supported",
                ));
            }
            path
        }
        None => rest.strip_prefix('/').unwrap_or(rest),
    };
    let mut path = percent_decode(path)?;
    // `C|/…` is an old spelling of `C:/…`.
    if path.as_bytes().get(1) == Some(&b'|') && path.as_bytes()[0].is_ascii_alphabetic() {
        path.replace_range(1..2, ":");
    }
    let path = path.replace('/', "\\");
    validate::absolute_path_on("target", &path, validate::MAX_TEXT_CHARS, Platform::Windows)?;
    if !validate::has_exe_extension(&path) {
        return Err(unusable(
            "The shortcut points to a local file that is not a program (.exe)",
        ));
    }
    let wrapper = wrapper_kind(&path, Platform::Windows);
    executable(Platform::Windows, &path, None, None, wrapper)
}

/// Decodes `%XY` escapes. The result must be UTF-8; control characters it may hold (`%00`) are
/// refused by the path check that follows.
fn percent_decode(text: &str) -> CoreResult<String> {
    let bad = || CoreError::invalid_field("target", "The file: URL has an invalid % escape");
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3).ok_or_else(bad)?;
            // `from_str_radix` alone would also take a sign (`%+1`).
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return Err(bad());
            }
            let hex = std::str::from_utf8(hex).map_err(|_| bad())?;
            out.push(u8::from_str_radix(hex, 16).map_err(|_| bad())?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out)
        .map_err(|_| CoreError::invalid_field("target", "The file: URL is not valid UTF-8"))
}
