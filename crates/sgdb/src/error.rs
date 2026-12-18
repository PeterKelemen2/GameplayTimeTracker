//! The errors of the SteamGridDB client.
//!
//! Each [`SgdbError`] has a stable [`code`](SgdbError::code) that the desktop core maps to its own
//! error codes. The `Display` text is safe to show to the user: it never holds the API key, a URL or
//! text from the response. Detail that helps debugging goes to `debug` logs instead.

use std::time::Duration;

/// An error from a SteamGridDB operation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SgdbError {
    /// SGDB rejected the API key (HTTP 401 or 403 from the API).
    #[error("SteamGridDB rejected the API key")]
    Unauthorized,

    /// The game or image does not exist (HTTP 404).
    #[error("Not found on SteamGridDB")]
    NotFound,

    /// Too many requests (HTTP 429). `retry_after` comes from a `Retry-After` header in seconds,
    /// capped at one hour.
    #[error("SteamGridDB rate limit reached, try again later")]
    RateLimited { retry_after: Option<Duration> },

    /// The connection, the API call or the download took longer than its time limit.
    #[error("SteamGridDB did not answer in time")]
    Timeout,

    /// The connection failed or broke (DNS, TCP, TLS, a body cut short).
    #[error("Could not connect to SteamGridDB")]
    Network,

    /// The response is larger than the cap for its kind (API JSON or image).
    #[error("The SteamGridDB response is larger than {limit} bytes")]
    TooLarge { limit: u64 },

    /// An image URL, or a redirect, points to a host that is not on the allowlist.
    #[error("The image is on a host that is not allowed")]
    DisallowedHost,

    /// An image URL, or a redirect, does not use HTTPS.
    #[error("The image URL does not use HTTPS")]
    DisallowedScheme,

    /// The response is not what the API promises: bad JSON, a missing field, an unexpected status
    /// or redirect, or a download that is not an allowed image type. `reason` is a fixed text for
    /// the log, never text from the response.
    #[error("SteamGridDB sent an invalid response ({reason})")]
    BadResponse { reason: &'static str },

    /// SGDB or its CDN failed (HTTP 5xx).
    #[error("SteamGridDB server error (HTTP {status})")]
    Server { status: u16 },

    /// The caller's input is not valid, for example an empty search term or a malformed API key.
    /// The text is fixed and safe to show.
    #[error("{reason}")]
    InvalidInput { reason: &'static str },

    /// This source cannot do the operation: the cloud proxy of M6 serves search and game lookup,
    /// not images ([ADR 0046]). The caller falls back to another source.
    ///
    /// [ADR 0046]: ../../../docs/decisions/0046-sgdb-proxy-search-and-game-lookup-in-m6.md
    #[error("This SteamGridDB source cannot do that")]
    Unsupported,
}

impl SgdbError {
    /// The stable code that callers branch on. The test at the end of this file lists every code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Unauthorized => "sgdb.unauthorized",
            Self::NotFound => "sgdb.not_found",
            Self::RateLimited { .. } => "sgdb.rate_limited",
            Self::Timeout => "sgdb.timeout",
            Self::Network => "sgdb.network",
            Self::TooLarge { .. } => "sgdb.too_large",
            Self::DisallowedHost => "sgdb.disallowed_host",
            Self::DisallowedScheme => "sgdb.disallowed_scheme",
            Self::BadResponse { .. } => "sgdb.bad_response",
            Self::Server { .. } => "sgdb.server_error",
            Self::InvalidInput { .. } => "sgdb.invalid_input",
            Self::Unsupported => "sgdb.unsupported",
        }
    }

    /// True for errors where a later retry can succeed without a change by the user.
    #[must_use]
    pub const fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. } | Self::Timeout | Self::Network | Self::Server { .. }
        )
    }

    pub(crate) const fn bad(reason: &'static str) -> Self {
        Self::BadResponse { reason }
    }

    pub(crate) const fn invalid(reason: &'static str) -> Self {
        Self::InvalidInput { reason }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_stable() {
        let all = [
            (SgdbError::Unauthorized, "sgdb.unauthorized"),
            (SgdbError::NotFound, "sgdb.not_found"),
            (
                SgdbError::RateLimited { retry_after: None },
                "sgdb.rate_limited",
            ),
            (SgdbError::Timeout, "sgdb.timeout"),
            (SgdbError::Network, "sgdb.network"),
            (SgdbError::TooLarge { limit: 1 }, "sgdb.too_large"),
            (SgdbError::DisallowedHost, "sgdb.disallowed_host"),
            (SgdbError::DisallowedScheme, "sgdb.disallowed_scheme"),
            (SgdbError::bad("x"), "sgdb.bad_response"),
            (SgdbError::Server { status: 500 }, "sgdb.server_error"),
            (SgdbError::invalid("x"), "sgdb.invalid_input"),
            (SgdbError::Unsupported, "sgdb.unsupported"),
        ];
        for (error, code) in all {
            assert_eq!(error.code(), code);
        }
    }

    #[test]
    fn transient_errors() {
        assert!(SgdbError::Timeout.is_transient());
        assert!(SgdbError::Server { status: 502 }.is_transient());
        assert!(!SgdbError::Unauthorized.is_transient());
        assert!(!SgdbError::TooLarge { limit: 1 }.is_transient());
    }
}
