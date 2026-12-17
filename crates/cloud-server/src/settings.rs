//! The `server_settings` values that admins change. M5 has one: `registration_mode` ([ADR 0037]).
//!
//! [ADR 0037]: ../../../docs/decisions/0037-accounts-passwords-bootstrap-registration-invites.md

use protocol::RegistrationMode;
use sqlx::PgConnection;

pub const REGISTRATION_MODE_KEY: &str = "registration_mode";

/// The registration mode. No row means `closed`. A value the server does not know is also `closed`, with a
/// warning: the safe reading.
pub async fn registration_mode(conn: &mut PgConnection) -> Result<RegistrationMode, sqlx::Error> {
    let value: Option<String> =
        sqlx::query_scalar("SELECT value #>> '{}' FROM server_settings WHERE key = $1")
            .bind(REGISTRATION_MODE_KEY)
            .fetch_optional(&mut *conn)
            .await?;
    Ok(value.map_or(RegistrationMode::Closed, |value| parse_mode(&value)))
}

fn parse_mode(value: &str) -> RegistrationMode {
    RegistrationMode::parse(value).unwrap_or_else(|| {
        tracing::warn!(
            value,
            "unknown registration_mode in server_settings; using closed"
        );
        RegistrationMode::Closed
    })
}

/// Stores the registration mode, and returns the one before. Locks the row until the transaction ends, so two
/// concurrent changes each see the other's value as "before".
pub async fn set_registration_mode(
    conn: &mut PgConnection,
    mode: RegistrationMode,
) -> Result<RegistrationMode, sqlx::Error> {
    let before: Option<String> =
        sqlx::query_scalar("SELECT value #>> '{}' FROM server_settings WHERE key = $1 FOR UPDATE")
            .bind(REGISTRATION_MODE_KEY)
            .fetch_optional(&mut *conn)
            .await?;
    sqlx::query(
        "INSERT INTO server_settings (key, value, updated_at) VALUES ($1, to_jsonb($2::text), now())
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
    )
    .bind(REGISTRATION_MODE_KEY)
    .bind(mode.as_str())
    .execute(&mut *conn)
    .await?;
    Ok(before.map_or(RegistrationMode::Closed, |value| parse_mode(&value)))
}
