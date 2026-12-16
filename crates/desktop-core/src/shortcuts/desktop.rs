//! freedesktop Desktop Entry (`.desktop`) files, per the [Desktop Entry Specification] 1.5.
//!
//! Only the `[Desktop Entry]` group is read. `Type=Application` becomes an executable or, for a
//! launcher hand-off, a URI; `Type=Link` becomes its `URL`. `Hidden` and `NoDisplay` are ignored:
//! the user picked this file on purpose.
//!
//! The file is stricter than most readers accept: UTF-8 (a BOM is skipped), no NUL, every
//! non-comment line inside a group is `Key=Value`, no entry before the first group, no group twice,
//! and no key twice in `[Desktop Entry]` (readers disagree about which of two values wins).
//!
//! **`Exec`** is read in three steps, as the spec says, and never by a shell:
//!
//! 1. The string escapes of the value: `\s`, `\n`, `\t`, `\r`, `\\`. Any other escape is refused,
//!    as GLib refuses it.
//! 2. The quoting rules: words split on spaces and tabs; inside double quotes, `\"`, `` \` ``,
//!    `\$` and `\\` are escapes. Outside quotes a backslash escapes the next character, as GLib
//!    and KDE read it (Wine writes `C:\\\\Program\\ Files` this way). The characters that a shell
//!    would treat as syntax (`'`, `` ` ``, `$`, `|`, `&`, `;`, `<`, `>`, `(`, `)`) are refused
//!    outside quotes, and an unescaped `` ` `` or `$` inside them: the spec requires them quoted or
//!    escaped, and readers that hand `Exec` to a shell would run what we would not.
//! 3. The field codes in each word are removed (`%f %F %u %U %i %c %k` and the deprecated `%d %D
//!    %n %N %v %m`). A word that was only field codes is dropped. `%%` is `%`; any other `%` is
//!    refused.
//!
//! A program without `/` is looked up in `PATH` through [`ShortcutEnv::find_program`].
//!
//! [Desktop Entry Specification]: https://specifications.freedesktop.org/desktop-entry-spec/latest/

use std::collections::{HashMap, HashSet};

use super::{
    ICON_FIELD, IconHint, MAX_ICON_NAME_CHARS, NAME_FIELD, Shortcut, ShortcutEnv, ShortcutTarget,
    TARGET_FIELD, WORKING_DIRECTORY_FIELD, damaged, decode_utf8, executable, icon_file, lines,
    looks_like_uri, unusable, uri_target, wrapper_kind,
};
use crate::error::{CoreError, CoreResult};
use crate::games::validate::{self, Platform};

const MAIN_GROUP: &str = "Desktop Entry";
const FIELD_CODES: &[char] = &[
    'f', 'F', 'u', 'U', 'i', 'c', 'k', 'd', 'D', 'n', 'N', 'v', 'm',
];
/// Programs that open a URI that is their only argument.
const OPENERS: &[&str] = &[
    "xdg-open",
    "kde-open",
    "kde-open5",
    "kde-open6",
    "gnome-open",
    "exo-open",
];
/// Game launchers that take a URI as their only non-option argument.
const URI_LAUNCHERS: &[&str] = &["steam", "lutris", "heroic"];
/// The Flatpak app IDs of those launchers.
const URI_LAUNCHER_APPS: &[&str] = &[
    "com.valvesoftware.Steam",
    "net.lutris.Lutris",
    "com.heroicgameslauncher.hgl",
];

pub(super) fn parse(bytes: &[u8], env: &dyn ShortcutEnv) -> CoreResult<Shortcut> {
    let text = decode_utf8(bytes)?;
    let entry = Entry(read_main_group(text)?);
    let name = match entry.string("Name", NAME_FIELD)? {
        Some(name) => {
            let name: String = name
                .trim()
                .chars()
                .take(validate::MAX_GAME_NAME_CHARS)
                .collect();
            Some(validate::name(
                NAME_FIELD,
                &name,
                validate::MAX_GAME_NAME_CHARS,
            )?)
        }
        None => None,
    };
    let icon = match entry.string("Icon", ICON_FIELD)? {
        Some(icon) => icon_hint(&icon)?,
        None => None,
    };
    let target = match entry.0.get("Type").map(|t| t.trim()) {
        Some("Application") => application(&entry, env)?,
        Some("Link") => {
            let url = entry
                .string("URL", TARGET_FIELD)?
                .ok_or_else(|| damaged("the link entry has no URL"))?;
            uri_target(&url)?
        }
        Some(_) => {
            return Err(unusable(
                "The desktop entry is not an application or a link",
            ));
        }
        None => return Err(damaged("the desktop entry has no Type")),
    };
    Ok(Shortcut { target, icon, name })
}

/// The entries of `[Desktop Entry]`, raw (before the string escapes).
struct Entry<'a>(HashMap<&'a str, &'a str>);

impl Entry<'_> {
    /// A string value with its escapes resolved. `field` names it in errors.
    fn string(&self, key: &str, field: &str) -> CoreResult<Option<String>> {
        self.0
            .get(key)
            .map(|value| {
                unescape(value).ok_or_else(|| {
                    CoreError::invalid_field(
                        field,
                        format!("The desktop entry has an invalid escape sequence in {key}"),
                    )
                })
            })
            .transpose()
    }
}

fn read_main_group(text: &str) -> CoreResult<HashMap<&str, &str>> {
    let mut groups = HashSet::new();
    let mut current: Option<&str> = None;
    let mut entry = HashMap::new();
    for line in lines(text) {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            let name = line
                .trim_end()
                .strip_prefix('[')
                .and_then(|l| l.strip_suffix(']'))
                .filter(|name| !name.contains(['[', ']']) && !name.chars().any(char::is_control))
                .ok_or_else(|| damaged("a group header is not valid"))?;
            if !groups.insert(name) {
                return Err(damaged("a group appears twice"));
            }
            current = Some(name);
            continue;
        }
        let group = current.ok_or_else(|| damaged("an entry comes before the first group"))?;
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| damaged("a line is not a Key=Value entry"))?;
        let key = key.trim_end();
        if key.is_empty() {
            return Err(damaged("an entry has no key"));
        }
        if group == MAIN_GROUP && entry.insert(key, value.trim_start()).is_some() {
            return Err(damaged("a key appears twice in [Desktop Entry]"));
        }
    }
    if !groups.contains(MAIN_GROUP) {
        return Err(damaged("it has no [Desktop Entry] group"));
    }
    Ok(entry)
}

/// The string escapes of the spec. `None` for an escape it does not define, or a value that ends
/// in a lone backslash.
fn unescape(value: &str) -> Option<String> {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        out.push(match chars.next()? {
            's' => ' ',
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            '\\' => '\\',
            _ => return None,
        });
    }
    Some(out)
}

fn application(entry: &Entry<'_>, env: &dyn ShortcutEnv) -> CoreResult<ShortcutTarget> {
    let exec = entry
        .string("Exec", TARGET_FIELD)?
        .filter(|exec| !exec.trim().is_empty())
        .ok_or_else(|| damaged("the application has no Exec"))?;
    if let Some(try_exec) = entry.string("TryExec", TARGET_FIELD)?
        && !try_exec.trim().is_empty()
    {
        validate::plain_text(TARGET_FIELD, &try_exec)?;
        if (!try_exec.starts_with('/') && try_exec.contains('/'))
            || env.find_program(&try_exec).is_none()
        {
            return Err(unusable(
                "The program that the desktop entry needs (TryExec) is not installed",
            ));
        }
    }
    let mut argv = remove_field_codes(split_exec(&exec)?)?;
    if argv
        .first()
        .is_some_and(|program| file_name(program) == "flatpak")
    {
        // Flatpak's markers around forwarded files.
        argv.retain(|arg| arg != "@@" && arg != "@@u");
    }
    let Some((program, arguments)) = argv.split_first() else {
        return Err(unusable("The desktop entry's Exec names no program"));
    };
    let working_directory = entry.string("Path", WORKING_DIRECTORY_FIELD)?;

    if let Some(uri) = hand_off_uri(&argv) {
        return uri_target(uri);
    }
    let wrapper = wrapper_kind(program, Platform::Unix);
    let path = resolve_program(program, env)?;
    let arguments = arguments
        .iter()
        .map(|arg| posix_quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    executable(
        Platform::Unix,
        &path,
        Some(&arguments),
        working_directory.as_deref(),
        wrapper,
    )
}

fn exec_error(message: &str) -> CoreError {
    CoreError::invalid_field(TARGET_FIELD, message.to_owned())
}

/// Splits `Exec` (with its string escapes already resolved) into words by the quoting rules.
fn split_exec(exec: &str) -> CoreResult<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        None => {
                            return Err(exec_error(
                                "The desktop entry's Exec has an unclosed quote",
                            ));
                        }
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(e @ ('"' | '`' | '$' | '\\')) => word.push(e),
                            Some(other) => {
                                word.push('\\');
                                word.push(other);
                            }
                            None => {
                                return Err(exec_error(
                                    "The desktop entry's Exec has an unclosed quote",
                                ));
                            }
                        },
                        Some('`' | '$') => {
                            return Err(exec_error(
                                "The desktop entry's Exec has a ` or $ that is not escaped, \
                                 which only a shell would understand",
                            ));
                        }
                        Some(other) => word.push(other),
                    }
                }
            }
            '\\' => {
                let escaped = chars
                    .next()
                    .ok_or_else(|| exec_error("The desktop entry's Exec ends with a backslash"))?;
                word.push(escaped);
                in_word = true;
            }
            '\'' | '`' | '$' | '|' | '&' | ';' | '<' | '>' | '(' | ')' => {
                return Err(exec_error(
                    "The desktop entry's Exec uses shell syntax outside double quotes, which is \
                     not supported",
                ));
            }
            other => {
                word.push(other);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

/// Removes the field codes from each word; drops a word that was only field codes.
fn remove_field_codes(words: Vec<String>) -> CoreResult<Vec<String>> {
    let mut out = Vec::with_capacity(words.len());
    for word in words {
        if !word.contains('%') {
            out.push(word);
            continue;
        }
        let mut kept = String::with_capacity(word.len());
        let mut had_code = false;
        let mut chars = word.chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                kept.push(c);
                continue;
            }
            match chars.next() {
                Some('%') => kept.push('%'),
                Some(code) if FIELD_CODES.contains(&code) => had_code = true,
                _ => {
                    return Err(exec_error(
                        "The desktop entry's Exec has a % that is not a known field code (write \
                         %% for a percent sign)",
                    ));
                }
            }
        }
        if !(had_code && kept.is_empty()) {
            out.push(kept);
        }
    }
    Ok(out)
}

fn file_name(program: &str) -> &str {
    program.rsplit('/').next().unwrap_or_default()
}

/// Whether a word is a `NAME=value` assignment, as `env` takes them.
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        let mut chars = name.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The URI of a launcher hand-off, if `argv` is one:
///
/// - `xdg-open <uri>` (and `kde-open`, `gnome-open`, `exo-open`), `gio open <uri>`
/// - `steam`, `lutris` or `heroic` with options and one URI
/// - `flatpak run [options] <launcher app> [options] <uri>` for the Flatpaks of those launchers
///
/// Each may follow `env NAME=value …`: Lutris writes `env LUTRIS_SKIP_INIT=1 lutris lutris:…`. The
/// variables are dropped, because the OS opens a URI with the registered handler.
fn hand_off_uri(argv: &[String]) -> Option<&str> {
    let mut start = 0;
    if argv.first().is_some_and(|p| file_name(p) == "env") {
        start = 1 + argv[1..].iter().take_while(|w| is_assignment(w)).count();
        if start == 1 {
            return None;
        }
    }
    let (program, rest) = argv.get(start..)?.split_first()?;
    let not_option = |w: &&String| !w.starts_with('-');
    let candidates: Vec<&String> = match file_name(program) {
        name if OPENERS.contains(&name) => rest.iter().collect(),
        "gio" => match rest.split_first() {
            Some((sub, tail)) if sub == "open" => tail.iter().collect(),
            _ => return None,
        },
        name if URI_LAUNCHERS.contains(&name) => rest.iter().filter(not_option).collect(),
        "flatpak" => {
            let (sub, tail) = rest.split_first()?;
            if sub != "run" {
                return None;
            }
            let mut words = tail.iter().skip_while(|w| w.starts_with('-'));
            let app = words.next()?;
            if !URI_LAUNCHER_APPS.contains(&app.as_str()) {
                return None;
            }
            words.filter(not_option).collect()
        }
        _ => return None,
    };
    match candidates.as_slice() {
        [uri] if looks_like_uri(uri) => Some(uri.as_str()),
        _ => None,
    }
}

/// The absolute path of the program in `Exec`: as written if absolute, else looked up in `PATH`.
fn resolve_program(program: &str, env: &dyn ShortcutEnv) -> CoreResult<String> {
    validate::plain_text(TARGET_FIELD, program)?;
    if program.starts_with('/') {
        return Ok(program.to_owned());
    }
    if program.contains('/') || program == "." || program == ".." {
        return Err(unusable(
            "The program in the desktop entry's Exec must be an absolute path or a program name",
        ));
    }
    env.find_program(program)
        .ok_or_else(|| unusable("The program in the desktop entry's Exec was not found in PATH"))
}

/// Quotes a word for POSIX shell-word splitting: as it is if it holds only safe characters, else
/// in single quotes, with each `'` written as `'\''`.
fn posix_quote(word: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if !word.is_empty() && word.chars().all(safe) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// `Icon`: an absolute path is an icon file; a name without `/` is an icon theme name. A relative
/// path gives no hint.
fn icon_hint(icon: &str) -> CoreResult<Option<IconHint>> {
    let icon = icon.trim();
    if icon.is_empty() {
        return Ok(None);
    }
    if icon.starts_with('/') {
        return icon_file(icon, 0, Platform::Unix);
    }
    validate::plain_text(ICON_FIELD, icon)?;
    if icon.contains('/') || icon.chars().count() > MAX_ICON_NAME_CHARS {
        return Ok(None);
    }
    Ok(Some(IconHint::Theme {
        name: icon.to_owned(),
    }))
}

#[cfg(test)]
pub(super) fn split_for_tests(exec: &str) -> CoreResult<Vec<String>> {
    remove_field_codes(split_exec(exec)?)
}
