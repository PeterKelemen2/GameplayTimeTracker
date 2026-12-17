//! Invites ([ADR 0037]): single-use registration links with a role. Only `sha256(token)` is stored.
//!
//! [ADR 0037]: ../../../docs/decisions/0037-accounts-passwords-bootstrap-registration-invites.md

use sqlx::{PgConnection, Row};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{
    api::types::{InviteInfo, InviteStatus, UserRef},
    auth::token,
};

/// The shortest lifetime an admin can give, in hours.
pub const MIN_LIFETIME_HOURS: u32 = 1;
/// The longest lifetime, in hours: 30 days.
pub const MAX_LIFETIME_HOURS: u32 = 30 * 24;
/// The lifetime when the admin gives none, in hours: 7 days.
pub const DEFAULT_LIFETIME_HOURS: u32 = 7 * 24;

/// A new invite, with the token that is shown once.
#[derive(Debug, Clone)]
pub struct Created {
    pub id: Uuid,
    pub token: String,
    pub expires_at: OffsetDateTime,
}

/// Creates an invite for `role_id`.
pub async fn create(
    conn: &mut PgConnection,
    created_by: Uuid,
    role_id: Uuid,
    lifetime: Duration,
) -> Result<Created, sqlx::Error> {
    let id = Uuid::now_v7();
    let token = token::random_token();
    let expires_at: OffsetDateTime = sqlx::query_scalar(
        "INSERT INTO invites (id, token_hash, created_by_user_id, role_id, expires_at, created_at)
         VALUES ($1, $2, $3, $4, now() + make_interval(secs => $5), now())
         RETURNING expires_at",
    )
    .bind(id)
    .bind(token::hash_hex(&token))
    .bind(created_by)
    .bind(role_id)
    .bind(lifetime.as_seconds_f64())
    .fetch_one(&mut *conn)
    .await?;
    Ok(Created {
        id,
        token,
        expires_at,
    })
}

/// Every invite, newest first, without tokens.
pub async fn list(conn: &mut PgConnection) -> Result<Vec<InviteInfo>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT i.id, r.name AS role, i.created_at, i.expires_at, i.used_at,
                CASE WHEN i.used_at IS NOT NULL THEN 'used'
                     WHEN i.expires_at <= now() THEN 'expired'
                     ELSE 'active' END AS status,
                c.id AS created_by_id, c.username AS created_by_username,
                u.id AS used_by_id, u.username AS used_by_username
         FROM invites i
         JOIN roles r ON r.id = i.role_id
         JOIN users c ON c.id = i.created_by_user_id
         LEFT JOIN users u ON u.id = i.used_by_user_id
         ORDER BY i.created_at DESC, i.id DESC",
    )
    .fetch_all(&mut *conn)
    .await?;
    rows.iter()
        .map(|row| {
            let status = match row.try_get::<&str, _>("status")? {
                "used" => InviteStatus::Used,
                "expired" => InviteStatus::Expired,
                _ => InviteStatus::Active,
            };
            let used_by_id: Option<Uuid> = row.try_get("used_by_id")?;
            let used_by_username: Option<String> = row.try_get("used_by_username")?;
            Ok(InviteInfo {
                id: row.try_get("id")?,
                role: row.try_get("role")?,
                status,
                created_by: UserRef {
                    id: row.try_get("created_by_id")?,
                    username: row.try_get("created_by_username")?,
                },
                created_at: row.try_get("created_at")?,
                expires_at: row.try_get("expires_at")?,
                used_at: row.try_get("used_at")?,
                used_by: used_by_id
                    .zip(used_by_username)
                    .map(|(id, username)| UserRef { id, username }),
            })
        })
        .collect()
}

/// Deletes an unused invite. Returns its role name, or `None` when no unused invite has this ID.
pub async fn revoke(conn: &mut PgConnection, id: Uuid) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "WITH deleted AS (DELETE FROM invites WHERE id = $1 AND used_at IS NULL RETURNING role_id)
         SELECT r.name FROM deleted d JOIN roles r ON r.id = d.role_id",
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await
}

/// A consumed invite.
#[derive(Debug, Clone, Copy)]
pub struct Consumed {
    pub id: Uuid,
    pub role_id: Uuid,
}

/// The condition that the invite `i`'s creator can still invite: an active user who holds `users.manage` through a
/// role ([ADR 0042]). An invite of an admin who was disabled or demoted no longer works. A macro, so `concat!` can
/// build static SQL with it.
///
/// [ADR 0042]: ../../../docs/decisions/0042-m5-security-review-decisions.md
macro_rules! creator_can_invite {
    () => {
        "EXISTS (SELECT 1 FROM users c
                 JOIN user_roles ur ON ur.user_id = c.id
                 JOIN role_permissions rp ON rp.role_id = ur.role_id
                 JOIN permissions p ON p.id = rp.permission_id
                 WHERE c.id = i.created_by_user_id AND c.is_active AND p.name = 'users.manage')"
    };
}

/// Consumes the invite with this token: one conditional `UPDATE`, so of two concurrent transactions only one gets the
/// row; the other waits for the first to commit, then finds it used. `None` for an unknown, used or expired token,
/// and for an invite whose creator is no longer an active user with `users.manage`; such an invite stays unused.
/// Call [`mark_used_by`] after the user exists, in the same transaction.
pub async fn consume(
    conn: &mut PgConnection,
    token: &str,
) -> Result<Option<Consumed>, sqlx::Error> {
    let row: Option<(Uuid, Uuid)> = sqlx::query_as(concat!(
        "UPDATE invites i SET used_at = now()
         WHERE i.token_hash = $1 AND i.used_at IS NULL AND i.expires_at > now() AND ",
        creator_can_invite!(),
        " RETURNING i.id, i.role_id"
    ))
    .bind(token::hash_hex(token))
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(|(id, role_id)| Consumed { id, role_id }))
}

/// Records who used the invite. The user row must exist first (the foreign key), so this is a second statement.
pub async fn mark_used_by(
    conn: &mut PgConnection,
    invite_id: Uuid,
    user_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE invites SET used_by_user_id = $2 WHERE id = $1")
        .bind(invite_id)
        .bind(user_id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// `true` when the token names an unused invite that has not expired and whose creator can still invite. A cheap
/// check before hashing; only [`consume`] decides.
pub async fn is_usable(conn: &mut PgConnection, token: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(concat!(
        "SELECT EXISTS (SELECT 1 FROM invites i
                        WHERE i.token_hash = $1 AND i.used_at IS NULL AND i.expires_at > now() AND ",
        creator_can_invite!(),
        ")"
    ))
    .bind(token::hash_hex(token))
    .fetch_one(&mut *conn)
    .await
}
