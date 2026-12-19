//! The `cloud_accounts` rows ([ADR 0044]). No network, no secrets: the refresh token is the secret
//! `cloud_refresh.<cloud_account_id>`, never a column.
//!
//! In M6 at most one row exists: [`insert`] refuses a second one with `cloud.account_exists`.
//!
//! [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md

use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

use super::RemoteId;
use crate::error::{CoreError, CoreResult};
use crate::ids::{CloudAccountId, LocalUserId};
use crate::model::Timestamp;

/// The state of an account ([ADR 0044]).
///
/// [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type, sqlx::Type,
)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
pub enum AccountStatus {
    /// Paired, with a stored refresh token.
    Active,
    /// The refresh token was refused: the user must pair again. The outbox keeps filling.
    NeedsReauth,
    /// The user disconnected. Only tombstones go into the outbox.
    Disconnected,
}

impl AccountStatus {
    /// Whether changes go into the outbox for this account ([ADR 0047]). Tombstones go in for
    /// every status.
    ///
    /// [ADR 0047]: ../../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
    #[must_use]
    pub const fn queues_changes(self) -> bool {
        matches!(self, Self::Active | Self::NeedsReauth)
    }
}

/// Whether sessions go into the outbox ([ADR 0047]): the backfill choice **None** and the toggle
/// in Settings → Cloud.
///
/// [ADR 0047]: ../../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type, sqlx::Type,
)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
pub enum SessionSync {
    On,
    Off,
}

/// The answer to the backfill question of the first connect ([ADR 0047] § The backfill).
///
/// [ADR 0047]: ../../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type, sqlx::Type,
)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
pub enum BackfillChoice {
    /// Every ended session of the games that are not deleted goes into the outbox.
    All,
    /// Nothing now; sessions that end from now on sync.
    FromNow,
    /// Session sync off.
    None,
}

/// The columns of [`CloudAccount`], in its field order.
macro_rules! account_columns {
    () => {
        "id, local_user_id, server_url, remote_user_id, remote_device_id, display_name, status,
         plain_http_acknowledged, session_sync, backfill_choice, last_connected_at,
         last_synced_at, created_at, updated_at"
    };
}

/// A row of `cloud_accounts`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct CloudAccount {
    pub id: CloudAccountId,
    pub local_user_id: LocalUserId,
    /// Normalized: scheme, host and port, no path, no trailing slash ([ADR 0044]).
    ///
    /// [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
    pub server_url: String,
    pub remote_user_id: RemoteId,
    pub remote_device_id: RemoteId,
    pub display_name: String,
    pub status: AccountStatus,
    pub plain_http_acknowledged: bool,
    pub session_sync: SessionSync,
    /// `None` until the user answers the backfill question (migration 0009).
    pub backfill_choice: Option<BackfillChoice>,
    pub last_connected_at: Option<Timestamp>,
    pub last_synced_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Option<Timestamp>,
}

/// What a pairing tells the desktop about its account ([ADR 0044] § After the callback).
///
/// [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCloudAccount {
    pub server_url: String,
    pub remote_user_id: RemoteId,
    pub remote_device_id: RemoteId,
    pub display_name: String,
    pub plain_http_acknowledged: bool,
}

/// Inserts the account, `active` with session sync `on`, connected at `now`.
///
/// # Errors
///
/// `cloud.account_exists` if any account row exists (one server in M6, [ADR 0044]).
///
/// [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
pub async fn insert(
    conn: &mut SqliteConnection,
    local_user_id: LocalUserId,
    account: &NewCloudAccount,
    now: Timestamp,
) -> CoreResult<CloudAccount> {
    let inserted: Option<CloudAccount> = sqlx::query_as(concat!(
        "INSERT INTO cloud_accounts (id, local_user_id, server_url, remote_user_id,
                                     remote_device_id, display_name, status,
                                     plain_http_acknowledged, session_sync, last_connected_at,
                                     created_at, updated_at)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, 'active', ?7, 'on', ?8, ?8, ?8
         WHERE NOT EXISTS (SELECT 1 FROM cloud_accounts)
         RETURNING ",
        account_columns!()
    ))
    .bind(CloudAccountId::generate())
    .bind(local_user_id)
    .bind(&account.server_url)
    .bind(account.remote_user_id)
    .bind(account.remote_device_id)
    .bind(&account.display_name)
    .bind(account.plain_http_acknowledged)
    .bind(now)
    .fetch_optional(&mut *conn)
    .await?;
    inserted.ok_or(CoreError::CloudAccountExists)
}

/// Writes a new pairing over an existing account (connecting again to the same server, [ADR
/// 0044]): the new device, name and address, `active`, connected at `now`. Returns `false` if
/// there is no such account. `session_sync`, the mappings and the outbox stay.
///
/// [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
pub async fn update_pairing(
    conn: &mut SqliteConnection,
    id: CloudAccountId,
    account: &NewCloudAccount,
    now: Timestamp,
) -> CoreResult<bool> {
    let updated = sqlx::query(
        "UPDATE cloud_accounts
         SET server_url = ?2, remote_user_id = ?3, remote_device_id = ?4, display_name = ?5,
             plain_http_acknowledged = ?6, status = 'active', last_connected_at = ?7,
             updated_at = ?7
         WHERE id = ?1",
    )
    .bind(id)
    .bind(&account.server_url)
    .bind(account.remote_user_id)
    .bind(account.remote_device_id)
    .bind(&account.display_name)
    .bind(account.plain_http_acknowledged)
    .bind(now)
    .execute(conn)
    .await?
    .rows_affected();
    Ok(updated > 0)
}

/// Moves the account to a new address, for tests. Returns `false` if there is no such account.
/// The app never moves an account this way: **Change address** is a new pairing that ends in
/// [`update_pairing`] ([ADR 0044]).
///
/// [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
#[cfg(test)]
pub(crate) async fn set_server_url(
    conn: &mut SqliteConnection,
    id: CloudAccountId,
    server_url: &str,
    now: Timestamp,
) -> CoreResult<bool> {
    let updated =
        sqlx::query("UPDATE cloud_accounts SET server_url = ?2, updated_at = ?3 WHERE id = ?1")
            .bind(id)
            .bind(server_url)
            .bind(now)
            .execute(conn)
            .await?
            .rows_affected();
    Ok(updated > 0)
}

/// One account, or `None`.
pub async fn get(
    conn: &mut SqliteConnection,
    id: CloudAccountId,
) -> CoreResult<Option<CloudAccount>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        account_columns!(),
        " FROM cloud_accounts WHERE id = ?1"
    ))
    .bind(id)
    .fetch_optional(conn)
    .await?)
}

/// The account of this install (the oldest, should a later version allow more), or `None`.
pub async fn current(conn: &mut SqliteConnection) -> CoreResult<Option<CloudAccount>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        account_columns!(),
        " FROM cloud_accounts ORDER BY created_at, id LIMIT 1"
    ))
    .fetch_optional(conn)
    .await?)
}

/// Every account, oldest first.
pub async fn list(conn: &mut SqliteConnection) -> CoreResult<Vec<CloudAccount>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        account_columns!(),
        " FROM cloud_accounts ORDER BY created_at, id"
    ))
    .fetch_all(conn)
    .await?)
}

/// Sets the status. Returns `false` if there is no such account.
pub async fn set_status(
    conn: &mut SqliteConnection,
    id: CloudAccountId,
    status: AccountStatus,
    now: Timestamp,
) -> CoreResult<bool> {
    let updated =
        sqlx::query("UPDATE cloud_accounts SET status = ?2, updated_at = ?3 WHERE id = ?1")
            .bind(id)
            .bind(status)
            .bind(now)
            .execute(conn)
            .await?
            .rows_affected();
    Ok(updated > 0)
}

/// Turns session sync on or off. Returns `false` if there is no such account. Turning it off
/// leaves the pending upserts in the outbox; the worker decides what to do with them.
pub async fn set_session_sync(
    conn: &mut SqliteConnection,
    id: CloudAccountId,
    session_sync: SessionSync,
    now: Timestamp,
) -> CoreResult<bool> {
    let updated =
        sqlx::query("UPDATE cloud_accounts SET session_sync = ?2, updated_at = ?3 WHERE id = ?1")
            .bind(id)
            .bind(session_sync)
            .bind(now)
            .execute(conn)
            .await?
            .rows_affected();
    Ok(updated > 0)
}

/// Records the answer to the backfill question. Returns `false` if there is no such account.
pub async fn set_backfill_choice(
    conn: &mut SqliteConnection,
    id: CloudAccountId,
    choice: BackfillChoice,
    now: Timestamp,
) -> CoreResult<bool> {
    let updated = sqlx::query(
        "UPDATE cloud_accounts SET backfill_choice = ?2, updated_at = ?3 WHERE id = ?1",
    )
    .bind(id)
    .bind(choice)
    .bind(now)
    .execute(conn)
    .await?
    .rows_affected();
    Ok(updated > 0)
}

/// Records a finished sync run. Returns `false` if there is no such account. `updated_at` stays:
/// this is bookkeeping, not an edit.
pub async fn set_last_synced(
    conn: &mut SqliteConnection,
    id: CloudAccountId,
    at: Timestamp,
) -> CoreResult<bool> {
    let updated = sqlx::query("UPDATE cloud_accounts SET last_synced_at = ?2 WHERE id = ?1")
        .bind(id)
        .bind(at)
        .execute(conn)
        .await?
        .rows_affected();
    Ok(updated > 0)
}

/// Deletes the account with its mappings, outbox rows and rejections (by cascade): **Forget
/// server**, or a pairing for another remote user ([ADR 0044]). Returns `false` if there is no
/// such account.
///
/// [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
pub async fn delete(conn: &mut SqliteConnection, id: CloudAccountId) -> CoreResult<bool> {
    let deleted = sqlx::query("DELETE FROM cloud_accounts WHERE id = ?1")
        .bind(id)
        .execute(conn)
        .await?
        .rows_affected();
    Ok(deleted > 0)
}
