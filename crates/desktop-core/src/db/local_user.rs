//! The one local user of this install ([ADR 0008]).
//!
//! [ADR 0008]: ../../../docs/decisions/0008-single-local-user.md

use sqlx::SqlitePool;

use crate::error::{CoreError, CoreResult};
use crate::ids::LocalUserId;
use crate::model::Timestamp;

/// Makes sure that a local user exists, records the start time, and returns the user's id.
///
/// - If there is no user that is not deleted, one is created.
/// - If there are several (not possible in v1, which has no profile switcher), the oldest is used
///   and a warning is logged.
/// - `last_startup_at` is set to `now`. `updated_at` is not changed: it tracks edits to the profile
///   (name, avatar), which sync later compares.
pub(crate) async fn ensure_local_user(
    pool: &SqlitePool,
    now: Timestamp,
) -> CoreResult<LocalUserId> {
    // One statement, so the check and the insert cannot be split by another connection.
    let created = sqlx::query(
        "INSERT INTO local_users (id, created_at, updated_at)
         SELECT ?1, ?2, ?2
         WHERE NOT EXISTS (SELECT 1 FROM local_users WHERE is_deleted = 0)",
    )
    .bind(LocalUserId::generate())
    .bind(now)
    .execute(pool)
    .await?
    .rows_affected();
    if created > 0 {
        tracing::info!("created the local user");
    }

    let ids: Vec<LocalUserId> = sqlx::query_scalar(
        "SELECT id FROM local_users WHERE is_deleted = 0 ORDER BY created_at, id",
    )
    .fetch_all(pool)
    .await?;
    let Some(&id) = ids.first() else {
        return Err(CoreError::Internal {
            detail: "no local user after insert".into(),
        });
    };
    if ids.len() > 1 {
        tracing::warn!(count = ids.len(), %id, "several local users exist; using the oldest");
    }

    sqlx::query("UPDATE local_users SET last_startup_at = ?1 WHERE id = ?2")
        .bind(now)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(id)
}
