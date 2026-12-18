//! `GET /api/v1/sgdb/search?term=` and `GET /api/v1/sgdb/games/{sgdb_id}` ([ADR 0046]): the SGDB proxy for the web UI
//! and the desktop, by cookie or bearer token ([`AuthAny`]). Never unauthenticated, so the server is no open proxy for
//! the admin's key.
//!
//! - Without a server key: `404 sgdb.disabled` (after the auth check).
//! - 30 requests a minute per user, burst 10, cache hits included: `429 rate_limited`.
//! - `term`: 1 to 100 characters after trim, no control characters. Missing or blank is `validation.required`, too
//!   long `validation.out_of_range`, a control character `validation.invalid_body`.
//! - `sgdb_id`: a decimal ID from 1 to `MAX_SGDB_ID`. Anything else names no game: `404 not_found`, without an upstream
//!   request. An ID that SGDB does not know is `404 not_found` too.
//!
//! The cache, single-flight and the upstream limit are in [`crate::sgdb_proxy`].
//!
//! [ADR 0046]: ../../../../docs/decisions/0046-sgdb-proxy-search-and-game-lookup-in-m6.md

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, RawQuery, State},
};
use protocol::{SGDB_TERM_MAX_CHARS, SgdbGame};

use crate::{
    AppState,
    auth::AuthAny,
    error::{ApiError, FieldError},
    sgdb_proxy::SgdbProxy,
};

/// The proxy, after the per-user limit; `sgdb.disabled` without a key.
fn proxy(state: &AppState, caller: &AuthAny) -> Result<Arc<SgdbProxy>, ApiError> {
    let proxy = state.sgdb().cloned().ok_or(ApiError::SgdbDisabled)?;
    state.limits().check_sgdb(caller.user().id)?;
    Ok(proxy)
}

/// The checked `term` of the query string.
fn term(query: Option<&str>) -> Result<String, ApiError> {
    let term = query
        .map(|query| {
            url::form_urlencoded::parse(query.as_bytes())
                .find(|(key, _)| key == "term")
                .map(|(_, value)| value.into_owned())
        })
        .unwrap_or_default()
        .unwrap_or_default();
    let term = term.trim();
    if term.is_empty() {
        return Err(ApiError::field("term", FieldError::Required));
    }
    if term.chars().count() > SGDB_TERM_MAX_CHARS {
        return Err(ApiError::field("term", FieldError::OutOfRange));
    }
    if term.chars().any(char::is_control) {
        return Err(ApiError::field("term", FieldError::InvalidBody));
    }
    Ok(term.to_owned())
}

/// `GET /api/v1/sgdb/search?term=`: SGDB's games for a name.
pub async fn search(
    State(state): State<AppState>,
    caller: AuthAny,
    RawQuery(query): RawQuery,
) -> Result<Json<Vec<SgdbGame>>, ApiError> {
    let proxy = proxy(&state, &caller)?;
    let term = term(query.as_deref())?;
    Ok(Json(proxy.search(&term).await?))
}

/// `GET /api/v1/sgdb/games/{sgdb_id}`: one SGDB game.
pub async fn game(
    State(state): State<AppState>,
    caller: AuthAny,
    Path(id): Path<String>,
) -> Result<Json<SgdbGame>, ApiError> {
    let proxy = proxy(&state, &caller)?;
    // Digits only: `+5` or ` 5` name no game either.
    let id = id
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| id.parse::<u64>().ok())
        .flatten()
        .ok_or(ApiError::NotFound)?;
    Ok(Json(proxy.game(id).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_term_is_trimmed_and_checked() {
        assert_eq!(term(Some("term=%20Hades%20")).unwrap(), "Hades");
        assert_eq!(term(Some("x=1&term=a+b")).unwrap(), "a b");
        let code = |query: Option<&str>| match term(query) {
            Err(ApiError::Validation(fields)) => fields["term"],
            other => panic!("{other:?}"),
        };
        assert_eq!(code(None), FieldError::Required);
        assert_eq!(code(Some("other=1")), FieldError::Required);
        assert_eq!(code(Some("term=%20%20")), FieldError::Required);
        assert_eq!(
            code(Some(&format!("term={}", "é".repeat(101)))),
            FieldError::OutOfRange
        );
        assert!(term(Some(&format!("term={}", "é".repeat(100)))).is_ok());
        assert_eq!(code(Some("term=a%07b")), FieldError::InvalidBody);
    }
}
