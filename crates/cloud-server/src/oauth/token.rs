//! `POST /oauth/token` ([ADR 0043]): the code exchange and the refresh rotation.
//!
//! A JSON body, answered in the API's error shape, with `Cache-Control: no-store` ([`crate::hardening`]). It is not
//! under `/api/`, so there is no CSRF check, and it never reads cookies. `grant_type` is read first, so an unknown one
//! is `400 oauth.unsupported_grant_type` and not a body error. The per-IP limit (30 in 5 minutes) runs before the body
//! is read.
//!
//! **Code exchange.** The code is consumed by one conditional `UPDATE … RETURNING`, inside the transaction that then
//! creates the device and its session, so a second exchange of the same code waits for the row lock and then finds
//! the `session_id` that the first one wrote. A used code that comes back revokes that session and its device
//! (`device.code_reuse`). A wrong `redirect_uri` or verifier leaves the code used.
//!
//! **Refresh.** The flow of [cloud-schema.md § Token format]: the current hash rotates by compare-and-swap, and the
//! new pair goes into the encrypted grace row in the same transaction ([`super::grace`]). A swap that changes no row
//! lost to a concurrent refresh with the same token: the session is read again and handled as a retry, so both
//! callers get the same pair. The previous hash within 2 minutes returns the pair from the grace row; later, it is a
//! replay that revokes the session and its device (`device.token_replay`). Any other secret is `401` and revokes
//! nothing.
//!
//! [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
//! [cloud-schema.md § Token format]: ../../../../docs/data/cloud-schema.md#token-format

use axum::{
    Json,
    body::Bytes,
    extract::{FromRequest, Request, State},
};
use protocol::{
    ACCESS_TOKEN_LIFETIME_SECS, CLIENT_ID, DEVICE_SESSION_DAYS, Platform, REFRESH_GRACE_SECS,
    SecretToken, TOKEN_TYPE, TokenRequest, TokenResponse, TokenUser,
};
use serde_json::{Value, json};
use sqlx::{PgConnection, Row};
use subtle::ConstantTimeEq;
use time::OffsetDateTime;
use uuid::Uuid;

use super::{grace, is_valid_client_version, is_valid_verifier, pkce_matches};
use crate::{
    AppState, api, audit,
    auth::{
        session,
        token::{self, SessionToken, hash_hex, random_token},
    },
    devices,
    error::{ApiError, FieldError, FieldErrors},
    request_context::RequestContext,
};

fn access_lifetime_secs() -> f64 {
    f64::from(ACCESS_TOKEN_LIFETIME_SECS)
}

fn session_lifetime_secs() -> f64 {
    f64::from(DEVICE_SESSION_DAYS) * 86_400.0
}

/// The handler. See the module docs.
pub async fn token(
    State(state): State<AppState>,
    context: RequestContext,
    request: Request,
) -> Result<Json<TokenResponse>, ApiError> {
    state.limits().check_token(context.client_ip)?;
    let user_agent = session::user_agent(request.headers());
    let bytes = Bytes::from_request(request, &state)
        .await
        .map_err(api::body_rejection)?;
    let request = parse(&bytes)?;
    let response = match request {
        TokenRequest::AuthorizationCode {
            client_id,
            code,
            code_verifier,
            redirect_uri,
            platform,
            client_version,
            previous_device_id,
        } => {
            check_client(&client_id)?;
            exchange_code(
                &state,
                context,
                user_agent.as_deref(),
                Exchange {
                    code,
                    code_verifier,
                    redirect_uri,
                    platform,
                    client_version,
                    previous_device_id,
                },
            )
            .await?
        }
        TokenRequest::RefreshToken {
            client_id,
            refresh_token,
        } => {
            check_client(&client_id)?;
            refresh(&state, context, &refresh_token).await?
        }
    };
    Ok(Json(response))
}

/// Reads `grant_type` first, then the body of that grant.
fn parse(bytes: &[u8]) -> Result<TokenRequest, ApiError> {
    let invalid_body = || ApiError::field("body", FieldError::InvalidBody);
    let value: Value = serde_json::from_slice(bytes).map_err(|_| invalid_body())?;
    match value.get("grant_type") {
        Some(Value::String(grant)) if grant == "authorization_code" || grant == "refresh_token" => {
        }
        Some(_) => return Err(ApiError::UnsupportedGrantType),
        None if value.is_object() => {
            return Err(ApiError::field("grant_type", FieldError::Required));
        }
        None => return Err(invalid_body()),
    }
    serde_json::from_value(value).map_err(|_| invalid_body())
}

fn check_client(client_id: &str) -> Result<(), ApiError> {
    if client_id == CLIENT_ID {
        Ok(())
    } else {
        Err(ApiError::InvalidClient)
    }
}

/// The fields of an `authorization_code` grant.
struct Exchange {
    code: SecretToken,
    code_verifier: SecretToken,
    redirect_uri: String,
    platform: Option<Platform>,
    client_version: Option<String>,
    previous_device_id: Option<Uuid>,
}

/// A new session's tokens.
struct NewTokens {
    session_id: Uuid,
    access_secret: String,
    refresh_secret: String,
}

impl NewTokens {
    /// New secrets for a new session, or for `session_id` at a rotation.
    fn generate(session_id: Option<Uuid>) -> Self {
        Self {
            session_id: session_id.unwrap_or_else(Uuid::now_v7),
            access_secret: random_token(),
            refresh_secret: random_token(),
        }
    }

    fn access_token(&self) -> String {
        format!("{}.{}", self.session_id.hyphenated(), self.access_secret)
    }

    fn refresh_token(&self) -> String {
        format!("{}.{}", self.session_id.hyphenated(), self.refresh_secret)
    }
}

fn response(
    access_token: String,
    refresh_token: String,
    expires_in: u32,
    device_id: Uuid,
    user: TokenUser,
) -> TokenResponse {
    TokenResponse {
        access_token: SecretToken::new(access_token),
        token_type: TOKEN_TYPE.to_owned(),
        expires_in,
        refresh_token: SecretToken::new(refresh_token),
        device_id,
        user,
    }
}

/// The `authorization_code` grant: steps 1 to 5 of [ADR 0043].
///
/// [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
async fn exchange_code(
    state: &AppState,
    context: RequestContext,
    user_agent: Option<&str>,
    exchange: Exchange,
) -> Result<TokenResponse, ApiError> {
    let mut errors = FieldErrors::new();
    if !is_valid_verifier(exchange.code_verifier.expose()) {
        errors.insert("code_verifier", FieldError::InvalidBody);
    }
    if exchange
        .client_version
        .as_deref()
        .is_some_and(|version| !is_valid_client_version(version))
    {
        errors.insert("client_version", FieldError::InvalidBody);
    }
    if !errors.is_empty() {
        return Err(ApiError::Validation(errors));
    }
    let code_hash = hash_hex(exchange.code.expose());

    let mut tx = state.db().begin().await?;
    // Step 1: consume the code. The row stays locked until the transaction ends.
    let consumed = sqlx::query(
        "UPDATE oauth_authorization_codes c SET used_at = now()
         FROM users u
         WHERE c.code_hash = $1 AND c.used_at IS NULL AND c.expires_at > now() AND u.id = c.user_id
         RETURNING c.user_id, c.device_name, c.redirect_uri, c.code_challenge, u.is_active, u.username, u.display_name",
    )
    .bind(&code_hash)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = consumed else {
        tx.rollback().await?;
        // Step 2: a used code that comes back.
        handle_reuse(state, context, &code_hash).await?;
        return Err(ApiError::InvalidCode);
    };
    let user_id: Uuid = row.try_get("user_id")?;
    let device_name: String = row.try_get("device_name")?;
    let redirect_uri: String = row.try_get("redirect_uri")?;
    let challenge: String = row.try_get("code_challenge")?;
    let is_active: bool = row.try_get("is_active")?;

    // Step 3: the redirect and the verifier, in constant time. A failure leaves the code used.
    let same_redirect: bool = redirect_uri
        .as_bytes()
        .ct_eq(exchange.redirect_uri.as_bytes())
        .into();
    let pkce = pkce_matches(exchange.code_verifier.expose(), &challenge);
    if !(same_redirect & pkce) || !is_active {
        tx.commit().await?;
        return Err(ApiError::InvalidCode);
    }

    // Step 4: the device, its session, the code's session ID, the succession and the audit entry.
    let device_id = devices::create(
        &mut tx,
        user_id,
        &device_name,
        exchange.platform,
        exchange.client_version.as_deref(),
    )
    .await?;
    let tokens = NewTokens::generate(None);
    insert_device_session(&mut tx, user_id, device_id, &tokens, context, user_agent).await?;
    sqlx::query("UPDATE oauth_authorization_codes SET session_id = $2 WHERE code_hash = $1")
        .bind(&code_hash)
        .bind(tokens.session_id)
        .execute(&mut *tx)
        .await?;
    let succeeded = match exchange.previous_device_id {
        Some(previous) => devices::succeed(&mut tx, user_id, previous, device_id)
            .await?
            .then_some(previous),
        None => None,
    };
    let mut details = json!({
        "name": device_name,
        "platform": exchange.platform.map(Platform::as_str),
        "client_version": exchange.client_version,
    });
    if let Some(previous) = succeeded {
        details["previous_device_id"] = json!(previous);
    }
    audit::record(
        &mut tx,
        audit::Entry {
            actor_user_id: Some(user_id),
            action: "device.pair",
            target: Some(("device", device_id)),
            details: Some(details),
            ip: context.client_ip,
        },
    )
    .await?;
    tx.commit().await?;

    // Step 5.
    Ok(response(
        tokens.access_token(),
        tokens.refresh_token(),
        ACCESS_TOKEN_LIFETIME_SECS,
        device_id,
        TokenUser {
            id: user_id,
            username: row.try_get("username")?,
            display_name: row.try_get("display_name")?,
        },
    ))
}

async fn insert_device_session(
    conn: &mut PgConnection,
    user_id: Uuid,
    device_id: Uuid,
    tokens: &NewTokens,
    context: RequestContext,
    user_agent: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO auth_sessions
            (id, user_id, device_id, session_type, token_hash, access_expires_at, refresh_token_hash, expires_at,
             last_used_at, last_ip, user_agent, created_at)
         VALUES ($1, $2, $3, 'device', $4, now() + make_interval(secs => $5), $6, now() + make_interval(secs => $7),
                 now(), $8::inet, $9, now())",
    )
    .bind(tokens.session_id)
    .bind(user_id)
    .bind(device_id)
    .bind(hash_hex(&tokens.access_secret))
    .bind(access_lifetime_secs())
    .bind(hash_hex(&tokens.refresh_secret))
    .bind(session_lifetime_secs())
    .bind(context.client_ip.map(|ip| ip.to_string()))
    .bind(user_agent)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// A code that is not usable: when its row exists and was used, revokes the session that the first exchange created
/// and that session's device, and writes `device.code_reuse` (RFC 6749 §4.1.2). An unknown or merely expired code
/// changes nothing.
async fn handle_reuse(
    state: &AppState,
    context: RequestContext,
    code_hash: &str,
) -> Result<(), ApiError> {
    let mut tx = state.db().begin().await?;
    let row = sqlx::query(
        "SELECT user_id, session_id FROM oauth_authorization_codes
         WHERE code_hash = $1 AND used_at IS NOT NULL FOR UPDATE",
    )
    .bind(code_hash)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Ok(());
    };
    let user_id: Uuid = row.try_get("user_id")?;
    let session_id: Option<Uuid> = row.try_get("session_id")?;
    let mut device_id = None;
    if let Some(session_id) = session_id {
        device_id = revoke_device_session(&mut tx, session_id).await?;
    }
    tracing::warn!(%user_id, ?session_id, "an authorization code was used again; its session is revoked");
    audit::record(
        &mut tx,
        audit::Entry {
            actor_user_id: None,
            action: "device.code_reuse",
            target: device_id.map(|id| ("device", id)),
            details: Some(json!({ "user_id": user_id, "session_id": session_id })),
            ip: context.client_ip,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Revokes a device session and its device. Returns the device.
async fn revoke_device_session(
    conn: &mut PgConnection,
    session_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    let device_id: Option<Option<Uuid>> = sqlx::query_scalar(
        "UPDATE auth_sessions SET revoked_at = coalesce(revoked_at, now()) WHERE id = $1 RETURNING device_id",
    )
    .bind(session_id)
    .fetch_optional(&mut *conn)
    .await?;
    let device_id = device_id.flatten();
    if let Some(device_id) = device_id {
        devices::revoke(conn, device_id).await?;
    }
    Ok(device_id)
}

/// The state of a device session that a refresh needs.
struct RefreshSession {
    device_id: Uuid,
    refresh_hash: Option<String>,
    previous_hash: Option<String>,
    /// `refresh_rotated_at` is less than 2 minutes ago.
    in_grace: bool,
    user: TokenUser,
}

/// The session, if it can still be refreshed: a device session, not revoked or expired, its user active and its
/// device not revoked.
async fn load_refresh_session(
    conn: &mut PgConnection,
    session_id: Uuid,
) -> Result<Option<RefreshSession>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT s.device_id, s.refresh_token_hash, s.previous_refresh_token_hash,
                coalesce(s.refresh_rotated_at > now() - make_interval(secs => $2), false) AS in_grace,
                u.id AS user_id, u.username, u.display_name
         FROM auth_sessions s
         JOIN users u ON u.id = s.user_id
         JOIN devices d ON d.id = s.device_id
         WHERE s.id = $1
           AND s.session_type = 'device'
           AND s.revoked_at IS NULL
           AND s.expires_at > now()
           AND d.revoked_at IS NULL
           AND u.is_active",
    )
    .bind(session_id)
    .bind(f64::from(REFRESH_GRACE_SECS))
    .fetch_optional(&mut *conn)
    .await?;
    row.map(|row| {
        Ok(RefreshSession {
            device_id: row.try_get("device_id")?,
            refresh_hash: row.try_get("refresh_token_hash")?,
            previous_hash: row.try_get("previous_refresh_token_hash")?,
            in_grace: row.try_get("in_grace")?,
            user: TokenUser {
                id: row.try_get("user_id")?,
                username: row.try_get("username")?,
                display_name: row.try_get("display_name")?,
            },
        })
    })
    .transpose()
}

fn matches(stored: Option<&str>, presented: &str) -> bool {
    stored.is_some_and(|stored| token::hashes_equal(stored, presented))
}

/// The `refresh_token` grant. See the module docs.
async fn refresh(
    state: &AppState,
    context: RequestContext,
    refresh_token: &SecretToken,
) -> Result<TokenResponse, ApiError> {
    let Some(presented) = SessionToken::parse(refresh_token.expose()) else {
        return Err(ApiError::InvalidRefreshToken);
    };
    let presented_hash = presented.secret_hash();
    let mut conn = state.db().acquire().await?;
    let Some(session) = load_refresh_session(&mut conn, presented.id).await? else {
        return Err(ApiError::InvalidRefreshToken);
    };
    // Both comparisons run, whatever the first one says.
    let is_current = matches(session.refresh_hash.as_deref(), &presented_hash);
    let is_previous = matches(session.previous_hash.as_deref(), &presented_hash);
    drop(conn);

    if is_current {
        if let Some(response) =
            rotate(state, context, &presented, &presented_hash, &session).await?
        {
            return Ok(response);
        }
        // Another refresh with the same token won the swap: read the session again, and go on as for a retry.
        let mut conn = state.db().acquire().await?;
        let Some(session) = load_refresh_session(&mut conn, presented.id).await? else {
            return Err(ApiError::InvalidRefreshToken);
        };
        drop(conn);
        if !matches(session.previous_hash.as_deref(), &presented_hash) {
            return Err(ApiError::InvalidRefreshToken);
        }
        return retry_or_replay(state, context, &presented, &presented_hash, &session).await;
    }
    if is_previous {
        return retry_or_replay(state, context, &presented, &presented_hash, &session).await;
    }
    Err(ApiError::InvalidRefreshToken)
}

/// The compare-and-swap rotation and the grace row, in one transaction. `None` when the swap changed no row.
async fn rotate(
    state: &AppState,
    context: RequestContext,
    presented: &SessionToken,
    presented_hash: &str,
    session: &RefreshSession,
) -> Result<Option<TokenResponse>, ApiError> {
    let tokens = NewTokens::generate(Some(presented.id));
    let mut tx = state.db().begin().await?;
    let access_expires_at: Option<OffsetDateTime> = sqlx::query_scalar(
        "UPDATE auth_sessions
         SET refresh_token_hash = $3,
             previous_refresh_token_hash = $2,
             refresh_rotated_at = now(),
             token_hash = $4,
             access_expires_at = now() + make_interval(secs => $5),
             expires_at = now() + make_interval(secs => $6),
             last_used_at = now(),
             last_ip = $7::inet
         WHERE id = $1 AND refresh_token_hash = $2 AND revoked_at IS NULL
         RETURNING access_expires_at",
    )
    .bind(presented.id)
    .bind(presented_hash)
    .bind(hash_hex(&tokens.refresh_secret))
    .bind(hash_hex(&tokens.access_secret))
    .bind(access_lifetime_secs())
    .bind(session_lifetime_secs())
    .bind(context.client_ip.map(|ip| ip.to_string()))
    .fetch_optional(&mut *tx)
    .await?;
    let Some(access_expires_at) = access_expires_at else {
        tx.rollback().await?;
        return Ok(None);
    };
    let pair = grace::GracePair {
        access_token: tokens.access_token(),
        refresh_token: tokens.refresh_token(),
        access_expires_at_ms: unix_ms(access_expires_at),
    };
    let sealed = grace::seal(&presented.secret, presented.id, presented_hash, &pair);
    sqlx::query(
        "INSERT INTO oauth_refresh_grace (session_id, replaced_hash, nonce, ciphertext, expires_at, created_at)
         VALUES ($1, $2, $3, $4, now() + make_interval(secs => $5), now())
         ON CONFLICT (session_id) DO UPDATE
         SET replaced_hash = EXCLUDED.replaced_hash, nonce = EXCLUDED.nonce, ciphertext = EXCLUDED.ciphertext,
             expires_at = EXCLUDED.expires_at, created_at = EXCLUDED.created_at",
    )
    .bind(presented.id)
    .bind(presented_hash)
    .bind(sealed.nonce.as_slice())
    .bind(&sealed.ciphertext)
    .bind(f64::from(REFRESH_GRACE_SECS))
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE devices SET last_seen = now() WHERE id = $1")
        .bind(session.device_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Some(response(
        pair.access_token,
        pair.refresh_token,
        ACCESS_TOKEN_LIFETIME_SECS,
        session.device_id,
        session.user.clone(),
    )))
}

/// The previous refresh token came back: within the grace, the same pair again; later, a replay.
async fn retry_or_replay(
    state: &AppState,
    context: RequestContext,
    presented: &SessionToken,
    presented_hash: &str,
    session: &RefreshSession,
) -> Result<TokenResponse, ApiError> {
    if session.in_grace {
        let row = sqlx::query(
            "SELECT nonce, ciphertext FROM oauth_refresh_grace
             WHERE session_id = $1 AND replaced_hash = $2 AND expires_at > now()",
        )
        .bind(presented.id)
        .bind(presented_hash)
        .fetch_optional(state.db())
        .await?;
        let Some(row) = row else {
            return Err(ApiError::InvalidRefreshToken);
        };
        let nonce: Vec<u8> = row.try_get("nonce")?;
        let ciphertext: Vec<u8> = row.try_get("ciphertext")?;
        let pair = grace::open(
            &presented.secret,
            presented.id,
            presented_hash,
            &nonce,
            &ciphertext,
        )
        .ok_or(ApiError::InvalidRefreshToken)?;
        return Ok(pair_response(pair, session));
    }

    // A replay: the old token after its grace. Revoke the session and its device.
    let mut tx = state.db().begin().await?;
    let device_id = revoke_device_session(&mut tx, presented.id).await?;
    tracing::warn!(user_id = %session.user.id, session_id = %presented.id,
        "a replaced refresh token was used after its grace; the session is revoked");
    audit::record(
        &mut tx,
        audit::Entry {
            actor_user_id: None,
            action: "device.token_replay",
            target: device_id.map(|id| ("device", id)),
            details: Some(json!({ "user_id": session.user.id, "session_id": presented.id })),
            ip: context.client_ip,
        },
    )
    .await?;
    tx.commit().await?;
    Err(ApiError::InvalidRefreshToken)
}

fn unix_ms(time: OffsetDateTime) -> i64 {
    i64::try_from(time.unix_timestamp_nanos() / 1_000_000).unwrap_or(i64::MAX)
}

fn pair_response(pair: grace::GracePair, session: &RefreshSession) -> TokenResponse {
    let remaining_ms = pair.access_expires_at_ms - unix_ms(OffsetDateTime::now_utc());
    let expires_in = u32::try_from(remaining_ms.max(0) / 1000)
        .unwrap_or(ACCESS_TOKEN_LIFETIME_SECS)
        .min(ACCESS_TOKEN_LIFETIME_SECS);
    response(
        pair.access_token,
        pair.refresh_token,
        expires_in,
        session.device_id,
        session.user.clone(),
    )
}
