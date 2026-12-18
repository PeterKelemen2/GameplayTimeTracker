//! The server address: what the user typed, normalized ([ADR 0044] § The server URL).
//!
//! One function, [`normalize`], decides what a valid server address is. The page sends the text
//! the user typed, and only the normalized form is stored, shown in the native dialog and used to
//! build requests and the authorize address:
//!
//! - Trimmed, at most [`MAX_URL_CHARS`] characters, no control characters.
//! - No scheme means `https://`. Only `http` and `https`; the desktop never falls back to `http`
//!   on its own.
//! - No user info, no query, no fragment, and no path but `/`.
//! - The host is lower-cased, IDNA-mapped (by the `url` crate), the default port is left out, and
//!   there is no trailing slash: `scheme://host[:port]`, the ASCII serialization of the origin.
//!
//! [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md

use std::fmt;

use url::Url;

use crate::error::{CloudFailure, CoreError, CoreResult};

/// The most characters of a server address, after trimming.
pub const MAX_URL_CHARS: usize = 2048;

/// A normalized server address: `scheme://host[:port]`.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerUrl {
    /// The origin with the root path, for joining endpoint paths.
    url: Url,
    /// `scheme://host[:port]`, as stored in `cloud_accounts.server_url`.
    text: String,
}

impl ServerUrl {
    /// The normalized text: `scheme://host[:port]`, no trailing slash.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Whether the scheme is plain `http` ([ADR 0003]).
    ///
    /// [ADR 0003]: ../../../../docs/decisions/0003-plain-http-allowed.md
    #[must_use]
    pub fn is_http(&self) -> bool {
        self.url.scheme() == "http"
    }

    /// The host: a lower-case ASCII domain, an IPv4 address, or an IPv6 address in brackets.
    #[must_use]
    pub fn host(&self) -> &str {
        self.url.host_str().unwrap_or_default()
    }

    /// The address of an endpoint: `path` must start with `/`.
    #[must_use]
    pub(crate) fn endpoint(&self, path: &str) -> Url {
        let mut url = self.url.clone();
        url.set_path(path);
        url
    }

    /// A stored address, normalized again. A row that no longer passes is `cloud.url_invalid`.
    ///
    /// # Errors
    ///
    /// As [`normalize`].
    pub(crate) fn from_stored(text: &str) -> CoreResult<Self> {
        normalize(text)
    }
}

impl fmt::Debug for ServerUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ServerUrl").field(&self.text).finish()
    }
}

impl fmt::Display for ServerUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

fn invalid() -> CoreError {
    CoreError::from(CloudFailure::UrlInvalid)
}

/// Normalizes the server address that the user typed (see the module documentation).
///
/// # Errors
///
/// `cloud.url_invalid` for anything that breaks a rule. The error never quotes the input.
pub fn normalize(input: &str) -> CoreResult<ServerUrl> {
    let text = input.trim();
    if text.is_empty() || text.chars().count() > MAX_URL_CHARS {
        return Err(invalid());
    }
    // The `url` crate drops tabs and line breaks inside the text; the user sees them as part of
    // the address, so they are refused instead.
    if text.chars().any(char::is_control) {
        return Err(invalid());
    }
    let with_scheme = match text.find("://") {
        Some(_) => text.to_owned(),
        None => format!("https://{text}"),
    };
    // User info is refused also when it is empty (`https://@host`), which the parser drops.
    let after_scheme = &with_scheme[with_scheme.find("://").map_or(0, |i| i + 3)..];
    let authority_end = after_scheme
        .find(['/', '?', '#', '\\'])
        .unwrap_or(after_scheme.len());
    if after_scheme[..authority_end].contains('@') {
        return Err(invalid());
    }
    let url = Url::parse(&with_scheme).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid());
    }
    if url.path() != "/" {
        return Err(invalid());
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(invalid());
    }
    let text = url.origin().ascii_serialization();
    if text == "null" || text.chars().count() > MAX_URL_CHARS {
        return Err(invalid());
    }
    Ok(ServerUrl { url, text })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_normalized() {
        let cases: &[(&str, &str)] = &[
            ("gtt.example", "https://gtt.example"),
            ("  gtt.example  ", "https://gtt.example"),
            ("\tgtt.example\n", "https://gtt.example"),
            ("https://gtt.example", "https://gtt.example"),
            ("https://gtt.example/", "https://gtt.example"),
            ("http://gtt.example", "http://gtt.example"),
            ("HTTP://GTT.Example", "http://gtt.example"),
            ("HtTpS://GTT.EXAMPLE/", "https://gtt.example"),
            ("https://gtt.example:443", "https://gtt.example"),
            ("http://gtt.example:80/", "http://gtt.example"),
            ("https://gtt.example:80", "https://gtt.example:80"),
            ("http://gtt.example:443", "http://gtt.example:443"),
            ("gtt.example:8443", "https://gtt.example:8443"),
            ("localhost:3000", "https://localhost:3000"),
            ("http://127.0.0.1:8080", "http://127.0.0.1:8080"),
            ("http://[::1]:8080/", "http://[::1]:8080"),
            ("https://[2001:DB8::1]", "https://[2001:db8::1]"),
            ("[::1]", "https://[::1]"),
            ("https://bücher.example", "https://xn--bcher-kva.example"),
            ("https://BÜCHER.example", "https://xn--bcher-kva.example"),
            ("https://ｇｔｔ.example", "https://gtt.example"),
            ("https://gtt.example.", "https://gtt.example."),
            ("https://192.168.1.10:8443", "https://192.168.1.10:8443"),
        ];
        for (input, expected) in cases {
            let url = normalize(input).unwrap_or_else(|e| panic!("{input:?}: {e:?}"));
            assert_eq!(url.as_str(), *expected, "{input:?}");
            // Normalizing the result changes nothing.
            assert_eq!(normalize(url.as_str()).expect("again").as_str(), *expected);
        }
    }

    #[test]
    fn addresses_that_break_a_rule_are_refused() {
        let long = format!("https://{}.example", "a".repeat(MAX_URL_CHARS));
        let cases: &[&str] = &[
            "",
            "   ",
            "ftp://gtt.example",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "mailto:admin@gtt.example",
            "ws://gtt.example",
            "user@gtt.example",
            "https://user@gtt.example",
            "https://user:pass@gtt.example",
            "https://@gtt.example",
            "https://:pass@gtt.example",
            "gtt.example/gtt",
            "https://gtt.example/gtt/",
            "https://gtt.example//",
            "https://gtt.example/%2F",
            "https://gtt.example\\path",
            "https://gtt.example?x=1",
            "https://gtt.example/?",
            "https://gtt.example#top",
            "https://gtt.example/#",
            "https://",
            "https://:443",
            "https://gtt.example:99999",
            "https://gtt.example:-1",
            "https://exa mple.com",
            "https://gtt.exa\nmple",
            "https://gtt.exa\tmple",
            "https://gtt.example\u{0}",
            "http://[::1",
            "https://gtt.example:8080:9090",
            &long,
        ];
        for input in cases {
            let error = normalize(input).expect_err(input);
            assert_eq!(error.code(), "cloud.url_invalid", "{input:?}");
            // A fixed text: it never quotes the input.
            assert_eq!(error.to_string(), CloudFailure::UrlInvalid.message());
        }
    }

    #[test]
    fn the_parts_are_available() {
        let url = normalize("http://GTT.example:8080").expect("valid");
        assert!(url.is_http());
        assert_eq!(url.host(), "gtt.example");
        assert_eq!(
            url.endpoint("/api/v1/server-info").as_str(),
            "http://gtt.example:8080/api/v1/server-info"
        );
        let url = normalize("https://[::1]").expect("valid");
        assert!(!url.is_http());
        assert_eq!(url.host(), "[::1]");
        assert_eq!(format!("{url:?}"), "ServerUrl(\"https://[::1]\")");
    }
}
