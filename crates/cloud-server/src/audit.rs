//! Writes `audit_log` rows. The table is append-only ([ADR 0036]). Details never hold a secret.
//!
//! [ADR 0036]: ../../../docs/decisions/0036-postgres-schema-migrations-and-test-database.md

use std::net::IpAddr;

use sqlx::PgConnection;
use uuid::Uuid;

/// One audit entry.
#[derive(Debug, Clone)]
pub struct Entry<'a> {
    pub actor_user_id: Option<Uuid>,
    /// `user.bootstrap`, `user.create`, …
    pub action: &'a str,
    /// `("user", id)`, …
    pub target: Option<(&'a str, Uuid)>,
    pub details: Option<serde_json::Value>,
    pub ip: Option<IpAddr>,
}

pub async fn record(conn: &mut PgConnection, entry: Entry<'_>) -> Result<(), sqlx::Error> {
    let (target_type, target_id) = entry.target.unzip();
    sqlx::query(
        "INSERT INTO audit_log (id, actor_user_id, action, target_type, target_id, details, ip, created_at)
         VALUES ($1, $2, $3, $4, $5, $6::jsonb, $7::inet, now())",
    )
    .bind(Uuid::now_v7())
    .bind(entry.actor_user_id)
    .bind(entry.action)
    .bind(target_type)
    .bind(target_id)
    .bind(entry.details.map(|details| details.to_string()))
    .bind(entry.ip.map(|ip| ip.to_string()))
    .execute(&mut *conn)
    .await?;
    Ok(())
}
