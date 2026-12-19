//! Game identity and mapping ([ADR 0045], [cloud.md § Game identity]): the catalog (`games`, `game_external_ids`),
//! the users' user games, the devices' mappings and the imported offsets, plus the hourly verification job.
//!
//! - **Catalog rows** for an SGDB ID ([`find_or_create_game`]): an ID that the catalog has resolves through
//!   `merged_into_game_id`. A new one is looked up through the proxy when it is on: SGDB does not know it → none is
//!   made (`games.sgdb_unknown`); SGDB knows it → the row gets SGDB's name and year and `verified_at = now()`; the
//!   proxy cannot answer now (busy, upstream failure, the request's lookup budget is spent, or the user's SGDB limit
//!   is spent) → the row is made from the sent name, unverified, as without a key, and the hourly job checks it
//!   later. Two requests that create the same ID at once end with one row: the external ID's unique key decides, and
//!   the loser re-reads.
//! - **Limits** ([`Requester`]): each try to add an ID that the catalog does not have counts against the user's limit
//!   on new catalog rows (200 an hour, burst 400); when it is spent, the call is `429 rate_limited` and nothing is
//!   made. Each SGDB check of a new ID counts against the user's SGDB limit, as a proxy request does; when that is
//!   spent, the ID takes the "cannot answer now" path, never a rejection.
//! - **Verification** ([`verify_unverified`]): a row that SGDB confirms gets SGDB's name and release year, over the
//!   sent ones, so a made-up name does not stay on a verified row. The user games keep the users' names.
//! - **User games**: one live user game per (user, catalog game), by the partial unique index; a racing insert
//!   re-reads.
//! - **Mappings** ([`apply_mapping`]): created or replaced. A replacement moves this device's sessions and imported
//!   offsets of the old user game to the new one, in the same transaction.
//! - **Imported offsets**: the first per (user, legacy key) is kept (`ON CONFLICT DO NOTHING`), only once the game
//!   is mapped.
//!
//! Every query on user data is scoped by the user (and the device where it applies).
//!
//! [ADR 0045]: ../../../docs/decisions/0045-game-identity-and-mapping.md
//! [cloud.md § Game identity]: ../../../docs/architecture/cloud.md#game-identity

use std::{collections::BTreeSet, time::Duration};

use protocol::{ImportedOffset, MAX_SGDB_ID, RESOLVE_MAX_CANDIDATES, SgdbGame, UserGame, WireTime};
use sqlx::{PgConnection, PgPool, Row, postgres::PgRow};
use time::OffsetDateTime;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use crate::{
    auth::limits::Limits,
    error::ApiError,
    sgdb_proxy::{GameLookup, SgdbProxy},
};

/// The most unverified catalog rows the verification job checks in one run.
pub const VERIFY_BATCH: i64 = 50;
/// How often the verification job runs.
pub const VERIFY_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// How deep a chain of merged catalog rows is followed.
const MAX_MERGE_DEPTH: i32 = 16;

/// The columns that [`user_game_from_row`] reads, for `user_games ug LEFT JOIN games g`.
macro_rules! user_game_columns {
    () => {
        "ug.id, ug.display_name, ug.game_id, ug.created_at, (g.verified_at IS NOT NULL) AS verified,
         (SELECT e.external_id FROM game_external_ids e
          WHERE e.game_id = ug.game_id AND e.provider = 'sgdb' ORDER BY e.id LIMIT 1) AS sgdb_id"
    };
}

fn user_game_from_row(row: &PgRow) -> Result<UserGame, ApiError> {
    let created_at: OffsetDateTime = row.try_get("created_at")?;
    let sgdb_id: Option<String> = row.try_get("sgdb_id")?;
    Ok(UserGame {
        id: row.try_get("id")?,
        display_name: row.try_get("display_name")?,
        game_id: row.try_get("game_id")?,
        // The column's CHECK allows only decimal IDs.
        sgdb_id: sgdb_id.and_then(|id| id.parse().ok()),
        verified: row.try_get("verified")?,
        created_at: WireTime::try_from(created_at)
            .map_err(|error| ApiError::internal(anyhow::anyhow!("{error}")))?,
    })
}

/// The user's user games that are not deleted, by name.
pub async fn list_user_games(
    conn: &mut PgConnection,
    user_id: Uuid,
) -> Result<Vec<UserGame>, ApiError> {
    let rows = sqlx::query(concat!(
        "SELECT ",
        user_game_columns!(),
        " FROM user_games ug LEFT JOIN games g ON g.id = ug.game_id
         WHERE ug.user_id = $1 AND ug.deleted_at IS NULL
         ORDER BY lower(ug.display_name), ug.id"
    ))
    .bind(user_id)
    .fetch_all(&mut *conn)
    .await?;
    rows.iter().map(user_game_from_row).collect()
}

/// One of the user's user games that is not deleted. Another user's or a deleted one is `None`.
pub async fn load_user_game(
    conn: &mut PgConnection,
    user_id: Uuid,
    id: Uuid,
) -> Result<Option<UserGame>, ApiError> {
    let row = sqlx::query(concat!(
        "SELECT ",
        user_game_columns!(),
        " FROM user_games ug LEFT JOIN games g ON g.id = ug.game_id
         WHERE ug.id = $1 AND ug.user_id = $2 AND ug.deleted_at IS NULL"
    ))
    .bind(id)
    .bind(user_id)
    .fetch_optional(&mut *conn)
    .await?;
    row.as_ref().map(user_game_from_row).transpose()
}

/// The end of a chain of merged catalog rows: the row that `game_id` resolves to.
async fn resolve_merges(conn: &mut PgConnection, game_id: Uuid) -> Result<Uuid, sqlx::Error> {
    let end: Option<Uuid> = sqlx::query_scalar(
        "WITH RECURSIVE chain (id, next, depth) AS (
             SELECT id, merged_into_game_id, 0 FROM games WHERE id = $1
             UNION ALL
             SELECT g.id, g.merged_into_game_id, c.depth + 1
             FROM games g JOIN chain c ON g.id = c.next
             WHERE c.depth < $2
         )
         SELECT id FROM chain WHERE next IS NULL LIMIT 1",
    )
    .bind(game_id)
    .bind(MAX_MERGE_DEPTH)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(end.unwrap_or(game_id))
}

/// The catalog game of an SGDB ID, after merges, if the catalog has it.
pub async fn catalog_game(
    conn: &mut PgConnection,
    sgdb_id: u64,
) -> Result<Option<Uuid>, sqlx::Error> {
    let game: Option<Uuid> = sqlx::query_scalar(
        "SELECT game_id FROM game_external_ids WHERE provider = 'sgdb' AND external_id = $1",
    )
    .bind(sgdb_id.to_string())
    .fetch_optional(&mut *conn)
    .await?;
    match game {
        Some(game) => Ok(Some(resolve_merges(conn, game).await?)),
        None => Ok(None),
    }
}

/// How [`find_or_create_game`] may check a new SGDB ID.
pub enum Lookup<'a> {
    /// The proxy is off: no check, the row stays unverified.
    Off,
    /// Ask the proxy.
    Proxy(&'a SgdbProxy),
    /// The proxy is on, but this request may not wait for it any more: treated as "cannot answer now".
    BudgetSpent,
}

/// The user for whom [`find_or_create_game`] adds a catalog row: their limits on new rows and on SGDB checks apply.
#[derive(Debug, Clone, Copy)]
pub struct Requester<'a> {
    pub limits: &'a Limits,
    pub user_id: Uuid,
}

/// The outcome of [`find_or_create_game`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogGame {
    Game(Uuid),
    /// SGDB does not know the ID (or it is out of range): nothing was created.
    Unknown,
}

/// Finds or creates the catalog game of an SGDB ID. See the module docs for the rules. With a [`Requester`], a new
/// row that the user's limit does not allow is `429 rate_limited`; `None` (only tests) skips the limits.
pub async fn find_or_create_game(
    pool: &PgPool,
    lookup: Lookup<'_>,
    requester: Option<Requester<'_>>,
    sgdb_id: u64,
    sent_name: &str,
) -> Result<CatalogGame, ApiError> {
    if sgdb_id == 0 || sgdb_id > MAX_SGDB_ID {
        return Ok(CatalogGame::Unknown);
    }
    let mut conn = pool.acquire().await?;
    if let Some(game) = catalog_game(&mut conn, sgdb_id).await? {
        return Ok(CatalogGame::Game(game));
    }
    drop(conn);

    // Before the SGDB check: a request that may not add a row spends none of the upstream budget.
    let lookup = match requester {
        Some(requester) => {
            requester.limits.check_new_game(requester.user_id)?;
            match lookup {
                Lookup::Proxy(_) if requester.limits.check_sgdb(requester.user_id).is_err() => {
                    Lookup::BudgetSpent
                }
                lookup => lookup,
            }
        }
        None => lookup,
    };

    // No pooled connection is held while SGDB is asked.
    let (name, release_year, verified) = match lookup {
        Lookup::Proxy(proxy) => match proxy.lookup_game(sgdb_id).await {
            GameLookup::Found(game) => (game.name, game.release_year, true),
            GameLookup::NotFound => return Ok(CatalogGame::Unknown),
            GameLookup::Unavailable => (sent_name.to_owned(), None, false),
        },
        Lookup::Off | Lookup::BudgetSpent => (sent_name.to_owned(), None, false),
    };
    let name = catalog_name(&name);

    let mut tx = pool.begin().await?;
    let game_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO games (id, name, release_year, verified_at, created_at)
         VALUES ($1, $2, $3, CASE WHEN $4 THEN now() END, now())",
    )
    .bind(game_id)
    .bind(&name)
    .bind(catalog_year(release_year))
    .bind(verified)
    .execute(&mut *tx)
    .await?;
    // The unique key on (provider, external_id) decides a race: the second insert waits for the first and then
    // inserts nothing.
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO game_external_ids (id, game_id, provider, external_id) VALUES ($1, $2, 'sgdb', $3)
         ON CONFLICT (provider, external_id) DO NOTHING
         RETURNING game_id",
    )
    .bind(Uuid::now_v7())
    .bind(game_id)
    .bind(sgdb_id.to_string())
    .fetch_optional(&mut *tx)
    .await?;
    if inserted.is_some() {
        tx.commit().await?;
        return Ok(CatalogGame::Game(game_id));
    }
    // Another request created it: drop this row, use that one.
    tx.rollback().await?;
    let mut conn = pool.acquire().await?;
    catalog_game(&mut conn, sgdb_id)
        .await?
        .map(CatalogGame::Game)
        .ok_or_else(|| {
            ApiError::internal(anyhow::anyhow!(
                "the SGDB ID {sgdb_id} vanished from the catalog"
            ))
        })
}

/// A name as the catalog stores it: at most 500 characters.
fn catalog_name(name: &str) -> String {
    name.chars().take(500).collect()
}

/// A release year as the catalog stores it: 1 to 9999, else none.
fn catalog_year(year: Option<i32>) -> Option<i32> {
    year.filter(|year| (1..=9999).contains(year))
}

/// Marks an unverified catalog row verified with SGDB's name and release year, over the ones it was made with. A
/// row that is verified already is left as it is.
async fn mark_verified(pool: &PgPool, game_id: Uuid, game: &SgdbGame) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE games SET verified_at = now(), name = $2, release_year = $3, updated_at = now()
         WHERE id = $1 AND verified_at IS NULL",
    )
    .bind(game_id)
    .bind(catalog_name(&game.name))
    .bind(catalog_year(game.release_year))
    .execute(pool)
    .await?;
    Ok(())
}

/// The user's live user game of a catalog game, created with `name` when there is none.
pub async fn user_game_for(
    conn: &mut PgConnection,
    user_id: Uuid,
    game_id: Uuid,
    name: &str,
) -> Result<Uuid, sqlx::Error> {
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO user_games (id, user_id, game_id, display_name, created_at) VALUES ($1, $2, $3, $4, now())
         ON CONFLICT (user_id, game_id) WHERE game_id IS NOT NULL AND deleted_at IS NULL DO NOTHING
         RETURNING id",
    )
    .bind(Uuid::now_v7())
    .bind(user_id)
    .bind(game_id)
    .bind(name)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(id) = inserted {
        return Ok(id);
    }
    sqlx::query_scalar(
        "SELECT id FROM user_games WHERE user_id = $1 AND game_id = $2 AND deleted_at IS NULL",
    )
    .bind(user_id)
    .bind(game_id)
    .fetch_one(&mut *conn)
    .await
}

/// A new unidentified user game.
pub async fn create_unidentified(
    conn: &mut PgConnection,
    user_id: Uuid,
    name: &str,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO user_games (id, user_id, display_name, created_at) VALUES ($1, $2, $3, now())",
    )
    .bind(id)
    .bind(user_id)
    .bind(name)
    .execute(&mut *conn)
    .await?;
    Ok(id)
}

/// This device's mapping of a local game, if it points at a live user game: the user game and its catalog game
/// after merges.
pub async fn current_mapping(
    conn: &mut PgConnection,
    device_id: Uuid,
    local_game_id: Uuid,
) -> Result<Option<(Uuid, Option<Uuid>)>, sqlx::Error> {
    let row: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT ug.id, ug.game_id FROM device_game_mappings m
         JOIN user_games ug ON ug.id = m.user_game_id
         WHERE m.device_id = $1 AND m.local_game_id = $2 AND ug.deleted_at IS NULL",
    )
    .bind(device_id)
    .bind(local_game_id)
    .fetch_optional(&mut *conn)
    .await?;
    match row {
        Some((user_game, Some(game))) => {
            Ok(Some((user_game, Some(resolve_merges(conn, game).await?))))
        }
        other => Ok(other),
    }
}

/// Creates or replaces this device's mapping of a local game, then stores the imported offset. A replacement moves
/// this device's sessions and imported offsets of the old user game to the new one. Run it in a transaction.
pub async fn apply_mapping(
    conn: &mut PgConnection,
    user_id: Uuid,
    device_id: Uuid,
    local_game_id: Uuid,
    user_game_id: Uuid,
    imported: Option<ImportedOffset>,
) -> Result<(), sqlx::Error> {
    let old: Option<Uuid> = sqlx::query_scalar(
        "SELECT user_game_id FROM device_game_mappings WHERE device_id = $1 AND local_game_id = $2 FOR UPDATE",
    )
    .bind(device_id)
    .bind(local_game_id)
    .fetch_optional(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO device_game_mappings (id, device_id, local_game_id, user_game_id, created_at)
         VALUES ($1, $2, $3, $4, now())
         ON CONFLICT (device_id, local_game_id) DO UPDATE SET user_game_id = EXCLUDED.user_game_id",
    )
    .bind(Uuid::now_v7())
    .bind(device_id)
    .bind(local_game_id)
    .bind(user_game_id)
    .execute(&mut *conn)
    .await?;
    if let Some(old) = old.filter(|&old| old != user_game_id) {
        for sql in [
            "UPDATE game_sessions SET user_game_id = $3 WHERE device_id = $1 AND user_game_id = $2 AND user_id = $4",
            "UPDATE imported_offsets SET user_game_id = $3 WHERE device_id = $1 AND user_game_id = $2 AND user_id = $4",
        ] {
            sqlx::query(sql)
                .bind(device_id)
                .bind(old)
                .bind(user_game_id)
                .bind(user_id)
                .execute(&mut *conn)
                .await?;
        }
    }
    if let Some(offset) = imported {
        store_offset(conn, user_id, device_id, user_game_id, offset).await?;
    }
    Ok(())
}

/// Stores an imported offset unless the user has one for its legacy key already. The caller checked the range.
pub async fn store_offset(
    conn: &mut PgConnection,
    user_id: Uuid,
    device_id: Uuid,
    user_game_id: Uuid,
    offset: ImportedOffset,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO imported_offsets (user_id, legacy_key, user_game_id, device_id, seconds, created_at)
         VALUES ($1, $2, $3, $4, $5, now())
         ON CONFLICT (user_id, legacy_key) DO NOTHING",
    )
    .bind(user_id)
    .bind(offset.legacy_key)
    .bind(user_game_id)
    .bind(device_id)
    .bind(i64::from(offset.seconds))
    .execute(&mut *conn)
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// Candidates

/// The form two game names are compared in: NFKC, lower case, letters and digits only, words joined by one space.
pub fn normalize_name(name: &str) -> String {
    let lower = name.nfkc().collect::<String>().to_lowercase();
    lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn bigrams(text: &str) -> Vec<(char, char)> {
    let chars: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    chars.windows(2).map(|pair| (pair[0], pair[1])).collect()
}

/// How alike two game names are, from 0 to 1: 1 for the same normalized name; otherwise the Dice coefficient of
/// their character bigrams (spaces ignored), raised to at least 0.9 when one name's words all appear in the other's.
pub fn similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (normalize_name(a), normalize_name(b));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let (left, right) = (bigrams(&a), bigrams(&b));
    let dice = if left.is_empty() || right.is_empty() {
        0.0
    } else {
        let mut rest = right.clone();
        let mut shared = 0usize;
        for pair in &left {
            if let Some(index) = rest.iter().position(|other| other == pair) {
                rest.swap_remove(index);
                shared += 1;
            }
        }
        // Small counts: the conversion is exact.
        2.0 * shared as f64 / (left.len() + right.len()) as f64
    };
    let words = |text: &str| text.split(' ').map(str::to_owned).collect::<BTreeSet<_>>();
    let (wa, wb) = (words(&a), words(&b));
    if wa.is_subset(&wb) || wb.is_subset(&wa) {
        dice.max(0.9)
    } else {
        dice
    }
}

/// At most [`RESOLVE_MAX_CANDIDATES`] user games, the most similar to `name` first; ties by display name, then ID.
pub fn rank_candidates(name: &str, games: &[UserGame]) -> Vec<UserGame> {
    let mut scored: Vec<(f64, &UserGame)> = games
        .iter()
        .map(|game| (similarity(name, &game.display_name), game))
        .collect();
    scored.sort_by(|(sa, a), (sb, b)| {
        sb.total_cmp(sa)
            .then_with(|| {
                a.display_name
                    .to_lowercase()
                    .cmp(&b.display_name.to_lowercase())
            })
            .then_with(|| a.id.cmp(&b.id))
    });
    scored
        .into_iter()
        .take(RESOLVE_MAX_CANDIDATES)
        .map(|(_, game)| game.clone())
        .collect()
}

// ---------------------------------------------------------------------------------------------------------------
// The verification job

/// What one run of [`verify_unverified`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VerifyReport {
    pub verified: usize,
    pub unknown: usize,
    /// Set when the proxy could not answer; the run stopped there.
    pub stopped: bool,
}

/// Checks up to [`VERIFY_BATCH`] unverified catalog rows through the proxy, the least recently checked first. Found:
/// `verified_at` is set, and the name and release year become SGDB's ([`mark_verified`]); the users' user games keep
/// their names. SGDB does not know it: logged,
/// the row stays unverified and goes to the back of the queue. The proxy cannot answer: the run stops.
pub async fn verify_unverified(
    pool: &PgPool,
    proxy: &SgdbProxy,
) -> Result<VerifyReport, sqlx::Error> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT g.id, e.external_id FROM games g
         JOIN game_external_ids e ON e.game_id = g.id AND e.provider = 'sgdb'
         WHERE g.verified_at IS NULL AND g.merged_into_game_id IS NULL
         ORDER BY coalesce(g.updated_at, g.created_at), g.id
         LIMIT $1",
    )
    .bind(VERIFY_BATCH)
    .fetch_all(pool)
    .await?;
    let mut report = VerifyReport::default();
    for (game_id, external_id) in rows {
        let Ok(sgdb_id) = external_id.parse::<u64>() else {
            continue;
        };
        match proxy.lookup_game(sgdb_id).await {
            GameLookup::Found(game) => {
                mark_verified(pool, game_id, &game).await?;
                report.verified += 1;
            }
            GameLookup::NotFound => {
                tracing::warn!(%game_id, sgdb_id, "SteamGridDB does not know a catalog game; it stays unverified");
                sqlx::query("UPDATE games SET updated_at = now() WHERE id = $1")
                    .bind(game_id)
                    .execute(pool)
                    .await?;
                report.unknown += 1;
            }
            GameLookup::Unavailable => {
                report.stopped = true;
                break;
            }
        }
    }
    Ok(report)
}

/// Runs [`verify_unverified`] every [`VERIFY_INTERVAL`], the first time at once. Only started with the proxy on.
pub fn spawn_verifier(
    pool: PgPool,
    proxy: std::sync::Arc<SgdbProxy>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(VERIFY_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            match verify_unverified(&pool, &proxy).await {
                Ok(report) => tracing::debug!(?report, "checked unverified catalog games"),
                Err(error) => {
                    tracing::warn!(
                        error = format!("{error:#}"),
                        "cannot check unverified catalog games"
                    );
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(n: u8, name: &str) -> UserGame {
        UserGame {
            id: Uuid::from_bytes([n; 16]),
            display_name: name.to_owned(),
            game_id: None,
            sgdb_id: None,
            verified: false,
            created_at: WireTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn names_are_normalized_before_they_are_compared() {
        assert_eq!(
            normalize_name("  The Witcher® 3: Wild-Hunt "),
            "the witcher 3 wild hunt"
        );
        assert_eq!(normalize_name("ＨＡＤＥＳ"), "hades");
        assert_eq!(similarity("Hades", "HADES!"), 1.0);
        assert_eq!(similarity("", "Hades"), 0.0);
        assert_eq!(similarity("!!!", "???"), 0.0);
    }

    #[test]
    fn similar_names_score_higher() {
        let hades = similarity("Hades", "Hades II");
        let typo = similarity("Hollow Knight", "Holow Knight");
        let other = similarity("Hades", "Celeste");
        assert!(hades >= 0.9, "{hades}");
        assert!(typo > 0.8 && typo < 1.0, "{typo}");
        assert!(other <= 0.2, "{other}");
        assert!(similarity("Witcher 3", "The Witcher 3: Wild Hunt") >= 0.9);
        assert!((0.0..=1.0).contains(&similarity("a", "ab")));
    }

    #[test]
    fn candidates_are_ranked_and_capped() {
        let mut games: Vec<UserGame> = (0..15)
            .map(|n| game(n, &format!("Unrelated {n}")))
            .collect();
        games.push(game(20, "Hollow Knight: Silksong"));
        games.push(game(21, "Hollow Knight"));
        games.push(game(22, "holow knight"));
        let ranked = rank_candidates("Hollow Knight", &games);
        assert_eq!(ranked.len(), RESOLVE_MAX_CANDIDATES);
        let names: Vec<&str> = ranked
            .iter()
            .take(3)
            .map(|g| g.display_name.as_str())
            .collect();
        // A one-letter typo (Dice 20/21) beats a longer name that holds every word (0.9).
        assert_eq!(
            names,
            ["Hollow Knight", "holow knight", "Hollow Knight: Silksong"]
        );
        // Ties keep a stable order: by name, then ID.
        let tied = rank_candidates("zzz", &[game(2, "b"), game(1, "a"), game(3, "a")]);
        let ids: Vec<u8> = tied.iter().map(|g| g.id.as_bytes()[0]).collect();
        assert_eq!(ids, [1, 3, 2]);
        assert!(rank_candidates("x", &[]).is_empty());
    }
}
