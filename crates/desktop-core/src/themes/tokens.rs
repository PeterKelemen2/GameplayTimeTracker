//! The theme token list and the built-in theme documents, embedded from `packages/ui` ([ADR 0021],
//! [ADR 0017]).
//!
//! - `tokens.json` is generated from `packages/ui/src/theme/tokens.ts`, the single source of the
//!   token list, by a vitest test that fails when the file is stale. The core needs only each
//!   token's path, kind and range.
//! - `builtin/dark.json` and `builtin/light.json` are the built-in themes. The UI imports the same
//!   files.
//!
//! The files are parsed once, on first use. They are part of the build, not user input: the tests
//! here prove that they parse, so the `expect`s below cannot fire in a build that passed them.
//!
//! [ADR 0017]: ../../../../docs/decisions/0017-built-in-dark-and-light-themes.md
//! [ADR 0021]: ../../../../docs/decisions/0021-theme-token-list-for-the-core.md

use std::sync::LazyLock;

use serde::Deserialize;

/// The token list, as `tokens-json.test.ts` writes it.
const TOKENS_JSON: &str = include_str!("../../../../packages/ui/src/theme/tokens.json");
/// The built-in `Dark` theme.
pub(super) const DARK_JSON: &str =
    include_str!("../../../../packages/ui/src/theme/builtin/dark.json");
/// The built-in `Light` theme.
pub(super) const LIGHT_JSON: &str =
    include_str!("../../../../packages/ui/src/theme/builtin/light.json");

/// The current theme document version. Older versions are migrated forward to it.
pub const THEME_VERSION: u64 = 1;

/// The largest theme document or file, in bytes (desktop.md § Themes).
pub const MAX_THEME_BYTES: usize = 256 * 1024;

/// What a token holds, and for numbers, the range it accepts (both ends included).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(super) enum TokenKind {
    /// `#RGB`, `#RRGGBB` or `#RRGGBBAA`.
    Color,
    /// A length in CSS pixels.
    Px { min: f64, max: f64 },
    /// A plain number.
    Number { min: f64, max: f64 },
    /// `true` or `false`.
    Boolean,
}

/// One token: `<section>.<key>` in the document.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Token {
    pub(super) path: String,
    pub(super) section: String,
    pub(super) key: String,
    pub(super) kind: TokenKind,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TokenFile {
    version: u64,
    max_theme_bytes: usize,
    tokens: Vec<RawToken>,
}

#[derive(Debug, Deserialize)]
struct RawToken {
    path: String,
    #[serde(flatten)]
    kind: TokenKind,
}

/// The token list, in the order of `tokens.ts`, and its sections in order of first use.
#[derive(Debug)]
pub(super) struct TokenList {
    pub(super) tokens: Vec<Token>,
    pub(super) sections: Vec<String>,
}

impl TokenList {
    fn parse(text: &str) -> Result<Self, String> {
        let file: TokenFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if file.version != THEME_VERSION || file.max_theme_bytes != MAX_THEME_BYTES {
            return Err(format!(
                "tokens.ts has version {} and limit {}; the core expects {THEME_VERSION} and \
                 {MAX_THEME_BYTES}",
                file.version, file.max_theme_bytes
            ));
        }
        let mut tokens = Vec::with_capacity(file.tokens.len());
        let mut sections: Vec<String> = Vec::new();
        for raw in file.tokens {
            let Some((section, key)) = raw.path.split_once('.') else {
                return Err(format!("token path without a section: {}", raw.path));
            };
            if section.is_empty() || key.is_empty() || key.contains('.') {
                return Err(format!("malformed token path: {}", raw.path));
            }
            if let TokenKind::Px { min, max } | TokenKind::Number { min, max } = raw.kind
                && !(min.is_finite() && max.is_finite() && min < max)
            {
                return Err(format!("bad range for {}", raw.path));
            }
            if !sections.iter().any(|s| s == section) {
                sections.push(section.to_owned());
            }
            tokens.push(Token {
                section: section.to_owned(),
                key: key.to_owned(),
                path: raw.path,
                kind: raw.kind,
            });
        }
        Ok(Self { tokens, sections })
    }

    /// The tokens of one section, in order.
    pub(super) fn in_section<'a>(&'a self, section: &'a str) -> impl Iterator<Item = &'a Token> {
        self.tokens.iter().filter(move |t| t.section == section)
    }
}

/// The token list. See the module documentation for why `expect` is safe here.
pub(super) static TOKENS: LazyLock<TokenList> =
    LazyLock::new(|| TokenList::parse(TOKENS_JSON).expect("tokens.json is valid"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_token_list_parses_and_matches_the_core() {
        // Parsing also checks that tokens.ts has the core's THEME_VERSION and MAX_THEME_BYTES.
        let list = TokenList::parse(TOKENS_JSON).expect("parse");
        assert_eq!(
            list.sections,
            ["colors", "shape", "effects", "motion"],
            "the sections of desktop.md § Themes"
        );
        let paths: Vec<&str> = list.tokens.iter().map(|t| t.path.as_str()).collect();
        let mut unique = paths.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), paths.len(), "unique paths");
        for path in ["colors.background", "shape.radiusMedium", "effects.shadows"] {
            assert!(paths.contains(&path), "{path}");
        }
        assert_eq!(
            list.tokens
                .iter()
                .find(|t| t.path == "effects.shadowStrength")
                .map(|t| t.kind),
            Some(TokenKind::Number { min: 0.0, max: 1.0 })
        );
    }

    #[test]
    fn malformed_token_lists_are_refused() {
        for text in [
            "",
            "[]",
            r#"{"version":2,"maxThemeBytes":262144,"tokens":[]}"#,
            r#"{"version":1,"maxThemeBytes":1,"tokens":[]}"#,
            r#"{"version":1,"maxThemeBytes":262144,"tokens":[{"path":"nodot","kind":"color"}]}"#,
            r#"{"version":1,"maxThemeBytes":262144,"tokens":[{"path":"a.b.c","kind":"color"}]}"#,
            r#"{"version":1,"maxThemeBytes":262144,"tokens":[{"path":"a.b","kind":"colour"}]}"#,
            r#"{"version":1,"maxThemeBytes":262144,"tokens":[{"path":"a.b","kind":"px","min":2,"max":1}]}"#,
        ] {
            assert!(TokenList::parse(text).is_err(), "{text}");
        }
    }
}
