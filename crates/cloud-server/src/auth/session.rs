//! Web sessions ([ADR 0038]): the rows in `auth_sessions`, the cookie, the sliding expiry and revocation.
//!
//! [ADR 0038]: ../../../../docs/decisions/0038-web-sessions-csrf-and-permission-checks.md

use std::net::IpAddr;

use axum::http::{HeaderMap, HeaderValue, header};
use sqlx::{PgConnection, PgPool, Row};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{
    api::types::{SessionInfo, User},
    auth::token::{self, SessionToken},
    users,
};

/// The sliding lifetime of a web session.
pub const SESSION_LIFETIME: Duration = Duration::days(30);
/// `last_used_at`, `last_ip` and `expires_at` are written at most this often per session.
pub const TOUCH_INTERVAL: Duration = Duration::minutes(5);
/// `user_agent` is cut to this many bytes.
pub const USER_AGENT_MAX_BYTES: usize = 256;

/// The cookie over TLS. `__Host-` makes the browser insist on `Secure`, `Path=/` and no `Domain`.
pub const COOKIE_NAME_TLS: &str = "__Host-gtt_session";
/// The cookie over plain HTTP ([ADR 0003]).
///
/// [ADR 0003]: ../../../../docs/decisions/0003-plain-http-allowed.md
pub const COOKIE_NAME_PLAIN: &str = "gtt_session";

/// The cookie name that matches the request's TLS status. The server reads only this one.
pub fn cookie_name(tls: bool) -> &'static str {
    if tls {
        COOKIE_NAME_TLS
    } else {
        COOKIE_NAME_PLAIN
    }
}

/// A `Set-Cookie` value for the session cookie. `max_age_secs = 0` clears it.
pub fn cookie(tls: bool, value: &str, max_age_secs: i64) -> HeaderValue {
    let secure = if tls { "; Secure" } else { "" };
    let text = format!(
        "{}={value}; HttpOnly; SameSite=Lax; Path=/; Max-Age={}{secure}",
        cookie_name(tls),
        max_age_secs.max(0),
    );
    // The name is fixed, and a token is UUID and base64url characters: always a valid header value.
    HeaderValue::try_from(text).expect("a session cookie is a valid header value")
}

/// The `Set-Cookie` value that removes the session cookie.
pub fn clear_cookie(tls: bool) -> HeaderValue {
    cookie(tls, "", 0)
}

/// The cookie for `token`, valid until `expires_at`.
pub fn cookie_until(tls: bool, token: &SessionToken, expires_at: OffsetDateTime) -> HeaderValue {
    let remaining = (expires_at - OffsetDateTime::now_utc()).whole_seconds();
    cookie(tls, &token.encode(), remaining)
}

/// The value of the session cookie named for `tls`, from every `Cookie` header. The first one wins.
pub fn read_cookie(headers: &HeaderMap, tls: bool) -> Option<String> {
    let name = cookie_name(tls);
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.trim().to_owned())
}

/// Cuts a `User-Agent` to [`USER_AGENT_MAX_BYTES`] at a character boundary. Not UTF-8: lossy.
pub fn user_agent(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::USER_AGENT)?;
    let text = String::from_utf8_lossy(raw.as_bytes());
    let mut end = text.len().min(USER_AGENT_MAX_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Some(text[..end].to_owned())
}

/// Creates a web session for `user_id`. Returns its token and expiry.
pub async fn create(
    conn: &mut PgConnection,
    user_id: Uuid,
    ip: Option<IpAddr>,
    user_agent: Option<&str>,
) -> Result<(SessionToken, OffsetDateTime), sqlx::Error> {
    let token = SessionToken::generate();
    let expires_at: OffsetDateTime = sqlx::query_scalar(
        "INSERT INTO auth_sessions
            (id, user_id, session_type, token_hash, expires_at, last_used_at, last_ip, user_agent, created_at)
         VALUES ($1, $2, 'web', $3, now() + make_interval(secs => $4), now(), $5::inet, $6, now())
         RETURNING expires_at",
    )
    .bind(token.id)
    .bind(user_id)
    .bind(token.secret_hash())
    .bind(SESSION_LIFETIME.as_seconds_f64())
    .bind(ip.map(|ip| ip.to_string()))
    .bind(user_agent)
    .fetch_one(&mut *conn)
    .await?;
    Ok((token, expires_at))
}

/// A valid session and its user.
#[derive(Debug, Clone)]
pub struct Authenticated {
    pub session_id: Uuid,
    pub user: User,
}

/// Looks the token up: one query over the session, the user and the user's roles and permissions. `None` unless the
/// session is a web session, not revoked, not expired, its user is active and the secret's hash matches (compared in
/// constant time).
pub async fn authenticate(
    pool: &PgPool,
    token: &SessionToken,
) -> Result<Option<Authenticated>, sqlx::Error> {
    const SQL: &str = concat!(
        "SELECT s.token_hash, ",
        users::user_columns!(),
        " FROM auth_sessions s JOIN users u ON u.id = s.user_id
         WHERE s.id = $1
           AND s.session_type = 'web'
           AND s.revoked_at IS NULL
           AND s.expires_at > now()
           AND u.is_active"
    );
    let Some(row) = sqlx::query(SQL).bind(token.id).fetch_optional(pool).await? else {
        return Ok(None);
    };
    let stored: Option<String> = row.try_get("token_hash")?;
    let matches = stored.is_some_and(|stored| token::hashes_equal(&stored, &token.secret_hash()));
    if !matches {
        return Ok(None);
    }
    Ok(Some(Authenticated {
        session_id: token.id,
        user: users::user_from_row(&row)?,
    }))
}

/// Moves the sliding expiry and records the use, unless that happened less than [`TOUCH_INTERVAL`] ago. Returns the
/// new expiry when the row was written: the caller then sends the cookie again.
pub async fn touch(
    pool: &PgPool,
    session_id: Uuid,
    ip: Option<IpAddr>,
) -> Result<Option<OffsetDateTime>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE auth_sessions
         SET last_used_at = now(), last_ip = $2::inet, expires_at = now() + make_interval(secs => $3)
         WHERE id = $1
           AND revoked_at IS NULL
           AND (last_used_at IS NULL OR last_used_at < now() - make_interval(secs => $4))
         RETURNING expires_at",
    )
    .bind(session_id)
    .bind(ip.map(|ip| ip.to_string()))
    .bind(SESSION_LIFETIME.as_seconds_f64())
    .bind(TOUCH_INTERVAL.as_seconds_f64())
    .fetch_optional(pool)
    .await
}

/// Revokes one session of `user_id`. `false` when it is not theirs, not a web session, or already revoked or expired.
pub async fn revoke_own(
    conn: &mut PgConnection,
    user_id: Uuid,
    session_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE auth_sessions SET revoked_at = now()
         WHERE id = $1 AND user_id = $2 AND session_type = 'web' AND revoked_at IS NULL AND expires_at > now()",
    )
    .bind(session_id)
    .bind(user_id)
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Revokes every session of the user but `keep`: after a password change.
pub async fn revoke_others(
    conn: &mut PgConnection,
    user_id: Uuid,
    keep: Uuid,
) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE auth_sessions SET revoked_at = now() WHERE user_id = $1 AND id <> $2 AND revoked_at IS NULL",
    )
    .bind(user_id)
    .bind(keep)
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected())
}

/// Revokes every session of the user, web and device: when an admin disables the user or resets the password.
pub async fn revoke_all(conn: &mut PgConnection, user_id: Uuid) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE auth_sessions SET revoked_at = now() WHERE user_id = $1 AND revoked_at IS NULL",
    )
    .bind(user_id)
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected())
}

/// The user's web sessions that still work, newest first.
pub async fn list(
    pool: &PgPool,
    user_id: Uuid,
    current: Uuid,
) -> Result<Vec<SessionInfo>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id, created_at, last_used_at, host(last_ip) AS last_ip, user_agent, expires_at
         FROM auth_sessions
         WHERE user_id = $1 AND session_type = 'web' AND revoked_at IS NULL AND expires_at > now()
         ORDER BY created_at DESC, id DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let id: Uuid = row.try_get("id")?;
            Ok(SessionInfo {
                id,
                current: id == current,
                created_at: row.try_get("created_at")?,
                last_used_at: row.try_get("last_used_at")?,
                last_ip: row.try_get("last_ip")?,
                user_agent: row.try_get("user_agent")?,
                expires_at: row.try_get("expires_at")?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plain_http_cookie_has_no_secure_flag() {
        let value = cookie(false, "abc.def", 2_592_000);
        assert_eq!(
            value.to_str().unwrap(),
            "gtt_session=abc.def; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000"
        );
    }

    #[test]
    fn the_tls_cookie_is_host_prefixed_and_secure() {
        let value = cookie(true, "abc.def", 60);
        assert_eq!(
            value.to_str().unwrap(),
            "__Host-gtt_session=abc.def; HttpOnly; SameSite=Lax; Path=/; Max-Age=60; Secure"
        );
    }

    #[test]
    fn clearing_sets_max_age_zero() {
        assert_eq!(
            clear_cookie(false).to_str().unwrap(),
            "gtt_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0"
        );
        assert!(
            clear_cookie(true)
                .to_str()
                .unwrap()
                .starts_with("__Host-gtt_session=;")
        );
        // A negative remaining time is clamped.
        assert!(
            cookie(false, "x", -5)
                .to_str()
                .unwrap()
                .contains("Max-Age=0")
        );
    }

    #[test]
    fn only_the_cookie_for_the_tls_status_is_read() {
        let mut headers = HeaderMap::new();
        headers.append(
            header::COOKIE,
            HeaderValue::from_static("a=1; __Host-gtt_session=tls"),
        );
        headers.append(
            header::COOKIE,
            HeaderValue::from_static("gtt_session=plain; gtt_session=second"),
        );
        assert_eq!(read_cookie(&headers, true).as_deref(), Some("tls"));
        assert_eq!(read_cookie(&headers, false).as_deref(), Some("plain"));
        assert_eq!(read_cookie(&HeaderMap::new(), false), None);
    }

    #[test]
    fn the_user_agent_is_cut_at_a_character_boundary() {
        let mut headers = HeaderMap::new();
        assert_eq!(user_agent(&headers), None);
        let long = format!("{}é", "a".repeat(255));
        headers.insert(
            header::USER_AGENT,
            HeaderValue::from_bytes(long.as_bytes()).unwrap(),
        );
        assert_eq!(user_agent(&headers).unwrap(), "a".repeat(255));
        headers.insert(header::USER_AGENT, HeaderValue::from_static("Firefox"));
        assert_eq!(user_agent(&headers).unwrap(), "Firefox");
    }
}
