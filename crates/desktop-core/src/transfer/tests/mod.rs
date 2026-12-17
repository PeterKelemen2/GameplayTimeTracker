//! Tests of the JSON export and import (ADR 0024), on real temporary databases.
//!
//! - `round_trip`: export, then import into another core
//! - `merge` and `replace`: the two modes
//! - `hostile`: files that must be refused, or whose bad entries must be skipped
//! - `backups`: version 2, backup configs, the import review and the reviewed set

mod backups;
mod hostile;
mod merge;
mod replace;
mod round_trip;
// Linux only: the tests read `/proc/self/status`.
#[cfg(target_os = "linux")]
mod security_m3;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};
use uuid::Uuid;

use super::*;
use crate::Core;
use crate::error::ErrorPayload;
use crate::events::CoreEvent;
use crate::launcher::confirmation_hash;
use crate::tracker::FakeClocks;

/// The fake `now` of the sessions service.
pub(super) const NOW: Timestamp = 1_750_000_000_000;
pub(super) const HOUR: i64 = 3_600_000;

/// The UUID `n`, in the export's spelling.
pub(super) fn uid(n: u128) -> String {
    Uuid::from_u128(n).hyphenated().to_string()
}

pub(super) fn game_id(n: u128) -> GameId {
    GameId::from_uuid(Uuid::from_u128(n))
}

/// An absolute path that does not exist, in the form of the platform.
pub(super) fn absolute(name: &str) -> String {
    if cfg!(windows) {
        format!(r"C:\nowhere\{name}")
    } else {
        format!("/nowhere/{name}")
    }
}

/// Answers every confirmation the same way, and keeps the requests.
pub(super) struct Answer {
    approve: bool,
    asked: Mutex<Vec<ImportConfirmRequest>>,
}

impl Answer {
    pub(super) const fn yes() -> Self {
        Self {
            approve: true,
            asked: Mutex::new(Vec::new()),
        }
    }

    pub(super) const fn no() -> Self {
        Self {
            approve: false,
            asked: Mutex::new(Vec::new()),
        }
    }

    pub(super) fn asked(&self) -> Vec<ImportConfirmRequest> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl ImportConfirmer for Answer {
    async fn confirm(&self, request: &ImportConfirmRequest) -> Confirmation {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request.clone());
        if self.approve {
            Confirmation::Approved
        } else {
            Confirmation::Declined
        }
    }
}

pub(super) async fn core() -> Core {
    let core = Core::open_temporary().await.expect("open core");
    core.sessions().use_clocks(Arc::new(FakeClocks::new(NOW)));
    core
}

/// A valid, empty version 1 file.
pub(super) fn base() -> Value {
    json!({
        "format": "gtt-export",
        "version": 1,
        "exported_at": NOW,
        "app_version": "test",
        "games": [],
        "launch_configs": [],
        "processes": [],
        "sessions": [],
        "backup_configs": [],
        "themes": [],
        "settings": {},
    })
}

pub(super) fn game(n: u128, name: &str) -> Value {
    json!({
        "id": uid(n),
        "name": name,
        "sgdb_id": null,
        "imported_seconds": 0,
        "legacy_key": null,
        "is_deleted": false,
        "created_at": 1_000,
        "updated_at": null,
    })
}

pub(super) fn config(n: u128, game: u128, target: &str) -> Value {
    json!({
        "id": uid(n),
        "game_id": uid(game),
        "name": "Default",
        "kind": "executable",
        "target": target,
        "launch_arguments": null,
        "working_directory": null,
        "is_default": false,
        "created_at": 1_000,
        "updated_at": null,
    })
}

pub(super) fn uri_config(n: u128, game: u128, uri: &str) -> Value {
    let mut value = config(n, game, uri);
    value["kind"] = json!("uri");
    value
}

pub(super) fn process(n: u128, game: u128, kind: &str, value: &str) -> Value {
    json!({ "id": uid(n), "game_id": uid(game), "match_kind": kind, "value": value })
}

pub(super) fn session(n: u128, game: u128, started_at: i64, ended_at: i64) -> Value {
    json!({
        "id": uid(n),
        "game_id": uid(game),
        "started_at": started_at,
        "ended_at": ended_at,
        "source": "tracked",
        "visibility": "public",
        "created_at": 1_000,
        "updated_at": null,
    })
}

pub(super) fn theme(n: u128, name: &str) -> Value {
    json!({
        "id": uid(n),
        "name": name,
        "document": { "version": 1, "colors": { "background": "#101820" } },
        "created_at": 1_000,
        "updated_at": null,
    })
}

/// Pushes `entry` onto the array `array` of `file`.
pub(super) fn push(file: &mut Value, array: &str, entry: Value) {
    file[array]
        .as_array_mut()
        .expect("an array of the file")
        .push(entry);
}

pub(super) fn bytes(file: &Value) -> Vec<u8> {
    serde_json::to_vec(file).expect("serialize")
}

pub(super) async fn import(
    core: &Core,
    file: &Value,
    mode: ImportMode,
) -> CoreResult<ImportOutcome> {
    core.transfer()
        .import_bytes(bytes(file), mode, &Answer::yes())
        .await
}

/// Imports and returns the summary.
pub(super) async fn imported(core: &Core, file: &Value, mode: ImportMode) -> ImportSummary {
    match import(core, file, mode).await.expect("import") {
        ImportOutcome::Imported(summary) => *summary,
        ImportOutcome::Declined => panic!("declined"),
    }
}

pub(super) fn payload(error: &CoreError) -> ErrorPayload {
    ErrorPayload::from(error)
}

/// The context of the save path check in the tests: the Unix rules with the folders of
/// [`review::test_known_folders`], whatever the platform.
pub(super) fn context() -> crate::backups::save_path::SavePathContext {
    crate::backups::save_path::SavePathContext {
        known: review::test_known_folders(crate::games::validate::Platform::Unix),
        data_folder: "/data/gtt".to_owned(),
        backups_root: "/data/gtt/backups".to_owned(),
    }
}

/// The check of the file alone, without a database.
pub(super) fn checked(file: &Value) -> CoreResult<check::Checked> {
    check::check(&bytes(file), &context())
}

/// The error of a file that the check refuses; fails if it passes.
pub(super) fn refused(file: &Value) -> CoreError {
    match checked(file) {
        Ok(_) => panic!("the file passed: {file}"),
        Err(error) => error,
    }
}

/// `details.field` of a `transfer.invalid_file` error.
pub(super) fn field_of(error: &CoreError) -> Option<String> {
    assert_eq!(error.code(), "transfer.invalid_file", "{error:?}");
    payload(error)
        .details
        .and_then(|d| d["field"].as_str().map(str::to_owned))
}

/// The events waiting on `rx`.
pub(super) fn drain(rx: &mut tokio::sync::broadcast::Receiver<CoreEvent>) -> Vec<CoreEvent> {
    std::iter::from_fn(|| rx.try_recv().ok()).collect()
}

/// Inserts a game row, as the legacy importer or a test would.
pub(super) async fn insert_game(core: &Core, id: GameId, name: &str) {
    sqlx::query("INSERT INTO game (id, name, added_by_id, created_at) VALUES (?1, ?2, ?3, 0)")
        .bind(id)
        .bind(name)
        .bind(core.local_user_id())
        .execute(core.pool())
        .await
        .expect("insert game");
}

/// Inserts a session row. `ended_at` `None` is a running session.
pub(super) async fn insert_session(
    core: &Core,
    id: SessionId,
    game: GameId,
    started_at: Timestamp,
    ended_at: Option<Timestamp>,
) {
    sqlx::query(
        "INSERT INTO game_session (id, game_id, local_user_id, started_at, ended_at,
                                   last_activity_at, source, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, coalesce(?5, ?4), 'tracked', 0)",
    )
    .bind(id)
    .bind(game)
    .bind(core.local_user_id())
    .bind(started_at)
    .bind(ended_at)
    .execute(core.pool())
    .await
    .expect("insert session");
}

pub(super) async fn count(core: &Core, table: &str) -> i64 {
    let sql = match table {
        "game" => "SELECT count(*) FROM game",
        "game_session" => "SELECT count(*) FROM game_session",
        "game_launch_config" => "SELECT count(*) FROM game_launch_config",
        "game_processes" => "SELECT count(*) FROM game_processes",
        other => panic!("no count for {other}"),
    };
    sqlx::query_scalar(sql)
        .fetch_one(core.pool())
        .await
        .expect("count")
}

/// A game row: id, name, sgdb_id, imported_seconds, legacy_key, is_deleted, created_at,
/// updated_at.
type GameSnap = (
    GameId,
    String,
    Option<i64>,
    i64,
    Option<Uuid>,
    bool,
    i64,
    Option<i64>,
);

/// Every row an export carries, as the database holds it, without the columns that are never
/// exported (`confirmed_hash`, `target_key`, image paths, `icon_source`, user IDs).
#[derive(Debug, PartialEq)]
pub(super) struct Snapshot {
    games: Vec<GameSnap>,
    configs: Vec<ConfigSnap>,
    matchers: Vec<(MatcherId, GameId, MatcherKind, String)>,
    sessions: Vec<SessionSnap>,
    themes: Vec<(ThemeProfileId, String, String, i64, Option<i64>)>,
    settings: BTreeMap<String, Value>,
}

#[derive(Debug, PartialEq, sqlx::FromRow)]
pub(super) struct ConfigSnap {
    id: LaunchConfigId,
    game_id: GameId,
    name: String,
    kind: LaunchKind,
    target: String,
    launch_arguments: Option<String>,
    working_directory: Option<String>,
    is_default: bool,
    created_at: i64,
    updated_at: Option<i64>,
}

#[derive(Debug, PartialEq, sqlx::FromRow)]
pub(super) struct SessionSnap {
    id: SessionId,
    game_id: GameId,
    started_at: i64,
    ended_at: Option<i64>,
    last_activity_at: Option<i64>,
    source: SessionSource,
    visibility: Visibility,
    created_at: i64,
    updated_at: Option<i64>,
}

pub(super) async fn snapshot(core: &Core) -> Snapshot {
    let pool = core.pool();
    let mut settings = core.settings().get_all().await.expect("settings");
    settings.remove(STARTUP_LAUNCH_ON_LOGIN.key());
    Snapshot {
        games: sqlx::query_as(
            "SELECT id, name, sgdb_id, imported_seconds, legacy_key, is_deleted, created_at,
                    updated_at FROM game ORDER BY id",
        )
        .fetch_all(pool)
        .await
        .expect("games"),
        configs: sqlx::query_as(
            "SELECT id, game_id, name, kind, target, launch_arguments, working_directory,
                    is_default, created_at, updated_at FROM game_launch_config ORDER BY id",
        )
        .fetch_all(pool)
        .await
        .expect("configs"),
        matchers: sqlx::query_as(
            "SELECT id, game_id, match_kind, value FROM game_processes ORDER BY id",
        )
        .fetch_all(pool)
        .await
        .expect("matchers"),
        sessions: sqlx::query_as(
            "SELECT id, game_id, started_at, ended_at, last_activity_at, source, visibility,
                    created_at, updated_at FROM game_session ORDER BY id",
        )
        .fetch_all(pool)
        .await
        .expect("sessions"),
        themes: sqlx::query_as(
            "SELECT id, name, settings, created_at, updated_at FROM theme_profile
             WHERE is_builtin = 0 ORDER BY id",
        )
        .fetch_all(pool)
        .await
        .expect("themes"),
        settings,
    }
}

/// The `confirmed_hash` of a launch config.
pub(super) async fn confirmed_hash(core: &Core, id: LaunchConfigId) -> Option<Vec<u8>> {
    sqlx::query_scalar("SELECT confirmed_hash FROM game_launch_config WHERE id = ?1")
        .bind(id)
        .fetch_one(core.pool())
        .await
        .expect("config")
}

/// Stores the confirmation of a launch config, as the launcher does after the native dialog.
pub(super) async fn confirm_config(core: &Core, config: &crate::games::LaunchConfig) {
    let hash = confirmation_hash(
        config.kind,
        &config.target,
        config.launch_arguments.as_deref(),
        config.working_directory.as_deref(),
    );
    sqlx::query("UPDATE game_launch_config SET confirmed_hash = ?2 WHERE id = ?1")
        .bind(config.id)
        .bind(hash.as_slice())
        .execute(core.pool())
        .await
        .expect("confirm");
}

/// The invariant of ADR 0009 for every game: the total is the ended sessions plus the offset.
pub(super) async fn assert_totals_add_up(core: &Core) {
    let rows: Vec<(GameId, i64, i64)> = sqlx::query_as(
        "SELECT g.id, t.total_seconds,
                coalesce((SELECT sum(ended_at - started_at) FROM game_session
                          WHERE game_id = g.id AND ended_at IS NOT NULL), 0) / 1000
                    + g.imported_seconds
         FROM game AS g JOIN game_totals AS t ON t.game_id = g.id",
    )
    .fetch_all(core.pool())
    .await
    .expect("totals");
    for (game, total, expected) in rows {
        assert_eq!(total, expected, "game {game}");
    }
}

#[test]
fn the_export_file_name_has_the_utc_date() {
    assert_eq!(export_file_name(NOW), "gtt-export-2025-06-15.json");
    assert_eq!(export_file_name(0), "gtt-export-1970-01-01.json");
}

#[test]
fn the_confirmation_shows_counts_and_never_a_name() {
    let mut summary = ImportSummary::empty(ImportMode::Merge);
    summary.games.new = 3;
    summary.unconfirmed_launch_configs = 2;
    let request = confirm_request(&summary, &Review::default());
    assert_eq!(request.title, "Import this file?");
    assert_eq!(request.approve, "Import");
    assert!(request.message.contains("Games: 3 new, 0 changed"));
    assert!(!request.message.contains("Settings that change"));

    // The registry keys that change are named; a key the registry does not know is not.
    summary.settings_changed = vec![
        "data.backup_db_on_exit".to_owned(),
        "tracking.poll_interval_ms".to_owned(),
        "Program: /usr/bin/evil".to_owned(),
    ];
    let request = confirm_request(&summary, &Review::default());
    assert!(request.message.contains("Settings: 2 change, 0 skipped"));
    assert!(
        request
            .message
            .contains("Settings that change: data.backup_db_on_exit, tracking.poll_interval_ms\n")
    );
    assert!(!request.message.contains("evil"));
    summary.settings_changed.clear();
    assert!(
        request
            .message
            .contains("2 launch configs are new or changed")
    );
    assert!(
        request
            .message
            .contains("backup of the database is made first")
    );

    summary.mode = ImportMode::Replace;
    summary.deleted = Some(DeletedCounts {
        games: 7,
        sessions: 70,
        ..DeletedCounts::default()
    });
    let request = confirm_request(&summary, &Review::default());
    assert_eq!(request.approve, "Replace");
    assert!(request.title.contains("Replace all data"));
    assert!(request.message.contains("ALL games, sessions"));
    assert!(request.message.contains("Deleted: 7 games, 70 sessions"));
    assert!(
        request
            .message
            .contains("backup of the database is made first")
    );
    // Fixed text only: no control or bidi characters can be in it.
    assert!(
        !request
            .message
            .chars()
            .any(|c| (c.is_control() && c != '\n') || ('\u{202a}'..='\u{202e}').contains(&c))
    );
}

#[tokio::test]
async fn hostile_names_never_reach_the_confirmation() {
    let core = core().await;
    let mut file = base();
    let name = format!("Hades{}Program: /usr/bin/evil", " ".repeat(150));
    push(&mut file, "games", game(1, &name));
    let answer = Answer::no();
    let outcome = core
        .transfer()
        .import_bytes(bytes(&file), ImportMode::Merge, &answer)
        .await
        .expect("import");
    assert_eq!(outcome, ImportOutcome::Declined);
    let asked = answer.asked();
    assert_eq!(asked.len(), 1);
    assert!(!asked[0].message.contains("Hades"), "{}", asked[0].message);
    assert!(!asked[0].message.contains("evil"), "{}", asked[0].message);
}

#[tokio::test]
async fn a_declined_import_writes_nothing_and_makes_no_backup() {
    let core = core().await;
    let mut file = base();
    push(&mut file, "games", game(1, "Hades"));
    let before = snapshot(&core).await;
    let outcome = core
        .transfer()
        .import_bytes(bytes(&file), ImportMode::Replace, &Answer::no())
        .await
        .expect("import");
    assert_eq!(outcome, ImportOutcome::Declined);
    assert_eq!(snapshot(&core).await, before);
    assert!(!core.db_backups().folder().exists());
}

#[tokio::test]
async fn a_failed_pre_import_backup_stops_the_import_before_any_write() {
    let core = core().await;
    let folder = core.db_backups().folder().to_owned();
    std::fs::create_dir_all(folder.parent().expect("parent")).expect("mkdir");
    // A file where the backup folder should be: the backup cannot be made.
    std::fs::write(&folder, "a file").expect("write");
    insert_game(&core, game_id(9), "Kept").await;
    let before = snapshot(&core).await;
    let mut file = base();
    push(&mut file, "games", game(1, "Hades"));
    for mode in [ImportMode::Merge, ImportMode::Replace] {
        let error = import(&core, &file, mode).await.expect_err("no backup");
        assert_eq!(error.code(), "transfer.backup_failed");
        assert_eq!(snapshot(&core).await, before);
    }
}

#[tokio::test]
async fn every_import_makes_a_pre_import_backup_first() {
    let core = core().await;
    let mut file = base();
    push(&mut file, "games", game(1, "Hades"));
    imported(&core, &file, ImportMode::Merge).await;
    let names: Vec<String> = std::fs::read_dir(core.db_backups().folder())
        .expect("backups")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
    assert!(names[0].starts_with("pre-import-"), "{names:?}");
}

#[tokio::test]
async fn the_outcome_serializes_with_its_tag() {
    let summary = ImportSummary::empty(ImportMode::Merge);
    let json = serde_json::to_value(ImportOutcome::Imported(Box::new(summary))).expect("json");
    assert_eq!(json["outcome"], "imported");
    assert_eq!(json["summary"]["mode"], "merge");
    let json = serde_json::to_value(ImportOutcome::Declined).expect("json");
    assert_eq!(json, json!({ "outcome": "declined" }));
}
