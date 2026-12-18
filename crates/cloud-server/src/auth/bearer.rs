//! Bearer auth for paired desktops ([ADR 0043]): `Authorization: Bearer <session_id>.<secret>`.
//!
//! One query checks the session (`session_type = 'device'`, not revoked, not expired), the access token's hash (in
//! constant time) and expiry, the device (not revoked) and the user (active). An access token whose hash matches but
//! whose 15 minutes are over is [`BearerOutcome::Expired`] (`401 auth.token_expired`, so the desktop refreshes);
//! every other failure is [`BearerOutcome::Invalid`] (`401 auth.unauthenticated`).
//!
//! The session's `last_used_at` and `last_ip` and the device's `last_seen` are written at most every
//! [`TOUCH_INTERVAL`], by one conditional statement ([`touch`]). A bearer request never slides the session's expiry:
//! only a refresh does.
//!
//! [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md

use std::net::IpAddr;

use axum::http::{HeaderMap, header};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::{
    api::types::User,
    auth::{
        session::TOUCH_INTERVAL,
        token::{self, SessionToken},
    },
    users,
};

/// The raw token of an `Authorization: Bearer …` header, if the request has one. The scheme is case-insensitive
/// (RFC 7235). A request with several `Authorization` headers has none.
pub fn read_bearer(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    let value = value.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim())
        .filter(|token| !token.is_empty())
}

/// `true` when the request carries an `Authorization` header with the `Bearer` scheme, valid or not.
pub fn has_bearer(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::AUTHORIZATION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| {
            value
                .split_once(' ')
                .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        })
}

/// A valid bearer token: its session, device and user.
#[derive(Debug, Clone)]
pub struct DeviceUser {
    pub session_id: Uuid,
    pub device_id: Uuid,
    pub user: User,
}

/// What [`authenticate`] found.
#[derive(Debug, Clone)]
pub enum BearerOutcome {
    Valid(DeviceUser),
    /// The token was right, but the access token's 15 minutes are over.
    Expired,
    /// Anything else: a malformed token, an unknown, revoked or expired session, a wrong secret, a revoked device, a
    /// disabled user.
    Invalid,
}

/// Checks a bearer token. See the module docs.
pub async fn authenticate(pool: &PgPool, raw: &str) -> Result<BearerOutcome, sqlx::Error> {
    let Some(token) = SessionToken::parse(raw) else {
        return Ok(BearerOutcome::Invalid);
    };
    const SQL: &str = concat!(
        "SELECT s.token_hash, s.device_id, (s.access_expires_at > now()) AS access_valid, ",
        users::user_columns!(),
        " FROM auth_sessions s
         JOIN users u ON u.id = s.user_id
         JOIN devices d ON d.id = s.device_id
         WHERE s.id = $1
           AND s.session_type = 'device'
           AND s.revoked_at IS NULL
           AND s.expires_at > now()
           AND d.revoked_at IS NULL
           AND d.user_id = s.user_id
           AND u.is_active"
    );
    let Some(row) = sqlx::query(SQL).bind(token.id).fetch_optional(pool).await? else {
        return Ok(BearerOutcome::Invalid);
    };
    let stored: Option<String> = row.try_get("token_hash")?;
    let matches = stored.is_some_and(|stored| token::hashes_equal(&stored, &token.secret_hash()));
    if !matches {
        return Ok(BearerOutcome::Invalid);
    }
    let access_valid: Option<bool> = row.try_get("access_valid")?;
    if access_valid != Some(true) {
        return Ok(BearerOutcome::Expired);
    }
    Ok(BearerOutcome::Valid(DeviceUser {
        session_id: token.id,
        device_id: row.try_get("device_id")?,
        user: users::user_from_row(&row)?,
    }))
}

/// Records the use of a device session, unless that happened less than [`TOUCH_INTERVAL`] ago: the session's
/// `last_used_at` and `last_ip`, and the device's `last_seen`, in one statement. `true` when it wrote.
pub async fn touch(
    pool: &PgPool,
    session_id: Uuid,
    ip: Option<IpAddr>,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "WITH touched AS (
             UPDATE auth_sessions
             SET last_used_at = now(), last_ip = $2::inet
             WHERE id = $1
               AND revoked_at IS NULL
               AND (last_used_at IS NULL OR last_used_at < now() - make_interval(secs => $3))
             RETURNING device_id
         )
         UPDATE devices SET last_seen = now() FROM touched WHERE devices.id = touched.device_id",
    )
    .bind(session_id)
    .bind(ip.map(|ip| ip.to_string()))
    .bind(TOUCH_INTERVAL.as_seconds_f64())
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn headers(values: &[&'static str]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for value in values {
            map.append(header::AUTHORIZATION, HeaderValue::from_static(value));
        }
        map
    }

    #[test]
    fn the_bearer_token_is_read_from_one_authorization_header() {
        assert_eq!(read_bearer(&headers(&["Bearer abc.def"])), Some("abc.def"));
        assert_eq!(read_bearer(&headers(&["bearer abc"])), Some("abc"));
        assert_eq!(read_bearer(&headers(&["BEARER abc"])), Some("abc"));
        assert_eq!(read_bearer(&headers(&[])), None);
        assert_eq!(read_bearer(&headers(&["Basic abc"])), None);
        assert_eq!(read_bearer(&headers(&["Bearer"])), None);
        assert_eq!(read_bearer(&headers(&["Bearer "])), None);
        assert_eq!(read_bearer(&headers(&["Bearer a", "Bearer b"])), None);

        assert!(has_bearer(&headers(&["Bearer x"])));
        assert!(has_bearer(&headers(&["bearer "])));
        assert!(!has_bearer(&headers(&["Basic x"])));
        assert!(!has_bearer(&headers(&[])));
    }
}
