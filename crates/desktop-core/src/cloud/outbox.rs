//! `sync_outbox`: the changes that wait for the sync worker ([ADR 0047]).
//!
//! **Written in the change's transaction.** The session and game writes call the hooks at the end
//! of this file with their own connection, inside their own transaction, so a change and its
//! outbox row commit together or not at all:
//!
//! | Change                                        | Kind             | Accounts                                     |
//! | --------------------------------------------- | ---------------- | -------------------------------------------- |
//! | a tracked session ends (also crash recovery)  | `session.upsert` | `active` or `needs_reauth`, `session_sync = 'on'` |
//! | a manual session is added                     | `session.upsert` | as above                                     |
//! | a session is deleted (also by a purge or a replace import) | `session.delete` | every account, any status and `session_sync` |
//! | a game is created or restored (also by an import) | `game.resolve` | `active` or `needs_reauth`              |
//! | the `sgdb_id` of a game changes               | `game.resolve`   | `active` or `needs_reauth`                   |
//! | the first pairing with a server               | `game.resolve`   | that account: every game that is not deleted |
//! | a new pairing with the same server            | `game.resolve`   | that account: every game not deleted and not mapped |
//!
//! Running sessions never go in. A session of a soft-deleted game does: it waits until the game is
//! mapped. The payload of the M6 kinds is `NULL`: the worker reads the row at send time, so the
//! outbox holds no copy that can go stale.
//!
//! **Coalescing.** One row per account, kind and entity (a unique index). Enqueuing work that is
//! already queued keeps the one row, with its attempts, and makes it due now if it was waiting.
//!
//! **Backoff.** A failed attempt moves the row to `now + min(30 s × 2^attempts, 1 h)`, with ±20 %
//! jitter ([`backoff_ms`]), where `attempts` counts the failures before this one: the first
//! failure waits about 30 s, the second about 60 s, and from the eighth on about an hour. The
//! jitter applies after the cap, so a row waits at most 72 minutes.
//!
//! [ADR 0047]: ../../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md

use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;
use uuid::Uuid;

use crate::error::CoreResult;
use crate::ids::{CloudAccountId, GameId, OutboxEntryId, SessionId};
use crate::model::Timestamp;

/// What an outbox row asks the worker to do. Later milestones add `snapshot.upload`,
/// `profile.update` and `privacy.update`; the table already allows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "TEXT")]
pub enum OutboxKind {
    /// Send the session (`entity_id`) with `sessions:batch`.
    #[serde(rename = "session.upsert")]
    #[sqlx(rename = "session.upsert")]
    SessionUpsert,
    /// Delete the session (`entity_id`) on the server with `sessions:delete`.
    #[serde(rename = "session.delete")]
    #[sqlx(rename = "session.delete")]
    SessionDelete,
    /// Map the game (`entity_id`) with `games:resolve`.
    #[serde(rename = "game.resolve")]
    #[sqlx(rename = "game.resolve")]
    GameResolve,
}

impl OutboxKind {
    /// The stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SessionUpsert => "session.upsert",
            Self::SessionDelete => "session.delete",
            Self::GameResolve => "game.resolve",
        }
    }
}

/// A row of `sync_outbox`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct OutboxEntry {
    pub id: OutboxEntryId,
    pub cloud_account_id: CloudAccountId,
    pub kind: OutboxKind,
    /// The session or game the row is about. It may no longer exist.
    pub entity_id: Uuid,
    pub payload: Option<String>,
    /// Failed attempts so far.
    pub attempts: i64,
    pub next_attempt_at: Timestamp,
    pub last_error: Option<String>,
    pub created_at: Timestamp,
}

/// The first delay after a failure: 30 s.
pub const BACKOFF_BASE_MS: i64 = 30_000;

/// The longest delay before the jitter: 1 hour.
pub const BACKOFF_MAX_MS: i64 = 3_600_000;

/// The jitter: the delay is multiplied by a factor from `1 − JITTER` to `1 + JITTER`.
pub const BACKOFF_JITTER: f64 = 0.2;

/// The most characters of `last_error` that are kept.
const MAX_ERROR_CHARS: usize = 1000;

/// A source of jitter for the backoff. The worker uses [`SystemJitter`]; tests pass a fixed value.
pub trait Jitter: Send + Sync {
    /// A number from 0 to 1. 0 is the shortest delay (−20 %), 0.5 none, 1 the longest (+20 %).
    fn unit(&self) -> f64;
}

/// Random jitter from the system's random source (through a UUIDv4).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemJitter;

impl Jitter for SystemJitter {
    fn unit(&self) -> f64 {
        // The top 53 bits of 122 random ones: every value from 0 to 1 that an f64 can hold evenly.
        #[allow(clippy::cast_precision_loss)] // 53 bits fit an f64 exactly.
        let bits = (Uuid::new_v4().as_u128() >> 75) as f64;
        bits / (1_u64 << 53) as f64
    }
}

/// The delay after a failure, in milliseconds: `min(30 s × 2^attempts, 1 h)`, times a factor from
/// 0.8 to 1.2 that `unit` (0 to 1, clamped) picks. `attempts` counts the failures before this one.
#[must_use]
pub fn backoff_ms(attempts: i64, unit: f64) -> i64 {
    // 30 s × 2^7 is already past the cap.
    let base = match attempts {
        ..=0 => BACKOFF_BASE_MS,
        1..7 => (BACKOFF_BASE_MS << attempts).min(BACKOFF_MAX_MS),
        _ => BACKOFF_MAX_MS,
    };
    let factor = 1.0 - BACKOFF_JITTER + 2.0 * BACKOFF_JITTER * unit.clamp(0.0, 1.0);
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    // At most 72 minutes in milliseconds: far inside both types.
    let delay = (base as f64 * factor).round() as i64;
    delay
}

/// Queues work for the account, due at `now`. Work that is already queued (the same account,
/// kind and entity) keeps its row and its attempts, and becomes due at `now` if it was later.
pub async fn enqueue(
    conn: &mut SqliteConnection,
    account: CloudAccountId,
    kind: OutboxKind,
    entity: Uuid,
    now: Timestamp,
) -> CoreResult<()> {
    sqlx::query(
        "INSERT INTO sync_outbox (id, cloud_account_id, kind, entity_id, payload, attempts,
                                  next_attempt_at, last_error, created_at)
         VALUES (?1, ?2, ?3, ?4, NULL, 0, ?5, NULL, ?5)
         ON CONFLICT (cloud_account_id, kind, entity_id) DO UPDATE SET
             next_attempt_at = min(next_attempt_at, excluded.next_attempt_at)",
    )
    .bind(OutboxEntryId::generate())
    .bind(account)
    .bind(kind)
    .bind(entity)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

/// The rows of `kind` for the account that are due at `now`, oldest first, at most `limit`.
pub async fn due(
    conn: &mut SqliteConnection,
    account: CloudAccountId,
    kind: OutboxKind,
    now: Timestamp,
    limit: i64,
) -> CoreResult<Vec<OutboxEntry>> {
    Ok(sqlx::query_as(
        "SELECT id, cloud_account_id, kind, entity_id, payload, attempts, next_attempt_at,
                last_error, created_at
         FROM sync_outbox
         WHERE cloud_account_id = ?1 AND kind = ?2 AND next_attempt_at <= ?3
         ORDER BY created_at, id
         LIMIT ?4",
    )
    .bind(account)
    .bind(kind)
    .bind(now)
    .bind(limit)
    .fetch_all(conn)
    .await?)
}

/// Records a failed attempt: one more attempt, the error, and the next attempt after
/// [`backoff_ms`]. Returns the new `next_attempt_at`, or `None` if the row is gone.
pub async fn mark_attempt(
    conn: &mut SqliteConnection,
    id: OutboxEntryId,
    error: &str,
    now: Timestamp,
    jitter: &dyn Jitter,
) -> CoreResult<Option<Timestamp>> {
    let attempts: Option<i64> =
        sqlx::query_scalar("SELECT attempts FROM sync_outbox WHERE id = ?1")
            .bind(id)
            .fetch_optional(&mut *conn)
            .await?;
    let Some(attempts) = attempts else {
        return Ok(None);
    };
    let next = now.saturating_add(backoff_ms(attempts, jitter.unit()));
    let error: String = error.chars().take(MAX_ERROR_CHARS).collect();
    sqlx::query(
        "UPDATE sync_outbox SET attempts = attempts + 1, next_attempt_at = ?2, last_error = ?3
         WHERE id = ?1",
    )
    .bind(id)
    .bind(next)
    .bind(error)
    .execute(conn)
    .await?;
    Ok(Some(next))
}

/// Deletes rows (sent, or refused for good). Returns how many were there.
pub async fn delete(conn: &mut SqliteConnection, ids: &[OutboxEntryId]) -> CoreResult<u64> {
    let mut deleted = 0;
    for id in ids {
        deleted += sqlx::query("DELETE FROM sync_outbox WHERE id = ?1")
            .bind(id)
            .execute(&mut *conn)
            .await?
            .rows_affected();
    }
    Ok(deleted)
}

/// The rows that wait for the account, due or not ("N changes waiting").
pub async fn count_pending(
    conn: &mut SqliteConnection,
    account: CloudAccountId,
) -> CoreResult<i64> {
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM sync_outbox WHERE cloud_account_id = ?1")
            .bind(account)
            .fetch_one(conn)
            .await?,
    )
}

// The hooks of the writes that reach the cloud. Each runs in the caller's transaction.

/// The accounts that take changes: `active` or `needs_reauth`, and with `sessions` also
/// `session_sync = 'on'`.
async fn queuing_accounts(
    conn: &mut SqliteConnection,
    sessions: bool,
) -> CoreResult<Vec<CloudAccountId>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM cloud_accounts
         WHERE status IN ('active', 'needs_reauth') AND (?1 = 0 OR session_sync = 'on')
         ORDER BY created_at, id",
    )
    .bind(sessions)
    .fetch_all(conn)
    .await?)
}

/// Sessions ended (the tracker's end, crash recovery, a manual session): `session.upsert` for
/// every account that takes sessions. The caller passes only ended sessions.
pub(crate) async fn sessions_ended(
    conn: &mut SqliteConnection,
    sessions: &[SessionId],
    now: Timestamp,
) -> CoreResult<()> {
    if sessions.is_empty() {
        return Ok(());
    }
    for account in queuing_accounts(conn, true).await? {
        for session in sessions {
            enqueue(
                conn,
                account,
                OutboxKind::SessionUpsert,
                session.as_uuid(),
                now,
            )
            .await?;
        }
    }
    Ok(())
}

/// Sessions deleted: their pending `session.upsert` rows go, and a `session.delete` goes in for
/// every account, in any status and with either `session_sync` value. An earlier attempt of the
/// upsert may have reached the server, so the tombstone is always written ([ADR 0047]).
///
/// [ADR 0047]: ../../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
pub(crate) async fn sessions_deleted(
    conn: &mut SqliteConnection,
    sessions: &[SessionId],
    now: Timestamp,
) -> CoreResult<()> {
    if sessions.is_empty() {
        return Ok(());
    }
    let accounts: Vec<CloudAccountId> =
        sqlx::query_scalar("SELECT id FROM cloud_accounts ORDER BY created_at, id")
            .fetch_all(&mut *conn)
            .await?;
    if accounts.is_empty() {
        return Ok(());
    }
    for session in sessions {
        sqlx::query("DELETE FROM sync_outbox WHERE kind = ?1 AND entity_id = ?2")
            .bind(OutboxKind::SessionUpsert)
            .bind(session.as_uuid())
            .execute(&mut *conn)
            .await?;
        for account in &accounts {
            enqueue(
                conn,
                *account,
                OutboxKind::SessionDelete,
                session.as_uuid(),
                now,
            )
            .await?;
        }
    }
    Ok(())
}

/// A game created or restored: `game.resolve` for every account that takes changes ([ADR 0045]
/// § When the desktop resolves).
///
/// [ADR 0045]: ../../../../docs/decisions/0045-game-identity-and-mapping.md
pub(crate) async fn game_needs_resolve(
    conn: &mut SqliteConnection,
    game: GameId,
    now: Timestamp,
) -> CoreResult<()> {
    for account in queuing_accounts(conn, false).await? {
        enqueue(conn, account, OutboxKind::GameResolve, game.as_uuid(), now).await?;
    }
    Ok(())
}

/// The game's `sgdb_id` changed: `game.resolve` for every account that takes changes, mapped or
/// not ([ADR 0045]). A mapped game is remapped by the server; an unmapped game that waited for a
/// decision gets a new chance with the new ID.
///
/// [ADR 0045]: ../../../../docs/decisions/0045-game-identity-and-mapping.md
pub(crate) async fn game_sgdb_id_changed(
    conn: &mut SqliteConnection,
    game: GameId,
    now: Timestamp,
) -> CoreResult<()> {
    game_needs_resolve(conn, game, now).await
}

/// A pairing: `game.resolve` for the account and every game that is not deleted, or with
/// `unmapped_only` (a new pairing with the same server, whose mappings stay) every such game
/// that the account has not mapped. Returns how many rows were queued.
pub(crate) async fn games_on_pairing(
    conn: &mut SqliteConnection,
    account: CloudAccountId,
    unmapped_only: bool,
    now: Timestamp,
) -> CoreResult<usize> {
    let games: Vec<GameId> = sqlx::query_scalar(
        "SELECT g.id FROM game AS g
         WHERE g.is_deleted = 0
           AND (?2 = 0 OR NOT EXISTS (SELECT 1 FROM game_cloud_mapping AS m
                                      WHERE m.cloud_account_id = ?1 AND m.game_id = g.id))
         ORDER BY g.created_at, g.id",
    )
    .bind(account)
    .bind(unmapped_only)
    .fetch_all(&mut *conn)
    .await?;
    for game in &games {
        enqueue(conn, account, OutboxKind::GameResolve, game.as_uuid(), now).await?;
    }
    Ok(games.len())
}

/// A game purged: its pending `game.resolve` rows go. Its mappings go by cascade, and its
/// sessions' tombstones come from [`sessions_deleted`].
pub(crate) async fn game_purged(conn: &mut SqliteConnection, game: GameId) -> CoreResult<()> {
    sqlx::query("DELETE FROM sync_outbox WHERE kind = ?1 AND entity_id = ?2")
        .bind(OutboxKind::GameResolve)
        .bind(game.as_uuid())
        .execute(conn)
        .await?;
    Ok(())
}
