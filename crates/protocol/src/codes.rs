//! The error codes of the API as strings, so the server and the desktop compare the same text
//! ([cloud.md § Errors]).
//!
//! An error body is `{ code, message, details? }`. The batch answers carry a code per item instead
//! ([`ResolveResult::Rejected`](crate::ResolveResult::Rejected), [`SessionResult::Rejected`](crate::SessionResult::Rejected)).
//! `cloud-server`'s `ErrorCode` serializes to the same strings.
//!
//! [cloud.md § Errors]: ../../../docs/architecture/cloud.md#errors

// The error codes of a whole request.

pub const NOT_FOUND: &str = "not_found";
pub const INTERNAL: &str = "internal";
pub const RATE_LIMITED: &str = "rate_limited";
pub const CSRF_REJECTED: &str = "csrf.rejected";
pub const REQUEST_TOO_LARGE: &str = "request.too_large";
pub const REQUEST_TIMEOUT: &str = "request.timeout";
pub const VALIDATION_FAILED: &str = "validation.failed";

pub const AUTH_UNAUTHENTICATED: &str = "auth.unauthenticated";
/// The bearer access token has expired: refresh and retry ([ADR 0043]).
///
/// [ADR 0043]: ../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
pub const AUTH_TOKEN_EXPIRED: &str = "auth.token_expired";
pub const AUTH_INVALID_CREDENTIALS: &str = "auth.invalid_credentials";
pub const AUTH_PASSWORD_CHANGE_REQUIRED: &str = "auth.password_change_required";
pub const AUTH_FORBIDDEN: &str = "auth.forbidden";
pub const AUTH_BUSY: &str = "auth.busy";

pub const SETUP_INVALID_TOKEN: &str = "setup.invalid_token";
pub const SETUP_ALREADY_DONE: &str = "setup.already_done";
pub const INVITE_INVALID: &str = "invite.invalid";
pub const REGISTRATION_CLOSED: &str = "registration.closed";
pub const USERS_EMAIL_TAKEN: &str = "users.email_taken";
pub const USERS_USERNAME_TAKEN: &str = "users.username_taken";
pub const USERS_LAST_ADMIN: &str = "users.last_admin";
pub const USERS_CANNOT_DISABLE_SELF: &str = "users.cannot_disable_self";

/// `/oauth/token`: a code that is unknown, used, expired or fails PKCE (400); a refresh token that does not work
/// (401).
pub const OAUTH_INVALID_GRANT: &str = "oauth.invalid_grant";
/// `/oauth/token`: a `client_id` other than [`CLIENT_ID`](crate::CLIENT_ID).
pub const OAUTH_INVALID_CLIENT: &str = "oauth.invalid_client";
/// `/oauth/token`: a `grant_type` other than `authorization_code` or `refresh_token`.
pub const OAUTH_UNSUPPORTED_GRANT_TYPE: &str = "oauth.unsupported_grant_type";

/// A change to a revoked device.
pub const DEVICES_REVOKED: &str = "devices.revoked";

/// A map call (or a session) for a local game whose mapping is gone; the desktop resolves the game again.
pub const GAMES_NOT_MAPPED: &str = "games.not_mapped";

/// The SGDB proxy is off.
pub const SGDB_DISABLED: &str = "sgdb.disabled";
/// The global upstream limit would make the request wait over 5 s; `Retry-After`.
pub const SGDB_BUSY: &str = "sgdb.busy";
/// SGDB did not answer, or answered with an error.
pub const SGDB_UPSTREAM_FAILED: &str = "sgdb.upstream_failed";

// The codes of one batch item (`games:resolve`, `:map`, `sessions:batch`).

/// SGDB does not know the ID.
pub const GAMES_SGDB_UNKNOWN: &str = "games.sgdb_unknown";
/// An imported offset outside 0 to [`MAX_IMPORTED_OFFSET_SECONDS`](crate::MAX_IMPORTED_OFFSET_SECONDS).
pub const GAMES_OFFSET_OUT_OF_RANGE: &str = "games.offset_out_of_range";
/// `ended_at` is not after `started_at`.
pub const SESSIONS_INVALID_RANGE: &str = "sessions.invalid_range";
/// `ended_at` is more than [`SESSION_FUTURE_SLACK_SECONDS`](crate::SESSION_FUTURE_SLACK_SECONDS) ahead.
pub const SESSIONS_IN_FUTURE: &str = "sessions.in_future";
/// `started_at` is before [`SESSION_MIN_STARTED_AT`](crate::SESSION_MIN_STARTED_AT).
pub const SESSIONS_TOO_OLD: &str = "sessions.too_old";
/// The session is longer than [`SESSION_MAX_SECONDS`](crate::SESSION_MAX_SECONDS).
pub const SESSIONS_TOO_LONG: &str = "sessions.too_long";

// The field codes in the `details` of `validation.failed`, as used from M6 on. Also a batch item code.

pub const VALIDATION_REQUIRED: &str = "validation.required";
/// The body (or a batch item) is not JSON of the expected shape.
pub const VALIDATION_INVALID_BODY: &str = "validation.invalid_body";
pub const VALIDATION_OUT_OF_RANGE: &str = "validation.out_of_range";
/// A `tz` that is not an IANA zone.
pub const VALIDATION_TIME_ZONE_UNKNOWN: &str = "validation.time_zone_unknown";
