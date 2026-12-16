//! Validation of theme documents (desktop.md § Themes). **This is a CSS-injection boundary.**
//!
//! Theme values become CSS custom properties in the webview. A theme file can come from anyone, and
//! the webview itself is not trusted (desktop.md § Webview hardening). So no document reaches the
//! database without passing through [`validate_value`] or [`validate_text`], which build a new
//! document from the token list ([`super::tokens`]) and copy only values that pass their check:
//!
//! - colors: `#RGB`, `#RRGGBB` or `#RRGGBBAA`, ASCII hex digits only, nothing before or after
//! - numbers: finite JSON numbers inside the token's range (JSON has no NaN or Infinity, and a
//!   number too large for `f64` does not parse)
//! - booleans: JSON `true` or `false`
//!
//! Anything else is reported and replaced:
//!
//! - Unknown keys are dropped, at the top level and in each section. The top-level `name` of an
//!   exported file is metadata, not part of the document: it is dropped without a report.
//! - A missing or invalid value comes from the built-in theme with the document's color scheme
//!   ([ADR 0017]): `Light` when the document's background is light (relative luminance above
//!   0.179), `Dark` otherwise, or when the background is missing or invalid.
//!
//! What cannot be repaired is an error (`validation.invalid`, field `document`): input larger than
//! [`MAX_THEME_BYTES`], text that is not JSON, a root that is not an object, and a version that this
//! build cannot migrate. The validator reads at most two levels of the input and never recurses
//! into it, so deep nesting costs nothing here; `serde_json` refuses nesting deeper than 128 levels
//! while it parses.
//!
//! The UI runs the same rules (`packages/ui/src/theme/parse.ts`) on what it receives.
//!
//! [ADR 0017]: ../../../../docs/decisions/0017-built-in-dark-and-light-themes.md

use std::io;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::tokens::{
    DARK_JSON, LIGHT_JSON, MAX_THEME_BYTES, THEME_VERSION, TOKENS, Token, TokenKind,
};
use crate::error::CoreError;

/// Whether a theme is light or dark. It sets CSS `color-scheme`, the native window theme, and which
/// built-in theme fills a document's gaps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ColorScheme {
    Light,
    Dark,
}

/// Above this relative luminance, black text has more contrast than white text (ADR 0017).
pub const LIGHT_LUMINANCE_THRESHOLD: f64 = 0.179;

/// What was wrong with one value of a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ThemeIssueCode {
    /// The value or section is missing; the built-in value was used.
    Missing,
    /// The value or section has the wrong type or is out of range; the built-in value was used.
    Invalid,
    /// The key is not in the token list and was dropped.
    UnknownKey,
}

/// A problem that the validator repaired. Shown to the user after an import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ThemeIssue {
    /// Dotted path of the value. An unknown key is shown with control and invisible characters
    /// replaced by `?`, and cut to 64 characters.
    pub path: String,
    pub code: ThemeIssueCode,
    pub message: String,
}

/// A valid, complete document.
#[derive(Debug, Clone, PartialEq)]
pub struct Validated {
    /// `{ "version": 1, "colors": { … }, "shape": { … }, … }` with every token and nothing else.
    pub document: Value,
    pub color_scheme: ColorScheme,
    /// At most [`MAX_ISSUES`] unknown-key reports, plus one per missing or invalid value.
    pub issues: Vec<ThemeIssue>,
    /// The top-level `name` of an exported file, if it is a string. Unchecked: the caller validates
    /// it as a theme name before using it.
    pub name: Option<String>,
}

/// Unknown keys reported at most, so a file with a million keys does not make a million issues.
pub const MAX_ISSUES: usize = 20;
/// The longest unknown key shown in an issue, in characters.
const MAX_KEY_CHARS: usize = 64;

/// A document this build cannot use at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentError {
    TooLarge,
    InvalidJson,
    NotObject,
    /// `version` is missing, not a whole number, or one this build never had.
    UnsupportedVersion,
    /// `version` is above [`THEME_VERSION`]: a newer app made it.
    NewerVersion,
}

impl DocumentError {
    fn message(self) -> String {
        match self {
            Self::TooLarge => format!("Theme files can be at most {} KiB", MAX_THEME_BYTES / 1024),
            Self::InvalidJson => "The theme is not valid JSON".to_owned(),
            Self::NotObject => "A theme must be a JSON object".to_owned(),
            Self::UnsupportedVersion => {
                format!("Only theme version {THEME_VERSION} is supported")
            }
            Self::NewerVersion => {
                "The theme was made by a newer version of the app; update the app to use it"
                    .to_owned()
            }
        }
    }
}

impl From<DocumentError> for CoreError {
    fn from(error: DocumentError) -> Self {
        Self::invalid_field("document", error.message())
    }
}

/// An `io::Write` that only counts, and fails once more than `limit` bytes were written.
struct Counter {
    written: usize,
    limit: usize,
}

impl io::Write for Counter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.written = self.written.saturating_add(buf.len());
        if self.written > self.limit {
            return Err(io::Error::other("too large"));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Whether `value`, as compact JSON, is larger than [`MAX_THEME_BYTES`]. Stops counting at the
/// limit, so a huge value costs no more than the limit.
fn too_large(value: &Value) -> bool {
    let mut counter = Counter {
        written: 0,
        limit: MAX_THEME_BYTES,
    };
    serde_json::to_writer(&mut counter, value).is_err()
}

/// Validates the text of a theme file: at most [`MAX_THEME_BYTES`] bytes, UTF-8 JSON, with an
/// optional byte-order mark. The size is checked before anything is parsed.
///
/// # Errors
///
/// [`DocumentError`] when the document cannot be used at all.
pub fn validate_text(bytes: &[u8]) -> Result<Validated, DocumentError> {
    if bytes.len() > MAX_THEME_BYTES {
        return Err(DocumentError::TooLarge);
    }
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let value: Value = serde_json::from_slice(bytes).map_err(|_| DocumentError::InvalidJson)?;
    validate_value(&value)
}

/// Validates a document that is already parsed, for example one that came over IPC. Its size is
/// measured as compact JSON.
///
/// # Errors
///
/// [`DocumentError`] when the document cannot be used at all.
pub fn validate_value(value: &Value) -> Result<Validated, DocumentError> {
    if too_large(value) {
        return Err(DocumentError::TooLarge);
    }
    let root = value.as_object().ok_or(DocumentError::NotObject)?;
    let root = migrate(root)?;
    let color_scheme = scheme_of_document(&root);
    Ok(normalise(&root, builtin(color_scheme), color_scheme))
}

/// Brings a document of any supported version to [`THEME_VERSION`]. Only version 1 exists, so
/// there is nothing to change yet: a later version adds a step per old version here, each one
/// turning version `n` into `n + 1`.
fn migrate(root: &Map<String, Value>) -> Result<Map<String, Value>, DocumentError> {
    // A JSON number: `1` and `1.0` are the same version, as in the UI's parser.
    let version = root
        .get("version")
        .and_then(Value::as_f64)
        .filter(|v| v.fract() == 0.0)
        .ok_or(DocumentError::UnsupportedVersion)?;
    let current = THEME_VERSION as f64;
    if version == current {
        Ok(root.clone())
    } else if version > current {
        Err(DocumentError::NewerVersion)
    } else {
        Err(DocumentError::UnsupportedVersion)
    }
}

/// Parses `#RGB`, `#RRGGBB` or `#RRGGBBAA` into `[r, g, b, a]`. Anything else is `None`.
#[must_use]
pub fn parse_hex_color(text: &str) -> Option<[u8; 4]> {
    let hex = text.strip_prefix('#')?.as_bytes();
    if !hex.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let nibble = |b: u8| match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        _ => b - b'A' + 10,
    };
    let pair = |i: usize| nibble(hex[i]) * 16 + nibble(hex[i + 1]);
    match hex.len() {
        3 => {
            let one = |i: usize| nibble(hex[i]) * 17;
            Some([one(0), one(1), one(2), 255])
        }
        6 => Some([pair(0), pair(2), pair(4), 255]),
        8 => Some([pair(0), pair(2), pair(4), pair(6)]),
        _ => None,
    }
}

/// WCAG 2 relative luminance of an sRGB color, 0 to 1. Alpha is ignored.
#[must_use]
pub fn relative_luminance([r, g, b, _]: [u8; 4]) -> f64 {
    let linear = |c: u8| {
        let c = f64::from(c) / 255.0;
        if c <= 0.040_45 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.0722_f64.mul_add(linear(b), 0.2126_f64.mul_add(linear(r), 0.7152 * linear(g)))
}

/// `Light` for a color above the luminance threshold, `Dark` for any other or for a non-color.
#[must_use]
pub fn scheme_of_background(background: Option<&str>) -> ColorScheme {
    match background.and_then(parse_hex_color) {
        Some(rgba) if relative_luminance(rgba) > LIGHT_LUMINANCE_THRESHOLD => ColorScheme::Light,
        _ => ColorScheme::Dark,
    }
}

/// The color scheme of a document from its `colors.background`.
fn scheme_of_document(root: &Map<String, Value>) -> ColorScheme {
    scheme_of_background(
        root.get("colors")
            .and_then(Value::as_object)
            .and_then(|colors| colors.get("background"))
            .and_then(Value::as_str),
    )
}

/// `colors.background` of a normalised document as `[r, g, b]`, or Dark's when it has none.
#[must_use]
pub fn background_rgb(document: &Value) -> [u8; 3] {
    let found = document
        .pointer("/colors/background")
        .and_then(Value::as_str)
        .and_then(parse_hex_color)
        .or_else(|| {
            builtin(ColorScheme::Dark)
                .pointer("/colors/background")
                .and_then(Value::as_str)
                .and_then(parse_hex_color)
        });
    found.map_or([0, 0, 0], |[r, g, b, _]| [r, g, b])
}

/// The value if it passes the token's check.
fn checked(kind: TokenKind, value: &Value) -> Option<Value> {
    let ok = match kind {
        TokenKind::Color => value.as_str().and_then(parse_hex_color).is_some(),
        TokenKind::Boolean => value.is_boolean(),
        TokenKind::Px { min, max } | TokenKind::Number { min, max } => value
            .as_number()
            .and_then(serde_json::Number::as_f64)
            .is_some_and(|n| n.is_finite() && n >= min && n <= max),
    };
    ok.then(|| value.clone())
}

fn expectation(kind: TokenKind) -> String {
    match kind {
        TokenKind::Color => "a color in #RGB, #RRGGBB or #RRGGBBAA form".to_owned(),
        TokenKind::Boolean => "true or false".to_owned(),
        TokenKind::Px { min, max } | TokenKind::Number { min, max } => {
            format!("a number from {min} to {max}")
        }
    }
}

/// A character that must not reach an issue's text unchanged: control characters, and the
/// invisible ones that reorder or hide text (bidi controls, zero-width characters, the BOM, tags).
fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
                | '\u{E0000}'..='\u{E007F}'
        )
}

/// A key from the input, safe to show: invisible characters become `?`, cut to 64 characters.
fn display_key(key: &str) -> String {
    let mut shown: String = key
        .chars()
        .take(MAX_KEY_CHARS)
        .map(|c| if is_invisible(c) { '?' } else { c })
        .collect();
    if key.chars().nth(MAX_KEY_CHARS).is_some() {
        shown.push('…');
    }
    shown
}

struct Report {
    issues: Vec<ThemeIssue>,
    unknown_left: usize,
}

impl Report {
    fn push(&mut self, path: impl Into<String>, code: ThemeIssueCode, message: String) {
        self.issues.push(ThemeIssue {
            path: path.into(),
            code,
            message,
        });
    }

    fn unknown_keys<'a>(
        &mut self,
        keys: impl Iterator<Item = &'a String>,
        known: impl Fn(&str) -> bool,
        prefix: &str,
    ) {
        for key in keys {
            if known(key) {
                continue;
            }
            if self.unknown_left == 0 {
                return;
            }
            self.unknown_left -= 1;
            let path = format!("{prefix}{}", display_key(key));
            let message = if self.unknown_left == 0 {
                format!(
                    "Unknown key \"{path}\" was dropped (further unknown keys are dropped without a report)."
                )
            } else {
                format!("Unknown key \"{path}\" was dropped.")
            };
            self.push(path, ThemeIssueCode::UnknownKey, message);
        }
    }
}

/// Builds the normalised document: every token, from `root` when valid there and from `base`
/// otherwise.
fn normalise(root: &Map<String, Value>, base: &Value, color_scheme: ColorScheme) -> Validated {
    let tokens = &*TOKENS;
    let mut report = Report {
        issues: Vec::new(),
        unknown_left: MAX_ISSUES,
    };
    report.unknown_keys(
        root.keys(),
        |key| key == "version" || key == "name" || tokens.sections.iter().any(|s| s == key),
        "",
    );

    let mut document = Map::new();
    document.insert("version".to_owned(), Value::from(THEME_VERSION));
    for section in &tokens.sections {
        let input = match root.get(section) {
            None => {
                report.push(
                    section.clone(),
                    ThemeIssueCode::Missing,
                    format!("\"{section}\" is missing; the built-in values were used."),
                );
                None
            }
            Some(Value::Object(values)) => Some(values),
            Some(_) => {
                report.push(
                    section.clone(),
                    ThemeIssueCode::Invalid,
                    format!("\"{section}\" must be an object; the built-in values were used."),
                );
                None
            }
        };
        if let Some(values) = input {
            report.unknown_keys(
                values.keys(),
                |key| tokens.in_section(section).any(|t| t.key == key),
                &format!("{section}."),
            );
        }
        let mut out = Map::new();
        for token in tokens.in_section(section) {
            let value = match input.map(|values| values.get(&token.key)) {
                // The whole section was reported already.
                None => None,
                Some(None) => {
                    report.push(
                        token.path.clone(),
                        ThemeIssueCode::Missing,
                        format!(
                            "\"{}\" is missing; the built-in value was used.",
                            token.path
                        ),
                    );
                    None
                }
                Some(Some(raw)) => {
                    let valid = checked(token.kind, raw);
                    if valid.is_none() {
                        report.push(
                            token.path.clone(),
                            ThemeIssueCode::Invalid,
                            format!(
                                "\"{}\" must be {}; the built-in value was used.",
                                token.path,
                                expectation(token.kind)
                            ),
                        );
                    }
                    valid
                }
            };
            let value = value.unwrap_or_else(|| fallback(base, token));
            out.insert(token.key.clone(), value);
        }
        document.insert(section.clone(), Value::Object(out));
    }

    Validated {
        document: Value::Object(document),
        color_scheme,
        issues: report.issues,
        name: root
            .get("name")
            .and_then(Value::as_str)
            .map(|name| name.chars().take(1024).collect()),
    }
}

/// The token's value in `base`, or a neutral value of its kind when `base` has none (only while
/// the built-in themes themselves are built, and the tests prove they are complete).
fn fallback(base: &Value, token: &Token) -> Value {
    base.get(&token.section)
        .and_then(|section| section.get(&token.key))
        .cloned()
        .unwrap_or_else(|| match token.kind {
            TokenKind::Color => Value::from("#000000"),
            TokenKind::Boolean => Value::Bool(false),
            TokenKind::Px { min, .. } | TokenKind::Number { min, .. } => Value::from(min),
        })
}

/// A built-in theme, parsed and normalised once. The embedded file is build-time data, and the
/// tests require it to be complete and valid; a gap would take a neutral value and be logged.
fn load_builtin(text: &str) -> Value {
    let root = serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    let validated = normalise(&root, &Value::Null, scheme_of_document(&root));
    if !validated.issues.is_empty() {
        tracing::error!(issues = ?validated.issues, "a built-in theme is incomplete");
    }
    validated.document
}

static DARK: LazyLock<Value> = LazyLock::new(|| load_builtin(DARK_JSON));
static LIGHT: LazyLock<Value> = LazyLock::new(|| load_builtin(LIGHT_JSON));

/// The built-in document for a color scheme.
pub(super) fn builtin(scheme: ColorScheme) -> &'static Value {
    match scheme {
        ColorScheme::Dark => &DARK,
        ColorScheme::Light => &LIGHT,
    }
}

#[cfg(test)]
mod tests;
