//! The first admin ([ADR 0037]): the env bootstrap and the setup token at startup, and the setup transaction behind
//! `POST /api/v1/setup`.
//!
//! [`at_startup`] runs inside the startup lock, after the migrations (`crate::db::prepare`). [`complete_setup`] runs
//! per request. Both take [`BOOTSTRAP_LOCK_KEY`] as a transaction-level advisory lock and check that no user exists
//! inside that transaction, so at most one first admin is ever created, whatever runs at the same time.
//!
//! [ADR 0037]: ../../../docs/decisions/0037-accounts-passwords-bootstrap-registration-invites.md

use std::net::IpAddr;

use anyhow::Context;
use sqlx::{Acquire, PgConnection};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{
    audit,
    auth::{
        Hasher,
        password::check_policy,
        session,
        token::{self, SessionToken},
        validate,
    },
    config::Config,
    db::ADMIN_ROLE_ID,
    error::ApiError,
    users::{self, NewUser},
};

/// The key of the transaction-level advisory lock around "no user yet, so create the first admin". The ASCII bytes
/// of `GTT-admn`.
pub const BOOTSTRAP_LOCK_KEY: i64 = i64::from_be_bytes(*b"GTT-admn");

/// How long a setup token works.
pub const SETUP_TOKEN_LIFETIME: Duration = Duration::hours(1);

/// The `server_settings` key prefix of setup tokens. The rest of the key is the token's sha256 hex.
pub const SETUP_TOKEN_PREFIX: &str = "setup_token.";

/// What the startup step did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupOutcome {
    /// Users exist. `env_ignored`: a `GTT_BOOTSTRAP_ADMIN_*` variable is set and was ignored (with a warning).
    UsersExist { env_ignored: bool },
    /// The env bootstrap created the first admin.
    EnvAdminCreated { user_id: Uuid },
    /// No user and no env bootstrap: a setup token was stored and logged. The value is the token itself.
    SetupTokenIssued { token: String },
}

/// The startup step: deletes expired setup tokens, then creates the env admin or a setup token while no user exists.
pub async fn at_startup(
    conn: &mut PgConnection,
    config: &Config,
    hasher: &Hasher,
) -> anyhow::Result<StartupOutcome> {
    sqlx::query(
        "DELETE FROM server_settings
         WHERE key LIKE 'setup\\_token.%' AND (value->>'expires_at')::timestamptz <= now()",
    )
    .execute(&mut *conn)
    .await
    .context("cannot delete expired setup tokens")?;

    if !users::none_exist(conn).await? {
        return Ok(users_exist(conn, config).await?);
    }

    let Some(admin) = &config.bootstrap_admin else {
        let token = issue_setup_token(conn).await?;
        let base = config.public_url.as_ref().map_or("", |url| url.as_str());
        tracing::warn!(
            "no user exists yet: open {base}/setup?token={token} within 1 hour to create the first admin \
             (or set GTT_BOOTSTRAP_ADMIN_EMAIL and GTT_BOOTSTRAP_ADMIN_PASSWORD)"
        );
        return Ok(StartupOutcome::SetupTokenIssued { token });
    };

    // The env values get the same checks as a setup request. The errors never repeat the password.
    let email = validate::email(&admin.email)
        .map_err(|_| anyhow::anyhow!("GTT_BOOTSTRAP_ADMIN_EMAIL is not a valid email address"))?;
    let username = validate::username(&admin.username).map_err(|_| {
        anyhow::anyhow!(
            "GTT_BOOTSTRAP_ADMIN_USERNAME must have 3 to 32 letters, digits, `_`, `-` or `.`, \
             with no punctuation at the start or the end"
        )
    })?;
    check_policy(admin.password.expose()).map_err(|_| {
        anyhow::anyhow!(
            "GTT_BOOTSTRAP_ADMIN_PASSWORD must have at least 12 characters and at most 1024 bytes"
        )
    })?;
    let password_hash = hasher
        .hash_waiting(admin.password.expose())
        .await
        .map_err(|error| anyhow::anyhow!("cannot hash the bootstrap admin password: {error}"))?;

    let mut tx = conn.begin().await?;
    lock(&mut tx).await?;
    if !users::none_exist(&mut tx).await? {
        // A setup request on another replica won the race.
        tx.rollback().await?;
        return Ok(users_exist(conn, config).await?);
    }
    let user_id = create_admin(&mut tx, &email, &username, &password_hash, "env", None)
        .await
        .map_err(|error| anyhow::anyhow!("cannot create the bootstrap admin: {error}"))?;
    tx.commit().await?;
    tracing::info!(%user_id, "created the first admin from GTT_BOOTSTRAP_ADMIN_*");
    Ok(StartupOutcome::EnvAdminCreated { user_id })
}

/// Users exist: setup tokens are useless now, and the env bootstrap is ignored.
async fn users_exist(
    conn: &mut PgConnection,
    config: &Config,
) -> Result<StartupOutcome, sqlx::Error> {
    sqlx::query("DELETE FROM server_settings WHERE key LIKE 'setup\\_token.%'")
        .execute(&mut *conn)
        .await?;
    let env_ignored = config.bootstrap_admin.is_some();
    if env_ignored {
        tracing::warn!(
            "GTT_BOOTSTRAP_ADMIN_* is set but users exist, so it is ignored; remove it from the environment"
        );
    }
    Ok(StartupOutcome::UsersExist { env_ignored })
}

/// Stores a new setup token's hash with its expiry, and returns the token.
pub async fn issue_setup_token(conn: &mut PgConnection) -> Result<String, sqlx::Error> {
    let token = token::random_token();
    sqlx::query(
        "INSERT INTO server_settings (key, value, updated_at)
         VALUES ($1, jsonb_build_object('expires_at', now() + make_interval(secs => $2)), now())",
    )
    .bind(format!("{SETUP_TOKEN_PREFIX}{}", token::hash_hex(&token)))
    .bind(SETUP_TOKEN_LIFETIME.as_seconds_f64())
    .execute(&mut *conn)
    .await?;
    Ok(token)
}

async fn lock(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(BOOTSTRAP_LOCK_KEY)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Inserts the admin, deletes every setup token and writes `user.bootstrap`. Inside the bootstrap transaction.
async fn create_admin(
    conn: &mut PgConnection,
    email: &str,
    username: &str,
    password_hash: &str,
    via: &str,
    ip: Option<IpAddr>,
) -> Result<Uuid, ApiError> {
    let user_id = users::insert(
        conn,
        &NewUser {
            email,
            username,
            password_hash,
            display_name: None,
            must_change_password: false,
            role_id: ADMIN_ROLE_ID,
        },
    )
    .await?;
    sqlx::query("DELETE FROM server_settings WHERE key LIKE 'setup\\_token.%'")
        .execute(&mut *conn)
        .await?;
    audit::record(
        conn,
        audit::Entry {
            actor_user_id: Some(user_id),
            action: "user.bootstrap",
            target: Some(("user", user_id)),
            details: Some(serde_json::json!({ "via": via })),
            ip,
        },
    )
    .await?;
    Ok(user_id)
}

/// A validated setup request, with the password already hashed.
#[derive(Debug, Clone)]
pub struct Setup<'a> {
    pub token: &'a str,
    pub email: &'a str,
    pub username: &'a str,
    pub password_hash: &'a str,
    pub ip: Option<IpAddr>,
    pub user_agent: Option<&'a str>,
}

/// The setup transaction: lock, the users-empty check (`409 setup.already_done`), consuming the token
/// (`403 setup.invalid_token`), the admin, and a web session for them. Returns the admin's ID, the session token and
/// its expiry.
pub async fn complete_setup(
    conn: &mut PgConnection,
    setup: &Setup<'_>,
) -> Result<(Uuid, SessionToken, OffsetDateTime), ApiError> {
    let mut tx = conn.begin().await?;
    lock(&mut tx).await?;
    if !users::none_exist(&mut tx).await? {
        return Err(ApiError::SetupAlreadyDone);
    }
    let consumed: Option<String> = sqlx::query_scalar(
        "DELETE FROM server_settings
         WHERE key = $1 AND (value->>'expires_at')::timestamptz > now()
         RETURNING key",
    )
    .bind(format!(
        "{SETUP_TOKEN_PREFIX}{}",
        token::hash_hex(setup.token)
    ))
    .fetch_optional(&mut *tx)
    .await?;
    if consumed.is_none() {
        return Err(ApiError::SetupInvalidToken);
    }
    let user_id = create_admin(
        &mut tx,
        setup.email,
        setup.username,
        setup.password_hash,
        "setup_token",
        setup.ip,
    )
    .await?;
    let (token, expires_at) = session::create(&mut tx, user_id, setup.ip, setup.user_agent).await?;
    tx.commit().await?;
    Ok((user_id, token, expires_at))
}
