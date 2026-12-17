//! The plan of an import: what merge or replace does with a checked file and the database as it
//! is, without writing ([ADR 0024] § Merge, § Replace).
//!
//! The plan runs twice: in a read transaction for the import review, and again inside the write
//! transaction, where its result is applied. The database can change while the dialog is open,
//! so the second plan is the one that counts. The second plan gets the [`Review`] of the first,
//! and skips every program, address or save path that it would add or change and that is not in
//! it ([ADR 0031]).
//!
//! **Replace and save snapshots** ([ADR 0028] § Deleted games and the replace import). A game
//! that has a snapshot cannot be hard-deleted. When the file does not have its ID, it stays as a
//! soft-deleted game with its config and snapshots, and loses its `legacy_key` or `sgdb_id` when a
//! game of the file has it. When the file has its ID, the file's row replaces it as for any game.
//!
//! [ADR 0024]: ../../../../docs/decisions/0024-export-format-and-import-safety-in-m3.md
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
//! [ADR 0031]: ../../../../docs/decisions/0031-export-format-version-2-and-the-import-review.md

use std::collections::{BTreeSet, HashMap, HashSet};

use serde_json::Value;
use sqlx::SqliteConnection;
use uuid::Uuid;

use super::check::{
    At, Checked, CheckedBackupConfig, CheckedConfig, CheckedGame, CheckedMatcher, CheckedSession,
    CheckedTheme, invalid_at,
};
use super::review::{Review, ReviewEntry};
use super::{
    DeletedCounts, DroppedConfig, ImportCounts, ImportKind, ImportMode, ImportSummary,
    KeptForBackups, MAX_LISTED, SkipReason, SkippedEntry, ThemeRepair,
};
use crate::backups::BackupConfig;
use crate::error::{CoreError, CoreResult};
use crate::games::{
    LaunchConfig, MAX_CMDLINE_MATCHERS, MAX_LAUNCH_CONFIGS_PER_GAME, MAX_MATCHERS_PER_GAME,
    validate,
};
use crate::ids::{GameId, LaunchConfigId, LocalUserId, MatcherId, SessionId, ThemeProfileId};
use crate::model::{LaunchKind, MatcherKind, Timestamp};
use crate::sessions::{MANUAL_EARLIEST_START, MANUAL_MAX_DURATION_S};
use crate::settings::{self, REGISTRY, STARTUP_LAUNCH_ON_LOGIN, SettingDef, SettingScope};
use crate::themes::{self, DARK_ID, LIGHT_ID, MAX_CUSTOM_THEMES, MAX_THEME_NAME_CHARS};
use crate::tracker::UnwrittenSession;

/// What an import writes, and its summary.
#[derive(Debug)]
pub(crate) struct Plan<'a> {
    pub(crate) summary: ImportSummary,
    pub(crate) mode: ImportMode,
    /// Replace: every game in the database before the import that is deleted with all it has,
    /// or whose row the file replaces. Their image folders are removed after the commit.
    pub(crate) deleted_games: Vec<GameId>,
    /// Replace: the games kept as soft-deleted games for their snapshots, with what they lose.
    pub(crate) kept_games: Vec<KeptForBackups>,
    pub(crate) game_inserts: Vec<&'a CheckedGame>,
    pub(crate) game_updates: Vec<&'a CheckedGame>,
    pub(crate) config_inserts: Vec<&'a CheckedConfig>,
    pub(crate) config_updates: Vec<&'a CheckedConfig>,
    /// The default config the file names for a game, when it differs from the database's.
    pub(crate) defaults: Vec<(GameId, LaunchConfigId)>,
    /// In file order; `true` inserts, `false` updates. The order matters: each one was checked
    /// against the state the ones before it leave.
    pub(crate) matchers: Vec<(&'a CheckedMatcher, bool)>,
    pub(crate) session_inserts: Vec<&'a CheckedSession>,
    /// Backup configs to insert, or to write over the game's config.
    pub(crate) backup_configs: Vec<&'a CheckedBackupConfig>,
    /// With the name each gets: a number is added when another theme has the name.
    pub(crate) theme_inserts: Vec<(&'a CheckedTheme, String)>,
    pub(crate) theme_updates: Vec<(&'a CheckedTheme, String)>,
    /// Settings to write, in file order.
    pub(crate) settings: Vec<(&'static SettingDef, &'a Value)>,
    /// Every game whose row, configs, matchers or sessions the import changes.
    pub(crate) touched: BTreeSet<GameId>,
    /// The programs, addresses and save paths that the import adds or changes.
    pub(crate) review: Review,
}

/// A game row as the plan compares it.
#[derive(Debug, sqlx::FromRow)]
struct DbGame {
    id: GameId,
    name: String,
    sgdb_id: Option<i64>,
    imported_seconds: i64,
    legacy_key: Option<Uuid>,
    is_deleted: bool,
}

/// The sessions of one game in the database, for the overlap rule: sorted by start, with the
/// latest end of every prefix. A running session ends at `i64::MAX`.
#[derive(Debug, Default)]
struct Intervals {
    starts: Vec<Timestamp>,
    max_end: Vec<Timestamp>,
}

impl Intervals {
    fn build(mut rows: Vec<(Timestamp, Timestamp)>) -> Self {
        rows.sort_unstable();
        let mut max_end = Vec::with_capacity(rows.len());
        let mut latest = Timestamp::MIN;
        for (_, end) in &rows {
            latest = latest.max(*end);
            max_end.push(latest);
        }
        Self {
            starts: rows.into_iter().map(|(start, _)| start).collect(),
            max_end,
        }
    }

    /// Whether `[start, end)` overlaps a session: one starts before `end` and ends after `start`
    /// (half-open, as `sessions::overlaps`).
    fn overlaps(&self, start: Timestamp, end: Timestamp) -> bool {
        let before_end = self.starts.partition_point(|s| *s < end);
        before_end > 0 && self.max_end[before_end - 1] > start
    }
}

/// Builds the summary as the plan goes.
struct Tally {
    summary: ImportSummary,
}

impl Tally {
    fn skip(&mut self, kind: ImportKind, id: Uuid, reason: SkipReason) {
        self.counts(kind).skipped += 1;
        self.summary.skipped_total += 1;
        if self.summary.skipped.len() < MAX_LISTED {
            self.summary.skipped.push(SkippedEntry { kind, id, reason });
        }
    }

    fn counts(&mut self, kind: ImportKind) -> &mut ImportCounts {
        match kind {
            ImportKind::Game => &mut self.summary.games,
            ImportKind::LaunchConfig => &mut self.summary.launch_configs,
            ImportKind::Matcher => &mut self.summary.matchers,
            ImportKind::Session => &mut self.summary.sessions,
            ImportKind::Theme => &mut self.summary.themes,
            ImportKind::BackupConfig => &mut self.summary.backup_configs,
        }
    }
}

/// Whether a launch config adds or changes a program or an address: it is new, or its kind, its
/// target or (for a program) its arguments differ.
fn changes_what_runs(db: Option<&LaunchConfig>, config: &CheckedConfig) -> bool {
    db.is_none_or(|db| {
        db.kind != config.kind
            || db.target != config.target
            || (config.kind == LaunchKind::Executable
                && db.launch_arguments != config.launch_arguments)
    })
}

/// The review entry of a launch config.
fn review_entry(config: &CheckedConfig) -> ReviewEntry {
    match config.kind {
        LaunchKind::Executable => ReviewEntry::Program {
            owner: config.id.as_uuid(),
            target: config.target.clone(),
            arguments: config.launch_arguments.clone(),
        },
        LaunchKind::Uri => ReviewEntry::Address {
            owner: config.id.as_uuid(),
            uri: config.target.clone(),
        },
    }
}

/// Whether two backup configs hold the same values. The timestamps are not compared.
fn same_backup_config(a: &BackupConfig, b: &BackupConfig) -> bool {
    a.save_path == b.save_path
        && a.include_globs == b.include_globs
        && a.exclude_globs == b.exclude_globs
        && a.auto_enabled == b.auto_enabled
        && a.min_session_minutes == b.min_session_minutes
        && a.auto_keep_last == b.auto_keep_last
        && a.auto_keep_days == b.auto_keep_days
        && a.auto_keep_rule == b.auto_keep_rule
        && a.manual_keep_last == b.manual_keep_last
        && a.manual_keep_days == b.manual_keep_days
        && a.manual_keep_rule == b.manual_keep_rule
}

/// Why a session is out of bounds, if it is: the cloud's bounds, and no end after `now`. The
/// last one is stricter than the cloud's 5 minutes of slack: the overlap rule of ADR 0025 holds
/// only while nothing ends after the `now` read with the tracker's unwritten sessions.
pub(crate) fn session_bounds(
    started_at: Timestamp,
    ended_at: Timestamp,
    now: Timestamp,
) -> Option<SkipReason> {
    if ended_at < started_at {
        Some(SkipReason::EndsBeforeStart)
    } else if started_at < MANUAL_EARLIEST_START {
        Some(SkipReason::StartsBefore2000)
    } else if ended_at.saturating_sub(started_at) > MANUAL_MAX_DURATION_S * 1000 {
        Some(SkipReason::LongerThan7Days)
    } else if ended_at > now {
        Some(SkipReason::EndsInFuture)
    } else {
        None
    }
}

/// `name`, or `name (2)`, `name (3)`, … : the first whose [`themes::name_key`] is not in
/// `taken`, cut to fit [`MAX_THEME_NAME_CHARS`].
fn free_theme_name(taken: &HashMap<String, ThemeProfileId>, name: &str) -> String {
    if !taken.contains_key(&themes::name_key(name)) {
        return name.to_owned();
    }
    // `taken` has at most MAX_CUSTOM_THEMES + MAX_THEMES + 2 names, so one of these is free.
    (2..)
        .map(|n| {
            let suffix = format!(" ({n})");
            let room = MAX_THEME_NAME_CHARS.saturating_sub(suffix.chars().count());
            let cut: String = name.chars().take(room).collect();
            format!("{}{suffix}", cut.trim_end())
        })
        .find(|candidate| !taken.contains_key(&themes::name_key(candidate)))
        .unwrap_or_else(|| name.to_owned())
}

fn count(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// Plans the import of `checked` in `mode`. `now` and `unwritten` come from the sessions
/// service, read under the tracker's lock. `reviewed` is `None` for the plan of the review, and
/// the review of that plan for the plan that is written: then a program, address or save path
/// that is not in it is skipped (`not_reviewed`).
///
/// # Errors
///
/// - `transfer.session_running` for a replace while a session runs or the tracker has one it
///   has not written
/// - `transfer.invalid_file` for a reference to a game that is neither in the file nor in the
///   database, and for a cap that the database and the file together exceed
/// - `internal.database`
#[allow(clippy::too_many_lines)]
pub(crate) async fn plan<'a>(
    conn: &mut SqliteConnection,
    user: LocalUserId,
    checked: &'a Checked,
    mode: ImportMode,
    now: Timestamp,
    unwritten: &[UnwrittenSession],
    reviewed: Option<&Review>,
) -> CoreResult<Plan<'a>> {
    let replace = mode == ImportMode::Replace;
    let mut tally = Tally {
        summary: ImportSummary::empty(mode),
    };
    let mut plan = Plan {
        summary: ImportSummary::empty(mode),
        mode,
        deleted_games: Vec::new(),
        kept_games: Vec::new(),
        game_inserts: Vec::new(),
        game_updates: Vec::new(),
        config_inserts: Vec::new(),
        config_updates: Vec::new(),
        defaults: Vec::new(),
        matchers: Vec::new(),
        session_inserts: Vec::new(),
        backup_configs: Vec::new(),
        theme_inserts: Vec::new(),
        theme_updates: Vec::new(),
        settings: Vec::new(),
        touched: BTreeSet::new(),
        review: Review::default(),
    };
    // Replace: the games that have snapshots, which are not hard-deleted.
    let mut with_snapshots: Vec<DbGame> = Vec::new();

    if replace {
        let running: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM game_session WHERE ended_at IS NULL)")
                .fetch_one(&mut *conn)
                .await?;
        if running || !unwritten.is_empty() {
            return Err(CoreError::TransferSessionRunning);
        }
        plan.deleted_games = sqlx::query_scalar("SELECT id FROM game ORDER BY id")
            .fetch_all(&mut *conn)
            .await?;
        with_snapshots = sqlx::query_as(
            "SELECT id, name, sgdb_id, imported_seconds, legacy_key, is_deleted FROM game
             WHERE id IN (SELECT game_id FROM backup_snapshot) ORDER BY id",
        )
        .fetch_all(&mut *conn)
        .await?;
        let (games, launch_configs, matchers, sessions, themes): (i64, i64, i64, i64, i64) =
            sqlx::query_as(
                "SELECT (SELECT count(*) FROM game),
                        (SELECT count(*) FROM game_launch_config),
                        (SELECT count(*) FROM game_processes),
                        (SELECT count(*) FROM game_session),
                        (SELECT count(*) FROM theme_profile
                         WHERE local_user_id = ?1 AND is_builtin = 0)",
            )
            .bind(user)
            .fetch_one(&mut *conn)
            .await?;
        let as_u32 = |n: i64| u32::try_from(n).unwrap_or(u32::MAX);
        tally.summary.deleted = Some(DeletedCounts {
            games: as_u32(games),
            launch_configs: as_u32(launch_configs),
            matchers: as_u32(matchers),
            sessions: as_u32(sessions),
            themes: as_u32(themes),
            games_kept_for_backups: 0,
        });
    }

    // Games. In replace mode the database counts as empty: everything in it goes.
    let db_games: HashMap<GameId, DbGame> = if replace {
        HashMap::new()
    } else {
        sqlx::query_as::<_, DbGame>(
            "SELECT id, name, sgdb_id, imported_seconds, legacy_key, is_deleted FROM game",
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|g| (g.id, g))
        .collect()
    };
    let sgdb_owner: HashMap<i64, GameId> = db_games
        .values()
        .filter_map(|g| g.sgdb_id.map(|s| (s, g.id)))
        .collect();
    let legacy_owner: HashMap<Uuid, GameId> = db_games
        .values()
        .filter_map(|g| g.legacy_key.map(|k| (k, g.id)))
        .collect();
    let mut is_deleted: HashMap<GameId, bool> =
        db_games.values().map(|g| (g.id, g.is_deleted)).collect();
    let mut skipped_games: HashSet<GameId> = HashSet::new();
    for game in &checked.games {
        let id = game.id.as_uuid();
        let taken = |owner: Option<&GameId>| owner.is_some_and(|o| *o != game.id);
        if taken(game.sgdb_id.and_then(|s| sgdb_owner.get(&s))) {
            skipped_games.insert(game.id);
            tally.skip(ImportKind::Game, id, SkipReason::SgdbIdTaken);
            continue;
        }
        if taken(game.legacy_key.and_then(|k| legacy_owner.get(&k))) {
            skipped_games.insert(game.id);
            tally.skip(ImportKind::Game, id, SkipReason::LegacyKeyTaken);
            continue;
        }
        is_deleted.insert(game.id, game.is_deleted);
        match db_games.get(&game.id) {
            Some(db)
                if db.name == game.name
                    && db.sgdb_id == game.sgdb_id
                    && db.imported_seconds == game.imported_seconds
                    && db.legacy_key == game.legacy_key
                    && db.is_deleted == game.is_deleted =>
            {
                tally.summary.games.unchanged += 1;
            }
            Some(_) => {
                tally.summary.games.changed += 1;
                plan.game_updates.push(game);
                plan.touched.insert(game.id);
            }
            None => {
                tally.summary.games.new += 1;
                plan.game_inserts.push(game);
                plan.touched.insert(game.id);
            }
        }
    }
    let file_games: HashSet<GameId> = checked
        .games
        .iter()
        .map(|g| g.id)
        .filter(|id| !skipped_games.contains(id))
        .collect();
    if replace {
        // A game with snapshots that the file does not have stays, soft-deleted; it gives up a
        // `legacy_key` or an SGDB ID that a game of the file claims.
        let imported = || checked.games.iter().filter(|g| file_games.contains(&g.id));
        let file_keys: HashSet<Uuid> = imported().filter_map(|g| g.legacy_key).collect();
        let file_sgdb: HashSet<i64> = imported().filter_map(|g| g.sgdb_id).collect();
        for game in &with_snapshots {
            if file_games.contains(&game.id) {
                continue;
            }
            plan.kept_games.push(KeptForBackups {
                game_id: game.id,
                legacy_key_cleared: game.legacy_key.is_some_and(|k| file_keys.contains(&k)),
                sgdb_id_cleared: game.sgdb_id.is_some_and(|s| file_sgdb.contains(&s)),
            });
            plan.touched.insert(game.id);
        }
        let kept: HashSet<GameId> = plan.kept_games.iter().map(|k| k.game_id).collect();
        plan.deleted_games.retain(|id| !kept.contains(id));
        if let Some(deleted) = &mut tally.summary.deleted {
            deleted.games = count(plan.deleted_games.len());
            deleted.games_kept_for_backups = count(plan.kept_games.len());
        }
        tally.summary.kept_for_backups = plan
            .kept_games
            .iter()
            .filter(|k| k.legacy_key_cleared || k.sgdb_id_cleared)
            .take(MAX_LISTED)
            .copied()
            .collect();
    }
    // A reference: a game of the file that is imported, or a game of the database (merge).
    // `None` means "skip with its game"; an unknown game refuses the file.
    let resolve = |game_id: GameId, at: At<'_>| -> CoreResult<bool> {
        if skipped_games.contains(&game_id) {
            Ok(false)
        } else if file_games.contains(&game_id) || db_games.contains_key(&game_id) {
            Ok(true)
        } else {
            Err(invalid_at(
                at.field("game_id"),
                "names a game that is neither in the file nor in GTT",
            ))
        }
    };

    // Launch configs.
    let db_configs: HashMap<LaunchConfigId, LaunchConfig> = if replace {
        HashMap::new()
    } else {
        sqlx::query_as::<_, LaunchConfig>(
            "SELECT id, game_id, name, kind, target, launch_arguments, working_directory,
                    is_default
             FROM game_launch_config",
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|c| (c.id, c))
        .collect()
    };
    let mut config_count: HashMap<GameId, i64> = HashMap::new();
    let mut db_default: HashMap<GameId, LaunchConfigId> = HashMap::new();
    for config in db_configs.values() {
        *config_count.entry(config.game_id).or_default() += 1;
        if config.is_default {
            db_default.insert(config.game_id, config.id);
        }
    }
    for config in &checked.configs {
        let at = At::entry("launch_configs", config.index);
        let id = config.id.as_uuid();
        if !resolve(config.game_id, at)? {
            tally.skip(ImportKind::LaunchConfig, id, SkipReason::GameSkipped);
            continue;
        }
        let existing = db_configs.get(&config.id);
        if existing.is_some_and(|db| db.game_id != config.game_id) {
            tally.skip(ImportKind::LaunchConfig, id, SkipReason::OtherGame);
            continue;
        }
        if changes_what_runs(existing, config) {
            let entry = review_entry(config);
            if reviewed.is_some_and(|reviewed| !reviewed.contains(&entry)) {
                tally.skip(ImportKind::LaunchConfig, id, SkipReason::NotReviewed);
                continue;
            }
            plan.review.push(entry);
        }
        match existing {
            Some(db)
                if db.name == config.name
                    && db.kind == config.kind
                    && db.target == config.target
                    && db.launch_arguments == config.launch_arguments
                    && db.working_directory == config.working_directory =>
            {
                tally.summary.launch_configs.unchanged += 1;
            }
            Some(_) => {
                tally.summary.launch_configs.changed += 1;
                plan.config_updates.push(config);
                plan.touched.insert(config.game_id);
            }
            None => {
                let count = config_count.entry(config.game_id).or_default();
                *count += 1;
                if *count > MAX_LAUNCH_CONFIGS_PER_GAME {
                    return Err(invalid_at(
                        at,
                        "gives its game more launch configs than the limit of 16",
                    ));
                }
                tally.summary.launch_configs.new += 1;
                plan.config_inserts.push(config);
                plan.touched.insert(config.game_id);
            }
        }
        if config.is_default && db_default.get(&config.game_id) != Some(&config.id) {
            plan.defaults.push((config.game_id, config.id));
            plan.touched.insert(config.game_id);
        }
    }
    tally.summary.unconfirmed_launch_configs =
        count(plan.config_inserts.len() + plan.config_updates.len());

    // Process matchers, against the state each one before leaves.
    let db_matchers: Vec<(MatcherId, GameId, MatcherKind, String)> = if replace {
        Vec::new()
    } else {
        sqlx::query_as("SELECT id, game_id, match_kind, value FROM game_processes ORDER BY id")
            .fetch_all(&mut *conn)
            .await?
    };
    let db_matcher_game: HashMap<MatcherId, (GameId, MatcherKind, String)> = db_matchers
        .iter()
        .map(|(id, game, kind, value)| (*id, (*game, *kind, value.clone())))
        .collect();
    let mut state: HashMap<GameId, Vec<(MatcherId, MatcherKind, String)>> = HashMap::new();
    for (id, game, kind, value) in db_matchers {
        state.entry(game).or_default().push((id, kind, value));
    }
    let cmdline_total = |state: &HashMap<GameId, Vec<(MatcherId, MatcherKind, String)>>| {
        state
            .iter()
            .filter(|(game, _)| !is_deleted.get(game).copied().unwrap_or(false))
            .flat_map(|(_, list)| list)
            .filter(|(_, kind, _)| *kind == MatcherKind::CmdlineContains)
            .count()
    };
    let cmdline_before = cmdline_total(&state);
    for matcher in &checked.matchers {
        let at = At::entry("processes", matcher.index);
        let id = matcher.id.as_uuid();
        if !resolve(matcher.game_id, at)? {
            tally.skip(ImportKind::Matcher, id, SkipReason::GameSkipped);
            continue;
        }
        let existing = db_matcher_game.get(&matcher.id);
        if existing.is_some_and(|(game, _, _)| *game != matcher.game_id) {
            tally.skip(ImportKind::Matcher, id, SkipReason::OtherGame);
            continue;
        }
        let list = state.entry(matcher.game_id).or_default();
        if list.iter().any(|(other, kind, value)| {
            *other != matcher.id && *kind == matcher.kind && validate::same(value, &matcher.value)
        }) {
            tally.skip(ImportKind::Matcher, id, SkipReason::DuplicateMatcher);
            continue;
        }
        match existing {
            Some((_, kind, value)) if *kind == matcher.kind && *value == matcher.value => {
                tally.summary.matchers.unchanged += 1;
            }
            Some(_) => {
                if let Some(entry) = list.iter_mut().find(|(other, _, _)| *other == matcher.id) {
                    entry.1 = matcher.kind;
                    entry.2.clone_from(&matcher.value);
                }
                tally.summary.matchers.changed += 1;
                plan.matchers.push((matcher, false));
                plan.touched.insert(matcher.game_id);
            }
            None => {
                list.push((matcher.id, matcher.kind, matcher.value.clone()));
                if list.len() > usize::try_from(MAX_MATCHERS_PER_GAME).unwrap_or(usize::MAX) {
                    return Err(invalid_at(
                        at,
                        "gives its game more process matchers than the limit of 32",
                    ));
                }
                tally.summary.matchers.new += 1;
                plan.matchers.push((matcher, true));
                plan.touched.insert(matcher.game_id);
            }
        }
    }
    let cmdline_limit = usize::try_from(MAX_CMDLINE_MATCHERS).unwrap_or(usize::MAX);
    let cmdline_after = cmdline_total(&state);
    if cmdline_after > cmdline_limit && cmdline_after > cmdline_before {
        return Err(invalid_at(
            At::top("processes"),
            "gives all games together more command-line matchers than the limit of 64",
        ));
    }

    // Sessions.
    let (db_session_ids, intervals) = if replace {
        (HashSet::new(), HashMap::new())
    } else {
        let rows: Vec<(SessionId, GameId, Timestamp, Option<Timestamp>)> =
            sqlx::query_as("SELECT id, game_id, started_at, ended_at FROM game_session")
                .fetch_all(&mut *conn)
                .await?;
        let mut ids = HashSet::with_capacity(rows.len());
        let mut by_game: HashMap<GameId, Vec<(Timestamp, Timestamp)>> = HashMap::new();
        for (id, game, start, end) in rows {
            ids.insert(id);
            by_game
                .entry(game)
                .or_default()
                .push((start, end.unwrap_or(Timestamp::MAX)));
        }
        let intervals: HashMap<GameId, Intervals> = by_game
            .into_iter()
            .map(|(game, rows)| (game, Intervals::build(rows)))
            .collect();
        (ids, intervals)
    };
    for session in &checked.sessions {
        let at = At::entry("sessions", session.index);
        let id = session.id.as_uuid();
        if !resolve(session.game_id, at)? {
            tally.skip(ImportKind::Session, id, SkipReason::GameSkipped);
            continue;
        }
        if let Some(reason) = session_bounds(session.started_at, session.ended_at, now) {
            tally.skip(ImportKind::Session, id, reason);
            continue;
        }
        if db_session_ids.contains(&session.id) {
            tally.skip(ImportKind::Session, id, SkipReason::AlreadyPresent);
            continue;
        }
        let (start, end) = (session.started_at, session.ended_at);
        let overlaps_row = intervals
            .get(&session.game_id)
            .is_some_and(|i| i.overlaps(start, end));
        let overlaps_unwritten = unwritten.iter().any(|u| {
            u.game_id == session.game_id
                && u.started_at < end
                && u.ended_at.is_none_or(|ended| start < ended)
        });
        if overlaps_row || overlaps_unwritten {
            tally.skip(ImportKind::Session, id, SkipReason::Overlap);
            continue;
        }
        tally.summary.sessions.new += 1;
        plan.session_inserts.push(session);
        plan.touched.insert(session.game_id);
    }

    // Backup configs, matched by game. In replace mode the file decides every config of its
    // games. A dropped config is listed; it still needs a game that exists.
    for dropped in &checked.dropped_backup_configs {
        let at = At::entry("backup_configs", dropped.index);
        if !resolve(dropped.game_id, at)? {
            tally.skip(
                ImportKind::BackupConfig,
                dropped.game_id.as_uuid(),
                SkipReason::GameSkipped,
            );
            continue;
        }
        tally.summary.backup_configs_dropped_total += 1;
        if tally.summary.backup_configs_dropped.len() < MAX_LISTED {
            tally.summary.backup_configs_dropped.push(DroppedConfig {
                game_id: dropped.game_id,
                reason: dropped.reason,
            });
        }
    }
    for entry in &checked.backup_configs {
        let at = At::entry("backup_configs", entry.index);
        let config = &entry.config;
        let id = config.game_id.as_uuid();
        if !resolve(config.game_id, at)? {
            tally.skip(ImportKind::BackupConfig, id, SkipReason::GameSkipped);
            continue;
        }
        let existing = if replace {
            None
        } else {
            crate::backups::load_config(&mut *conn, config.game_id).await?
        };
        if existing
            .as_ref()
            .is_none_or(|db| db.save_path != config.save_path)
        {
            let review_entry = ReviewEntry::SaveFolder {
                owner: id,
                path: config.save_path.clone(),
            };
            if reviewed.is_some_and(|reviewed| !reviewed.contains(&review_entry)) {
                tally.skip(ImportKind::BackupConfig, id, SkipReason::NotReviewed);
                continue;
            }
            plan.review.push(review_entry);
        }
        match existing {
            Some(db) if same_backup_config(&db, config) => {
                tally.summary.backup_configs.unchanged += 1;
            }
            Some(_) => {
                tally.summary.backup_configs.changed += 1;
                plan.backup_configs.push(entry);
            }
            None => {
                tally.summary.backup_configs.new += 1;
                plan.backup_configs.push(entry);
            }
        }
    }

    // Themes. In replace mode only the built-in ones stay.
    let db_themes: Vec<(ThemeProfileId, String, bool, String)> = sqlx::query_as(
        "SELECT id, name, is_builtin, settings FROM theme_profile WHERE local_user_id = ?1",
    )
    .bind(user)
    .fetch_all(&mut *conn)
    .await?;
    let builtin: HashSet<ThemeProfileId> = db_themes
        .iter()
        .filter(|(_, _, is_builtin, _)| *is_builtin)
        .map(|(id, _, _, _)| *id)
        .chain([DARK_ID, LIGHT_ID])
        .collect();
    let custom: HashMap<ThemeProfileId, (String, String)> = if replace {
        HashMap::new()
    } else {
        db_themes
            .iter()
            .filter(|(_, _, is_builtin, _)| !*is_builtin)
            .map(|(id, name, _, settings)| (*id, (name.clone(), settings.clone())))
            .collect()
    };
    let mut taken: HashMap<String, ThemeProfileId> = db_themes
        .iter()
        .filter(|(id, _, _, _)| builtin.contains(id) || custom.contains_key(id))
        .map(|(id, name, _, _)| (themes::name_key(name), *id))
        .collect();
    let mut custom_count = custom.len();
    for theme in &checked.themes {
        if builtin.contains(&theme.id) {
            tally.skip(
                ImportKind::Theme,
                theme.id.as_uuid(),
                SkipReason::BuiltinTheme,
            );
            continue;
        }
        let existing = custom.get(&theme.id);
        if let Some((old_name, _)) = existing {
            let key = themes::name_key(old_name);
            if taken.get(&key) == Some(&theme.id) {
                taken.remove(&key);
            }
        }
        let name = free_theme_name(&taken, &theme.name);
        taken.insert(themes::name_key(&name), theme.id);
        for issue in &theme.issues {
            tally.summary.theme_repairs_total += 1;
            if tally.summary.theme_repairs.len() < super::MAX_REPAIRS {
                tally.summary.theme_repairs.push(ThemeRepair {
                    theme_id: theme.id,
                    path: issue.path.clone(),
                    code: issue.code,
                });
            }
        }
        match existing {
            Some((old_name, settings))
                if *old_name == name && themes::document_text(&theme.document)? == *settings =>
            {
                tally.summary.themes.unchanged += 1;
            }
            Some(_) => {
                tally.summary.themes.changed += 1;
                plan.theme_updates.push((theme, name));
            }
            None => {
                custom_count += 1;
                tally.summary.themes.new += 1;
                plan.theme_inserts.push((theme, name));
            }
        }
    }
    if custom_count > usize::try_from(MAX_CUSTOM_THEMES).unwrap_or(usize::MAX) {
        return Err(invalid_at(
            At::top("themes"),
            "gives GTT more themes than the limit of 500",
        ));
    }

    // Settings: the keys whose effective value changes.
    let app: HashMap<String, String> =
        sqlx::query_as("SELECT key, value FROM application_settings")
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .collect();
    let user_rows: HashMap<String, String> =
        sqlx::query_as("SELECT key, value FROM user_settings WHERE local_user_id = ?1")
            .bind(user)
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .collect();
    plan.settings = checked.settings.iter().map(|(def, v)| (*def, v)).collect();
    for def in REGISTRY {
        let rows = match def.scope {
            SettingScope::Application => &app,
            SettingScope::User => &user_rows,
        };
        let current = settings::effective(def, rows.get(def.key).map(String::as_str));
        let from_file = checked
            .settings
            .iter()
            .find(|(d, _)| d.key == def.key)
            .map(|(_, v)| v.clone());
        let after = match from_file {
            Some(value) => value,
            None if replace && def.key != STARTUP_LAUNCH_ON_LOGIN.key() => def.kind.default_value(),
            None => current.clone(),
        };
        if after != current {
            tally.summary.settings_changed.push(def.key.to_owned());
        }
    }
    tally.summary.settings_skipped_total = count(checked.skipped_settings.len());
    tally.summary.settings_skipped = checked
        .skipped_settings
        .iter()
        .take(super::MAX_REPAIRS)
        .cloned()
        .collect();

    plan.summary = tally.summary;
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intervals_find_overlaps_half_open() {
        let intervals = Intervals::build(vec![(100, 200), (300, Timestamp::MAX), (50, 60)]);
        assert!(!intervals.overlaps(0, 50));
        assert!(intervals.overlaps(0, 51));
        assert!(!intervals.overlaps(60, 100));
        assert!(intervals.overlaps(150, 160));
        assert!(!intervals.overlaps(200, 300));
        assert!(intervals.overlaps(299, 301));
        assert!(intervals.overlaps(1_000_000, 1_000_001));
        // A long session early covers a later gap.
        let nested = Intervals::build(vec![(0, 1000), (10, 20)]);
        assert!(nested.overlaps(500, 600));
    }

    #[test]
    fn session_bounds_are_the_clouds() {
        let now = 1_750_000_000_000;
        let start = 1_700_000_000_000;
        assert_eq!(session_bounds(start, start + 1000, now), None);
        assert_eq!(session_bounds(start, start, now), None);
        assert_eq!(
            session_bounds(start, start - 1, now),
            Some(SkipReason::EndsBeforeStart)
        );
        assert_eq!(
            session_bounds(MANUAL_EARLIEST_START - 1, MANUAL_EARLIEST_START + 1, now),
            Some(SkipReason::StartsBefore2000)
        );
        assert_eq!(
            session_bounds(start, start + MANUAL_MAX_DURATION_S * 1000 + 1, now),
            Some(SkipReason::LongerThan7Days)
        );
        assert_eq!(
            session_bounds(start, start + MANUAL_MAX_DURATION_S * 1000, now),
            None
        );
        assert_eq!(session_bounds(now - 1000, now, now), None);
        assert_eq!(
            session_bounds(now - 1000, now + 1, now),
            Some(SkipReason::EndsInFuture)
        );
        assert_eq!(
            session_bounds(Timestamp::MIN, Timestamp::MAX, now),
            Some(SkipReason::StartsBefore2000)
        );
        assert_eq!(
            session_bounds(Timestamp::MAX - 1, Timestamp::MAX, Timestamp::MAX),
            None
        );
        assert_eq!(
            session_bounds(Timestamp::MAX, Timestamp::MIN, now),
            Some(SkipReason::EndsBeforeStart)
        );
    }

    #[test]
    fn a_taken_theme_name_gets_a_number() {
        let id = ThemeProfileId::generate();
        let mut taken = HashMap::new();
        assert_eq!(free_theme_name(&taken, "Night"), "Night");
        taken.insert("night".to_owned(), id);
        assert_eq!(free_theme_name(&taken, "NIGHT"), "NIGHT (2)");
        taken.insert("night (2)".to_owned(), id);
        assert_eq!(free_theme_name(&taken, "Night"), "Night (3)");
        let long = "x".repeat(MAX_THEME_NAME_CHARS);
        taken.insert(long.clone(), id);
        let free = free_theme_name(&taken, &long);
        assert_eq!(free.chars().count(), MAX_THEME_NAME_CHARS);
        assert!(free.ends_with(" (2)"));
    }
}
