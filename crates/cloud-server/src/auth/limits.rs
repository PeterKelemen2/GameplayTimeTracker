//! The hook points for the login, setup and registration rate limits of [ADR 0039].
//!
//! The handlers call these functions before any password hashing starts, and report the outcome of a login after it.
//! They allow everything for now; the rate limiter fills them in. Keep the call sites where they are: the order
//! "limit, then hash" is what makes a flood cheap to refuse.
//!
//! [ADR 0039]: ../../../../docs/decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md

use crate::{AppState, error::ApiError, request_context::RequestContext};

/// Called before a login attempt is processed, with the normalized email. `Err` (for example
/// [`ApiError::RateLimited`]) refuses the attempt before any hashing. It may also wait (the per-email delay).
pub async fn before_login(
    _state: &AppState,
    _context: &RequestContext,
    _email: &str,
) -> Result<(), ApiError> {
    Ok(())
}

/// How a login attempt ended, for the failure counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginOutcome {
    /// The credentials were right: clears the `(email, IP)` counter.
    Succeeded,
    /// Wrong credentials, an unknown email or a disabled account: counts as a failure.
    Failed,
    /// The attempt did not get to check the credentials (`auth.busy`, an internal error): counts as nothing.
    NotChecked,
}

/// Called after a login attempt, with its outcome.
pub fn after_login(
    _state: &AppState,
    _context: &RequestContext,
    _email: &str,
    _outcome: LoginOutcome,
) {
}

/// Called before a setup request or (later) an invite redemption or registration is processed, before any hashing.
pub async fn before_account_creation(
    _state: &AppState,
    _context: &RequestContext,
) -> Result<(), ApiError> {
    Ok(())
}
