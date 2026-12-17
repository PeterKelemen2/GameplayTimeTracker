//! Retention ([ADR 0029] § Policies, § When the policies run).
//!
//! [`to_delete`] decides, as one pure function, which snapshots of one game the two policies
//! delete. [`Backups::retention_locked`] runs it for one game under the root lock, deletes the
//! rows in one transaction, and emits `backups-changed`. The blobs go with the next garbage
//! collection ([`super::gc`]).
//!
//! [ADR 0029]: ../../../../docs/decisions/0029-retention-and-blob-garbage-collection.md

use sqlx::SqliteConnection;

use super::lock::OperationGuard;
use super::{BackupConfig, Backups, KeepRule, SnapshotTrigger, load_config};
use crate::error::CoreResult;
use crate::ids::{GameId, SnapshotId};
use crate::model::Timestamp;

/// One day in milliseconds.
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// What retention knows of a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RetainedSnapshot {
    pub(crate) id: SnapshotId,
    pub(crate) trigger: SnapshotTrigger,
    pub(crate) created_at: Timestamp,
}

/// One retention policy. `None` is no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Policy {
    pub(crate) keep_last: Option<i64>,
    pub(crate) keep_days: Option<i64>,
    pub(crate) rule: KeepRule,
}

impl Policy {
    /// The auto policy of a config.
    pub(crate) const fn auto_of(config: &BackupConfig) -> Self {
        Self {
            keep_last: config.auto_keep_last,
            keep_days: config.auto_keep_days,
            rule: config.auto_keep_rule,
        }
    }

    /// The manual policy of a config.
    pub(crate) const fn manual_of(config: &BackupConfig) -> Self {
        Self {
            keep_last: config.manual_keep_last,
            keep_days: config.manual_keep_days,
            rule: config.manual_keep_rule,
        }
    }

    /// Whether the snapshot at `rank` (0 is the newest of the policy) is kept.
    fn keeps(&self, rank: usize, created_at: Timestamp, now: Timestamp) -> bool {
        let in_last = self
            .keep_last
            .map(|n| i64::try_from(rank).unwrap_or(i64::MAX) < n);
        // A `created_at` in the future is newer than any limit.
        let in_days = self
            .keep_days
            .map(|days| created_at > now.saturating_sub(days.saturating_mul(DAY_MS)));
        combine(in_last, in_days, self.rule)
    }
}

/// Whether `new` can delete a snapshot that `old` keeps: the change of a policy that needs the
/// native confirmation (M4 of the security review). Pure.
///
/// That is the case for a limit added where there was none (but not a second limit that `or`
/// joins to the first: that keeps more), a lower `keep_last`, a lower `keep_days`, the rule
/// changed from `or` to `and` while both limits are set, and a limit taken away while the rule
/// was `or` with both set (the other limit alone keeps fewer). It is decided
/// by testing both policies on the snapshots at the edges of every limit (rank `n - 1` and `n`,
/// age just under and just over `d` days, and very old and very far down): both policies are
/// threshold rules, so a snapshot that only `old` keeps exists if and only if one of these does.
pub(crate) fn is_stricter(old: Policy, new: Policy) -> bool {
    // Ranks and ages in half days, so that "just under" and "just over" a limit of `d` days
    // are whole numbers: `2d - 1` and `2d + 1`.
    let mut ranks = vec![0_i64, i64::MAX];
    let mut ages = vec![0_i64, i64::MAX];
    for policy in [old, new] {
        if let Some(n) = policy.keep_last {
            ranks.extend([n.saturating_sub(1).max(0), n.max(0)]);
        }
        if let Some(days) = policy.keep_days {
            let half = days.max(0).saturating_mul(2);
            ages.extend([half.saturating_sub(1).max(0), half.saturating_add(1)]);
        }
    }
    let keeps = |policy: Policy, rank: i64, age_half_days: i64| {
        let in_last = policy.keep_last.map(|n| rank < n);
        let in_days = policy
            .keep_days
            .map(|days| age_half_days < days.saturating_mul(2));
        combine(in_last, in_days, policy.rule)
    };
    ranks.iter().any(|&rank| {
        ages.iter()
            .any(|&age| keeps(old, rank, age) && !keeps(new, rank, age))
    })
}

/// Whether a snapshot is kept, from what each limit says (`None`: no such limit).
const fn combine(in_last: Option<bool>, in_days: Option<bool>, rule: KeepRule) -> bool {
    match (in_last, in_days) {
        (None, None) => true,
        (Some(kept), None) | (None, Some(kept)) => kept,
        (Some(last), Some(days)) => match rule {
            KeepRule::Or => last || days,
            KeepRule::And => last && days,
        },
    }
}

/// A policy in words, for the confirmation: `keep all`, `keep the newest 5`, …
pub(crate) fn describe(policy: Policy) -> String {
    let plural = |n: i64, one: &str, many: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {many}")
        }
    };
    match (policy.keep_last, policy.keep_days) {
        (None, None) => "keep every snapshot".to_owned(),
        (Some(n), None) => format!("keep the newest {}", plural(n, "snapshot", "snapshots")),
        (None, Some(days)) => format!(
            "keep the snapshots of the last {}",
            plural(days, "day", "days")
        ),
        (Some(n), Some(days)) => match policy.rule {
            KeepRule::Or => format!(
                "keep the newest {}, and every snapshot of the last {}",
                plural(n, "snapshot", "snapshots"),
                plural(days, "day", "days")
            ),
            KeepRule::And => format!(
                "keep the newest {}, but only those of the last {}",
                plural(n, "snapshot", "snapshots"),
                plural(days, "day", "days")
            ),
        },
    }
}

/// Whether the manual policy covers a trigger (`manual` and `pre_restore`); else the auto one.
const fn is_manual(trigger: SnapshotTrigger) -> bool {
    !matches!(trigger, SnapshotTrigger::Auto)
}

/// The IDs of the snapshots of **one game** that the policies delete, newest first ([ADR 0029]
/// § Policies):
///
/// - The auto policy covers `auto`; the manual policy `manual` and `pre_restore`.
/// - "Newest N" counts the snapshots of the policy by `created_at`, ties broken by ID (the
///   larger ID is the newer one, as `ORDER BY created_at DESC, id DESC`).
/// - "Newer than X days" compares `created_at` with `now` − X × 24 h; a future `created_at`
///   counts as new.
/// - One limit: the rule has no effect. No limit: the policy deletes nothing.
/// - The newest snapshot of the game, of any trigger, is never deleted.
///
/// [ADR 0029]: ../../../../docs/decisions/0029-retention-and-blob-garbage-collection.md
pub(crate) fn to_delete(
    snapshots: &[RetainedSnapshot],
    auto: Policy,
    manual: Policy,
    now: Timestamp,
) -> Vec<SnapshotId> {
    let mut sorted: Vec<&RetainedSnapshot> = snapshots.iter().collect();
    sorted.sort_by_key(|s| std::cmp::Reverse((s.created_at, s.id)));
    let newest = sorted.first().map(|snapshot| snapshot.id);
    let (mut auto_rank, mut manual_rank) = (0_usize, 0_usize);
    let mut deleted = Vec::new();
    for snapshot in sorted {
        let (policy, rank) = if is_manual(snapshot.trigger) {
            manual_rank += 1;
            (manual, manual_rank - 1)
        } else {
            auto_rank += 1;
            (auto, auto_rank - 1)
        };
        if Some(snapshot.id) != newest && !policy.keeps(rank, snapshot.created_at, now) {
            deleted.push(snapshot.id);
        }
    }
    deleted
}

#[derive(sqlx::FromRow)]
struct Row {
    id: SnapshotId,
    trigger: String,
    created_at: i64,
}

/// The snapshots of a game, as retention sees them.
pub(crate) async fn snapshots_of(
    conn: &mut SqliteConnection,
    game_id: GameId,
) -> CoreResult<Vec<RetainedSnapshot>> {
    let rows: Vec<Row> =
        sqlx::query_as("SELECT id, trigger, created_at FROM backup_snapshot WHERE game_id = ?1")
            .bind(game_id)
            .fetch_all(conn)
            .await?;
    Ok(rows
        .into_iter()
        .map(|row| RetainedSnapshot {
            id: row.id,
            trigger: SnapshotTrigger::parse(&row.trigger),
            created_at: row.created_at,
        })
        .collect())
}

impl Backups {
    /// Runs the retention policies of one game, deleted or not, under the root lock (`_guard`):
    /// deletes the snapshots that [`to_delete`] names, in one transaction, and emits
    /// `backups-changed` when it deleted any. Returns how many it deleted. A game without a
    /// config has no policies: nothing is deleted. The caller runs garbage collection after it.
    ///
    /// # Errors
    ///
    /// `internal.database`.
    pub(crate) async fn retention_locked(
        &self,
        _guard: &OperationGuard,
        game_id: GameId,
        now: Timestamp,
    ) -> CoreResult<usize> {
        let deleted = crate::games::write_tx(&self.pool, async |conn: &mut SqliteConnection| {
            let Some(config) = load_config(conn, game_id).await? else {
                return Ok(0);
            };
            let snapshots = snapshots_of(conn, game_id).await?;
            let ids = to_delete(
                &snapshots,
                Policy::auto_of(&config),
                Policy::manual_of(&config),
                now,
            );
            for id in &ids {
                sqlx::query("DELETE FROM backup_snapshot WHERE id = ?1")
                    .bind(id)
                    .execute(&mut *conn)
                    .await?;
            }
            Ok(ids.len())
        })
        .await?;
        if deleted > 0 {
            tracing::info!(%game_id, deleted, "retention deleted snapshots");
            self.emit_changed(game_id);
        }
        Ok(deleted)
    }

    /// Retention for one game and then GC step 1, under the root lock: after a new snapshot of
    /// the game. Failures are logged; the snapshot stays. A restore calls it after its
    /// `pre_restore` snapshot once it no longer reads blobs.
    pub(crate) async fn retention_after_snapshot(&self, guard: &OperationGuard, game_id: GameId) {
        if let Err(error) = self
            .retention_locked(guard, game_id, crate::db::now())
            .await
        {
            tracing::warn!(%game_id, code = error.code(), "retention failed");
        }
        if let Err(error) = self.gc_db_locked(guard).await {
            tracing::warn!(code = error.code(), "garbage collection failed");
        }
    }

    /// Retention for every game that has a snapshot, soft-deleted games too, under the root lock.
    /// A failure for one game is logged, and the others still run. Returns how many snapshots
    /// it deleted.
    pub(crate) async fn retention_all_locked(
        &self,
        guard: &OperationGuard,
        now: Timestamp,
    ) -> CoreResult<usize> {
        let games: Vec<GameId> = {
            let mut conn = self.pool.acquire().await?;
            sqlx::query_scalar("SELECT DISTINCT game_id FROM backup_snapshot")
                .fetch_all(&mut *conn)
                .await?
        };
        let mut deleted = 0;
        for game_id in games {
            match self.retention_locked(guard, game_id, now).await {
                Ok(count) => deleted += count,
                Err(error) => tracing::warn!(
                    %game_id,
                    code = error.code(),
                    "retention failed for a game"
                ),
            }
        }
        Ok(deleted)
    }
}
