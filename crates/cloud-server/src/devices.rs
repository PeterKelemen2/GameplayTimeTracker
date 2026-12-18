//! The device repository ([ADR 0043]): paired desktops, their revocation and device succession.
//!
//! Every function that takes a `user_id` scopes its query by it; another user's device is "not found". A device has
//! exactly one session: revoking the device revokes its session in the same call.
//!
//! [ADR 0043]: ../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md

use protocol::{Device, Platform, WireTime};
use sqlx::{PgConnection, Row, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::error::ApiError;

/// The columns that [`device_from_row`] reads. A macro, so `concat!` makes the queries static text.
macro_rules! device_columns {
    () => {
        "id, name, platform, client_version, can_upload, can_download, last_seen, revoked_at, created_at"
    };
}

fn wire(time: OffsetDateTime) -> Result<WireTime, ApiError> {
    WireTime::try_from(time).map_err(|error| ApiError::internal(anyhow::anyhow!("{error}")))
}

fn device_from_row(row: &PgRow) -> Result<Device, ApiError> {
    let platform: Option<String> = row.try_get("platform")?;
    let last_seen: Option<OffsetDateTime> = row.try_get("last_seen")?;
    let revoked_at: Option<OffsetDateTime> = row.try_get("revoked_at")?;
    Ok(Device {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        // The column's CHECK allows only the two values.
        platform: platform.as_deref().and_then(Platform::parse),
        client_version: row.try_get("client_version")?,
        can_upload: row.try_get("can_upload")?,
        can_download: row.try_get("can_download")?,
        last_seen: last_seen.map(wire).transpose()?,
        revoked_at: revoked_at.map(wire).transpose()?,
        created_at: wire(row.try_get("created_at")?)?,
    })
}

/// A new device of `user_id`. Every value is already checked. Returns its ID.
pub async fn create(
    conn: &mut PgConnection,
    user_id: Uuid,
    name: &str,
    platform: Option<Platform>,
    client_version: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO devices (id, user_id, name, platform, client_version, last_seen, created_at)
         VALUES ($1, $2, $3, $4, $5, now(), now())",
    )
    .bind(id)
    .bind(user_id)
    .bind(name)
    .bind(platform.map(Platform::as_str))
    .bind(client_version)
    .execute(&mut *conn)
    .await?;
    Ok(id)
}

/// The user's devices, revoked ones too, newest first.
pub async fn list(conn: &mut PgConnection, user_id: Uuid) -> Result<Vec<Device>, ApiError> {
    let rows = sqlx::query(concat!(
        "SELECT ",
        device_columns!(),
        " FROM devices WHERE user_id = $1 ORDER BY created_at DESC, id DESC"
    ))
    .bind(user_id)
    .fetch_all(&mut *conn)
    .await?;
    rows.iter().map(device_from_row).collect()
}

/// One device of `user_id`; `None` for another user's or an unknown ID. With `lock`, the row stays locked until the
/// transaction ends.
pub async fn load_own(
    conn: &mut PgConnection,
    user_id: Uuid,
    id: Uuid,
    lock: bool,
) -> Result<Option<Device>, ApiError> {
    const SELECT: &str = concat!(
        "SELECT ",
        device_columns!(),
        " FROM devices WHERE id = $1 AND user_id = $2"
    );
    const SELECT_FOR_UPDATE: &str = concat!(
        "SELECT ",
        device_columns!(),
        " FROM devices WHERE id = $1 AND user_id = $2 FOR UPDATE"
    );
    let row = sqlx::query(if lock { SELECT_FOR_UPDATE } else { SELECT })
        .bind(id)
        .bind(user_id)
        .fetch_optional(&mut *conn)
        .await?;
    row.as_ref().map(device_from_row).transpose()
}

/// The changes of a `PATCH`, already checked. `None` keeps the value.
#[derive(Debug, Clone, Default)]
pub struct Changes {
    pub name: Option<String>,
    pub can_upload: Option<bool>,
    pub can_download: Option<bool>,
}

/// Applies `changes` to a device that is not revoked. The caller checked the owner.
pub async fn update(
    conn: &mut PgConnection,
    id: Uuid,
    changes: &Changes,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE devices
         SET name = coalesce($2, name),
             can_upload = coalesce($3, can_upload),
             can_download = coalesce($4, can_download)
         WHERE id = $1 AND revoked_at IS NULL",
    )
    .bind(id)
    .bind(changes.name.as_deref())
    .bind(changes.can_upload)
    .bind(changes.can_download)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Revokes a device and its session. `true` when the device was not revoked before. The caller checked the owner.
pub async fn revoke(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
    let changed =
        sqlx::query("UPDATE devices SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL")
            .bind(id)
            .execute(&mut *conn)
            .await?
            .rows_affected()
            > 0;
    sqlx::query(
        "UPDATE auth_sessions SET revoked_at = now() WHERE device_id = $1 AND revoked_at IS NULL",
    )
    .bind(id)
    .execute(&mut *conn)
    .await?;
    Ok(changed)
}

/// Revokes every device of the user and their sessions: after a password change, a password reset, or when an admin
/// disables the user. Returns the number of devices that were not revoked before.
pub async fn revoke_all(conn: &mut PgConnection, user_id: Uuid) -> Result<u64, sqlx::Error> {
    let revoked = sqlx::query(
        "UPDATE devices SET revoked_at = now() WHERE user_id = $1 AND revoked_at IS NULL",
    )
    .bind(user_id)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    sqlx::query(
        "UPDATE auth_sessions SET revoked_at = now()
         WHERE user_id = $1 AND session_type = 'device' AND revoked_at IS NULL",
    )
    .bind(user_id)
    .execute(&mut *conn)
    .await?;
    Ok(revoked)
}

/// Device succession ([ADR 0043]): when `previous` is a device of `user_id`, revokes it (and its session) and moves
/// its mappings, sessions and imported offsets to `new`. Another user's device or an unknown ID changes nothing and
/// returns `false`. Run it in the transaction that creates `new`, which has no rows yet, so no unique key collides.
///
/// [ADR 0043]: ../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
pub async fn succeed(
    conn: &mut PgConnection,
    user_id: Uuid,
    previous: Uuid,
    new: Uuid,
) -> Result<bool, sqlx::Error> {
    let owned: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM devices WHERE id = $1 AND user_id = $2 AND id <> $3 FOR UPDATE",
    )
    .bind(previous)
    .bind(user_id)
    .bind(new)
    .fetch_optional(&mut *conn)
    .await?;
    if owned.is_none() {
        return Ok(false);
    }
    revoke(conn, previous).await?;
    sqlx::query("UPDATE device_game_mappings SET device_id = $2 WHERE device_id = $1")
        .bind(previous)
        .bind(new)
        .execute(&mut *conn)
        .await?;
    // The device is the user's, so are its rows; the user filter is a second fence.
    for sql in [
        "UPDATE game_sessions SET device_id = $2 WHERE device_id = $1 AND user_id = $3",
        "UPDATE imported_offsets SET device_id = $2 WHERE device_id = $1 AND user_id = $3",
    ] {
        sqlx::query(sql)
            .bind(previous)
            .bind(new)
            .bind(user_id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(true)
}
