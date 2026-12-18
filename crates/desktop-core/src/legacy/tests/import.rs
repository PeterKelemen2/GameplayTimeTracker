//! Importing games: launch configs, matchers, sessions, offsets, duplicates, and no images.

use super::*;
use crate::games::validate::target_key;
use crate::model::{LaunchKind, MatcherKind, SessionSource};

#[derive(Debug, sqlx::FromRow)]
struct ConfigRow {
    target: String,
    launch_arguments: Option<String>,
    working_directory: Option<String>,
    is_default: bool,
    kind: LaunchKind,
    confirmed: bool,
}

async fn configs(core: &Core, game_id: GameId) -> Vec<ConfigRow> {
    sqlx::query_as(
        "SELECT target, launch_arguments, working_directory, is_default, kind,
                confirmed_hash IS NOT NULL AS confirmed
         FROM game_launch_config WHERE game_id = ?1",
    )
    .bind(game_id)
    .fetch_all(core.pool())
    .await
    .expect("configs")
}

async fn matchers(core: &Core, game_id: GameId) -> Vec<(MatcherKind, String)> {
    sqlx::query_as("SELECT match_kind, value FROM game_processes WHERE game_id = ?1 ORDER BY id")
        .bind(game_id)
        .fetch_all(core.pool())
        .await
        .expect("matchers")
}

#[derive(Debug, sqlx::FromRow)]
struct SessionRow {
    id: crate::ids::SessionId,
    started_at: Timestamp,
    ended_at: Option<Timestamp>,
    source: SessionSource,
}

async fn sessions(core: &Core, game_id: GameId) -> Vec<SessionRow> {
    sqlx::query_as("SELECT id, started_at, ended_at, source FROM game_session WHERE game_id = ?1")
        .bind(game_id)
        .fetch_all(core.pool())
        .await
        .expect("sessions")
}

async fn game_row(core: &Core, game_id: GameId) -> (i64, Option<Uuid>) {
    sqlx::query_as("SELECT imported_seconds, legacy_key FROM game WHERE id = ?1")
        .bind(game_id)
        .fetch_one(core.pool())
        .await
        .expect("game")
}

#[tokio::test]
async fn an_ordinary_file_imports_games_with_unconfirmed_launch_configs_on_windows() {
    let core = core().await;
    let mut events = core.events().subscribe();
    let dir = case("ordinary");
    let plan = plan(&core, &dir, Platform::Windows).await.expect("plan");
    let counts = *plan.counts();
    assert_eq!(counts.games, 3);
    assert_eq!(counts.sessions, 3);
    assert_eq!(counts.total_seconds, 148_629 + 3 * 3600 + 12 * 60 + 40);
    assert_eq!(counts.duplicates, 0);
    assert_eq!(counts.dropped_paths, 0);
    assert_eq!(counts.backup_configs, 1);
    assert_eq!(counts.themes, 5);
    assert_eq!(counts.sgdb_key, SgdbKeyOutcome::Imported);
    assert!(counts.launch_configs_supported);
    // Planning wrote nothing.
    assert!(core.games().list().await.expect("list").is_empty());
    assert!(drain(&mut events).is_empty());

    let summary = core.legacy().apply_at(plan, NOW).await.expect("apply");
    assert_eq!(summary.games.len(), 3);
    assert!(summary.skipped.is_empty());
    assert_eq!(summary.backup_configs_added, 1);
    assert_totals(&core, &summary).await;

    let starfall = game(&summary, "Starfall Odyssey");
    assert!(starfall.session && starfall.launch_config && starfall.matcher);
    let (imported_seconds, key) = game_row(&core, starfall.id).await;
    assert_eq!(imported_seconds, 148_629 - 3930);
    assert_eq!(
        key.map(|k| k.to_string()).as_deref(),
        Some("f19dfac2-0006-5d55-b976-a4122490307f")
    );
    let rows = configs(&core, starfall.id).await;
    assert_eq!(rows.len(), 1);
    let config = &rows[0];
    assert_eq!(config.kind, LaunchKind::Executable);
    assert_eq!(config.target, r"C:\Games\Starfall\starfall.exe");
    assert_eq!(config.launch_arguments.as_deref(), Some("-windowed"));
    assert_eq!(
        config.working_directory.as_deref(),
        Some(r"C:\Games\Starfall")
    );
    assert!(config.is_default);
    assert!(
        !config.confirmed,
        "an imported launch config is never confirmed"
    );
    assert_eq!(
        matchers(&core, starfall.id).await,
        vec![(MatcherKind::ExeName, "starfall.exe".to_owned())]
    );
    let rows = sessions(&core, starfall.id).await;
    assert_eq!(rows.len(), 1);
    let session = &rows[0];
    assert_eq!(
        session.id.as_uuid().to_string(),
        "43302c2a-cf3e-5d1d-a49b-1320c1cb647e"
    );
    assert_eq!(session.source, SessionSource::Imported);
    assert_eq!(session.ended_at, Some(1_740_082_445_123));
    assert_eq!(session.started_at, 1_740_082_445_123 - 3930 * 1000);

    // Empty arguments mean none.
    let kart = game(&summary, "Pixel Kart Rush");
    assert_eq!(configs(&core, kart.id).await[0].launch_arguments, None);
    // `lastPlay` equal to `TotalPlay`: the whole playtime is the session.
    assert_eq!(game_row(&core, kart.id).await.0, 0);

    let changed: Vec<&str> = drain(&mut events).iter().map(CoreEvent::name).collect();
    assert!(changed.contains(&"games-changed"), "{changed:?}");
    assert!(changed.contains(&"settings-changed"), "{changed:?}");
    assert!(changed.contains(&"theme-changed"), "{changed:?}");
}

#[tokio::test]
async fn on_linux_rules_no_launch_config_is_made_and_the_matcher_stays() {
    let core = core().await;
    let summary = import(&core, &case("ordinary"), Platform::Unix).await;
    assert!(!summary.launch_configs_supported);
    assert_eq!(summary.games.len(), 3);
    for imported in &summary.games {
        assert!(!imported.launch_config);
        assert_eq!(imported.path_issue, None);
        assert!(configs(&core, imported.id).await.is_empty());
        assert_eq!(matchers(&core, imported.id).await.len(), 1);
    }
    let harbor = game(&summary, "Moonlit Harbor");
    assert_eq!(
        matchers(&core, harbor.id).await,
        vec![(MatcherKind::ExeName, "Harbor.exe".to_owned())]
    );
    assert_totals(&core, &summary).await;
}

#[tokio::test]
async fn the_same_file_imported_twice_adds_nothing_the_second_time() {
    let core = core().await;
    let dir = case("ordinary");
    let first = import(&core, &dir, Platform::Windows).await;
    let totals_before = core.stats().totals().await.expect("totals");

    let plan = plan(&core, &dir, Platform::Windows).await.expect("plan");
    assert_eq!(plan.counts().games, 0);
    assert_eq!(plan.counts().duplicates, 3);
    assert_eq!(plan.counts().sgdb_key, SgdbKeyOutcome::KeyExists);
    let second = core.legacy().apply_at(plan, NOW).await.expect("apply");
    assert!(second.games.is_empty());
    assert_eq!(second.skipped.len(), 3);
    assert!(
        second
            .skipped
            .iter()
            .all(|s| s.reason == LegacySkipReason::AlreadyImported)
    );
    assert!(second.themes_imported.is_empty());
    assert!(
        second
            .themes_skipped
            .iter()
            .all(|t| t.reason == ThemeSkipReason::NameTaken)
    );
    assert_eq!(second.sgdb_key, SgdbKeyOutcome::KeyExists);
    assert_eq!(second.backup_configs_added, 0);
    assert_eq!(second.backup_configs_already_set, 1);
    assert_eq!(
        core.games().list().await.expect("list").len(),
        first.games.len()
    );
    assert_eq!(core.stats().totals().await.expect("totals"), totals_before);
}

#[tokio::test]
async fn a_deleted_imported_game_still_counts_as_imported() {
    let core = core().await;
    let dir = case("ordinary");
    let first = import(&core, &dir, Platform::Unix).await;
    core.games()
        .delete(game(&first, "Moonlit Harbor").id)
        .await
        .expect("delete");
    let second = import(&core, &dir, Platform::Unix).await;
    assert!(second.games.is_empty());
    assert_eq!(skipped(&second, 1), LegacySkipReason::AlreadyImported);
}

#[tokio::test]
async fn an_entry_whose_program_a_game_already_starts_is_skipped() {
    let core = core().await;
    import(&core, &case("ordinary"), Platform::Windows).await;
    // Another game (another key) with the same program.
    let text = String::from_utf8(fixture("ordinary/data.json"))
        .expect("utf-8")
        .replace("Starfall Odyssey", "Starfall Odyssey GOTY");
    let summary = import(
        &core,
        &folder(Some(text.as_bytes()), None),
        Platform::Windows,
    )
    .await;
    assert!(summary.games.is_empty(), "{summary:#?}");
    assert_eq!(skipped(&summary, 0), LegacySkipReason::SameProgram);
    assert_eq!(skipped(&summary, 1), LegacySkipReason::AlreadyImported);

    // On Linux there is no launch config, so only the key counts.
    let core = super::core().await;
    import(&core, &case("ordinary"), Platform::Windows).await;
    let summary = import(&core, &folder(Some(text.as_bytes()), None), Platform::Unix).await;
    assert_eq!(summary.games.len(), 1);
    assert_eq!(summary.games[0].name, "Starfall Odyssey GOTY");
}

#[tokio::test]
async fn the_playtime_edges_follow_the_rules() {
    let core = core().await;
    let summary = import(&core, &case("edges"), Platform::Windows).await;
    assert_totals(&core, &summary).await;
    let no_session = |name: &str| game(&summary, name).no_session;

    assert_eq!(
        no_session("No Last Session"),
        Some(NoSessionReason::NoLastPlay)
    );
    assert_eq!(
        no_session("Longer Last Than Total"),
        Some(NoSessionReason::LongerThanTotal)
    );
    assert_eq!(no_session("No Date"), Some(NoSessionReason::NoDate));
    assert_eq!(no_session("Default Date"), Some(NoSessionReason::NoDate));
    assert_eq!(no_session("Far Future"), Some(NoSessionReason::InFuture));
    assert_eq!(no_session("Before 2000"), Some(NoSessionReason::TooEarly));
    assert_eq!(
        no_session("Eight Day Session"),
        Some(NoSessionReason::TooLong)
    );
    assert_eq!(no_session("Not A Date"), Some(NoSessionReason::BadDate));
    for name in [
        "No Last Session",
        "Longer Last Than Total",
        "No Date",
        "Far Future",
        "Eight Day Session",
    ] {
        let imported = game(&summary, name);
        assert!(!imported.session);
        assert_eq!(
            game_row(&core, imported.id).await.0,
            imported.total_seconds,
            "{name}: all of TotalPlay is the offset"
        );
    }

    // In UTC, 22:15 local is 22:15Z.
    let local = game(&summary, "Local Time Only");
    let rows = sessions(&core, local.id).await;
    assert_eq!(rows[0].ended_at, Some(1_740_089_700_000));
    assert_eq!(game_row(&core, local.id).await.0, 2 * 3600);

    // A file whose program is missing still imports, with its launch config.
    let missing = game(&summary, "Missing Program");
    assert!(missing.session && missing.launch_config);

    let minutes = game(&summary, "Minutes Over Sixty");
    assert_eq!(minutes.total_seconds, 3600 + 90 * 60 + 75);
    assert!(minutes.session);
    assert_eq!(
        game_row(&core, minutes.id).await.0,
        minutes.total_seconds - 61 * 60
    );

    let limit = game(&summary, "Exactly The Limit");
    assert_eq!(limit.total_seconds, 360_000_000);
    assert_eq!(skipped(&summary, 10), LegacySkipReason::TooMuchPlaytime);
    assert_eq!(skipped(&summary, 12), LegacySkipReason::TooMuchPlaytime);

    let empty = game(&summary, "Empty Path");
    assert!(!empty.launch_config && !empty.matcher);
    assert_eq!(empty.path_issue, Some(PathIssue::Empty));
}

#[tokio::test]
async fn hostile_paths_and_names_are_dropped_and_listed() {
    let core = core().await;
    let summary = import(&core, &case("hostile-paths"), Platform::Windows).await;
    assert_totals(&core, &summary).await;
    let check = |name: &str, issue: Option<PathIssue>, matcher: bool| {
        let imported = game(&summary, name);
        assert_eq!(imported.path_issue, issue, "{name}");
        assert_eq!(imported.launch_config, issue.is_none(), "{name}");
        assert_eq!(imported.matcher, matcher, "{name}");
    };
    // The game on a share is still tracked by its file name.
    check("UNC Share", Some(PathIssue::Invalid), true);
    check("Device Path", Some(PathIssue::Invalid), true);
    check("Dot Device", Some(PathIssue::Invalid), true);
    check("Relative", Some(PathIssue::Invalid), true);
    check("Dot Dot", None, true);
    check("Stream", Some(PathIssue::Invalid), false);
    check("Bidi Path", Some(PathIssue::Invalid), false);
    check("Not An Exe", Some(PathIssue::Invalid), false);
    // Not imported without its arguments: that would start the program differently.
    check(
        "Line Break Arguments",
        Some(PathIssue::InvalidArguments),
        true,
    );
    check("Padded Name", None, true);

    let unc = game(&summary, "UNC Share");
    assert_eq!(
        matchers(&core, unc.id).await,
        vec![(MatcherKind::ExeName, "share.exe".to_owned())]
    );
    assert_eq!(skipped(&summary, 9), LegacySkipReason::InvalidName);
    assert_eq!(skipped(&summary, 10), LegacySkipReason::InvalidName);
    assert_eq!(skipped(&summary, 11), LegacySkipReason::InvalidName);
    // The same name, playtime and date: the same game, whatever its path.
    assert_eq!(skipped(&summary, 14), LegacySkipReason::DuplicateInFile);
    assert_eq!(skipped(&summary, 15), LegacySkipReason::DuplicateInFile);
    // The same program by Windows rules (case and `/`); on Linux the database keys follow Linux.
    let same_program = summary.skipped.iter().any(|s| s.index == 13);
    assert_eq!(same_program, cfg!(windows), "{summary:#?}");
    if cfg!(windows) {
        assert_eq!(skipped(&summary, 13), LegacySkipReason::DuplicateInFile);
    }
    // Skipped names are shown only when they are valid.
    for entry in &summary.skipped {
        if entry.reason == LegacySkipReason::InvalidName {
            assert_eq!(entry.name, None);
        }
    }
}

#[tokio::test]
async fn no_image_is_read_copied_or_referenced() {
    let images = tempfile::tempdir().expect("tempdir");
    let core = Core::open_temporary_with_images(images.path())
        .await
        .expect("open");
    let dir = case("hostile-paths");
    // iconPath and heroPath also point at a FIFO: opening it would block the import.
    #[cfg(unix)]
    let dir = {
        let fifo = dir.path().join("icon.png");
        super::mkfifo(&fifo);
        let text = String::from_utf8(fixture("hostile-paths/data.json"))
            .expect("utf-8")
            .replace("Assets/DefaultIcon.png", fifo.to_str().expect("utf-8"))
            .replace("Assets/DefaultHero.png", fifo.to_str().expect("utf-8"));
        std::fs::write(dir.path().join("data.json"), text).expect("write");
        dir
    };
    let summary = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let summary = import(&core, &dir, Platform::Windows).await;
        let ids: Vec<GameId> = summary.games.iter().map(|g| g.id).collect();
        // The asset pipeline as `apply` starts it: no key, unconfirmed programs.
        core.legacy().populate_images(&ids).await;
        summary
    })
    .await
    .expect("the import never opens an image path");
    assert!(!summary.games.is_empty());
    let with_images: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM game
         WHERE icon_path IS NOT NULL OR hero_path IS NOT NULL OR icon_source IS NOT NULL",
    )
    .fetch_one(core.pool())
    .await
    .expect("count");
    assert_eq!(with_images, 0);
    let files = walk(images.path());
    assert!(files.is_empty(), "{files:?}");
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .flat_map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                walk(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

#[tokio::test]
async fn a_date_without_an_offset_gives_the_same_key_in_two_time_zones() {
    let mut keys = Vec::new();
    let mut ends = Vec::new();
    for hours in [2, -5] {
        let core = core().await;
        let zone = TimeZone::fixed(jiff::tz::offset(hours));
        let plan = plan_in(
            &core,
            &case("no-offset"),
            LegacySource::PickedFolder,
            &zone,
            Platform::Unix,
        )
        .await
        .expect("plan");
        let summary = core.legacy().apply_at(plan, NOW).await.expect("apply");
        let owl = game(&summary, "Night Owl");
        keys.push(game_row(&core, owl.id).await.1);
        let rows = sessions(&core, owl.id).await;
        ends.push(rows[0].ended_at.expect("ended"));
        assert_eq!(
            rows[0].id.as_uuid(),
            session_id(keys[keys.len() - 1].expect("key"))
        );
    }
    assert_eq!(keys[0], keys[1]);
    assert_eq!(
        keys[0].map(|k| k.to_string()).as_deref(),
        Some("ab6a05e3-685e-59e4-922d-bc58048aa7aa")
    );
    // The session itself is read as local time: 7 hours apart.
    assert_eq!(ends[1] - ends[0], 7 * 3_600_000);
}

#[tokio::test]
async fn an_empty_data_json_imports_only_the_settings() {
    let core = core().await;
    let dir = folder(
        Some(&fixture("empty/data.json")),
        Some(&fixture("ordinary/settings.json")),
    );
    let summary = import(&core, &dir, Platform::Windows).await;
    assert!(summary.games.is_empty());
    assert_eq!(summary.settings_status, SettingsStatus::Imported);
    assert_eq!(summary.themes_imported.len(), 5);
}

#[tokio::test]
async fn a_v1_file_imports_nothing_and_says_how_to_convert_it() {
    let core = core().await;
    let dir = folder(
        Some(&fixture("v1/data.json")),
        Some(&fixture("ordinary/settings.json")),
    );
    let error = plan(&core, &dir, Platform::Windows)
        .await
        .expect_err("not v2.0.0");
    let payload = crate::error::ErrorPayload::from(&error);
    assert_eq!(payload.code, "legacy.unsupported_version");
    assert_eq!(payload.message, UNSUPPORTED_MESSAGE);
    assert!(core.games().list().await.expect("list").is_empty());
    assert_eq!(core.themes().list().await.expect("themes").len(), 2);
}

#[tokio::test]
async fn hostile_files_are_refused_before_anything_is_written() {
    let core = core().await;
    for name in [
        "truncated",
        "top-level-object",
        "name-is-number",
        "negative-total",
        "beyond-u64",
        "deep-nesting-used",
        "deep-nesting-top",
    ] {
        let dir = folder(Some(&fixture(&format!("hostile/{name}.json"))), None);
        let code = error_code(plan(&core, &dir, Platform::Windows).await);
        assert!(code.starts_with("legacy."), "{name}: {code}");
    }
    assert!(core.games().list().await.expect("list").is_empty());
    let backups = core.db_backups().folder().to_owned();
    assert!(
        walk(&backups).is_empty(),
        "no backup before a confirmed import"
    );
}

#[tokio::test]
async fn the_import_makes_a_pre_import_backup_and_records_its_time() {
    let core = core().await;
    import(&core, &case("ordinary"), Platform::Unix).await;
    let backups = walk(core.db_backups().folder());
    assert_eq!(backups.len(), 1, "{backups:?}");
    let name = backups[0]
        .file_name()
        .and_then(|n| n.to_str())
        .expect("name");
    assert!(name.starts_with("pre-import-"), "{name}");
    let mut conn = core.pool().acquire().await.expect("conn");
    assert_eq!(
        store::read_time(&mut conn, IMPORTED_AT_KEY)
            .await
            .expect("read"),
        Some(NOW)
    );
}

#[tokio::test]
async fn a_session_whose_id_exists_goes_into_the_offset() {
    let core = core().await;
    let dir = case("no-offset");
    let first = import(&core, &dir, Platform::Unix).await;
    // The key is gone, but the session of the earlier import is still there.
    sqlx::query("UPDATE game SET legacy_key = NULL")
        .execute(core.pool())
        .await
        .expect("clear key");
    let second = import(&core, &dir, Platform::Unix).await;
    let owl = game(&second, "Night Owl");
    assert!(!owl.session);
    assert_eq!(owl.no_session, Some(NoSessionReason::Exists));
    assert_eq!(game_row(&core, owl.id).await.0, 36_000);
    assert_totals(&core, &first).await;
    assert_totals(&core, &second).await;
}

#[test]
fn the_duplicate_key_of_a_launch_config_ignores_case_and_slashes_on_windows() {
    // The importer uses the same key function as `games_add_via_picker`.
    let a = target_key(r"C:\Games\Forward\forward.exe");
    let b = target_key("c:/games/FORWARD/Forward.EXE");
    assert_eq!(a == b, cfg!(windows));
}

#[tokio::test]
async fn a_session_may_end_at_now_but_not_after_it() {
    let core = core().await;
    // NOW is 2025-03-01T00:00:00Z.
    let data = r#"[
      {"gameName": "Ends Now", "exePath": "C:\\a\\a.exe", "TotalPlay": [2, 0, 0],
       "lastPlay": [1, 0, 0], "lastPlayDate": "2025-03-01T00:00:00Z"},
      {"gameName": "Ends In A Minute", "exePath": "C:\\b\\b.exe", "TotalPlay": [2, 0, 0],
       "lastPlay": [1, 0, 0], "lastPlayDate": "2025-03-01T00:01:00Z"}
    ]"#;
    let summary = import(&core, &folder(Some(data.as_bytes()), None), Platform::Unix).await;
    assert!(game(&summary, "Ends Now").session);
    let later = game(&summary, "Ends In A Minute");
    assert!(!later.session);
    assert_eq!(later.no_session, Some(NoSessionReason::InFuture));
    // No playtime is lost: it all went into the offset.
    assert_eq!(game_row(&core, later.id).await.0, 2 * 3600);
    assert_totals(&core, &summary).await;
}

#[tokio::test]
async fn imported_games_are_resolved_for_an_account_that_takes_changes() {
    use crate::cloud::{AccountStatus, OutboxKind, SessionSync};
    use crate::db::testing::{insert_cloud_account, outbox_rows};

    let core = core().await;
    insert_cloud_account(&core, AccountStatus::Active, SessionSync::On).await;
    let summary = import(&core, &case("ordinary"), Platform::Windows).await;
    let mut expected: Vec<(OutboxKind, Uuid)> = summary
        .games
        .iter()
        .map(|g| (OutboxKind::GameResolve, g.id.as_uuid()))
        .collect();
    expected.sort_by_key(|(kind, id)| (kind.as_str(), *id));
    // The games, in the import's transaction; the imported sessions are not queued.
    assert_eq!(outbox_rows(&core).await, expected);
}
