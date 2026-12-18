//! `sync_rejection`: what the server refused for good, for the sync details, after the outbox row
//! is gone ([ADR 0047]). The newest [`MAX_REJECTIONS_PER_ACCOUNT`] rows per account are kept.
//!
//! [ADR 0047]: ../../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md

use sqlx::SqliteConnection;
use uuid::Uuid;

use super::OutboxKind;
use crate::error::CoreResult;
use crate::ids::CloudAccountId;
use crate::model::Timestamp;

/// The most rejections kept per account.
pub const MAX_REJECTIONS_PER_ACCOUNT: i64 = 200;

/// The most characters of a code or a message that are kept.
const MAX_TEXT_CHARS: usize = 1000;

/// A row of `sync_rejection`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Rejection {
    pub id: Uuid,
    pub cloud_account_id: CloudAccountId,
    /// The kind of the outbox row that was refused.
    pub kind: OutboxKind,
    pub entity_id: Uuid,
    /// The server's code, such as `sessions.too_long`.
    pub code: String,
    pub message: Option<String>,
    pub rejected_at: Timestamp,
}

/// Adds a rejection, then deletes the account's rows beyond the newest
/// [`MAX_REJECTIONS_PER_ACCOUNT`]. A code or message longer than 1000 characters is cut; an
/// empty code is stored as `unknown`.
pub async fn insert(
    conn: &mut SqliteConnection,
    account: CloudAccountId,
    kind: OutboxKind,
    entity: Uuid,
    code: &str,
    message: Option<&str>,
    now: Timestamp,
) -> CoreResult<()> {
    let cut = |text: &str| text.chars().take(MAX_TEXT_CHARS).collect::<String>();
    let code = if code.is_empty() {
        "unknown".to_owned()
    } else {
        cut(code)
    };
    sqlx::query(
        "INSERT INTO sync_rejection (id, cloud_account_id, kind, entity_id, code, message,
                                     rejected_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )
    .bind(Uuid::now_v7())
    .bind(account)
    .bind(kind)
    .bind(entity)
    .bind(code)
    .bind(message.map(cut))
    .bind(now)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM sync_rejection
         WHERE cloud_account_id = ?1
           AND id NOT IN (SELECT id FROM sync_rejection WHERE cloud_account_id = ?1
                          ORDER BY rejected_at DESC, id DESC LIMIT ?2)",
    )
    .bind(account)
    .bind(MAX_REJECTIONS_PER_ACCOUNT)
    .execute(conn)
    .await?;
    Ok(())
}

/// The account's rejections, newest first.
pub async fn list(
    conn: &mut SqliteConnection,
    account: CloudAccountId,
) -> CoreResult<Vec<Rejection>> {
    Ok(sqlx::query_as(
        "SELECT id, cloud_account_id, kind, entity_id, code, message, rejected_at
         FROM sync_rejection WHERE cloud_account_id = ?1
         ORDER BY rejected_at DESC, id DESC",
    )
    .bind(account)
    .fetch_all(conn)
    .await?)
}
