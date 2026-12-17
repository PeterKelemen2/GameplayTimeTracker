//! v2's save backup settings (ADR 0032): the mapping and its clamps, the save path check, Linux,
//! the re-run on a library imported before, and the reviewed set.

use super::*;
use crate::backups::{BackupConfig, KeepRule};
use crate::transfer::ConfigDropReason;

async fn config_of(core: &Core, game: GameId) -> Option<BackupConfig> {
    let mut conn = core.pool().acquire().await.expect("conn");
    crate::backups::load_config(&mut conn, game)
        .await
        .expect("config")
}

async fn game_named(core: &Core, name: &str) -> GameId {
    sqlx::query_scalar("SELECT id FROM game WHERE name = ?1")
        .bind(name)
        .fetch_one(core.pool())
        .await
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}

async fn rows(core: &Core, table: &str) -> i64 {
    let sql = match table {
        "game" => "SELECT count(*) FROM game",
        "game_session" => "SELECT count(*) FROM game_session",
        "game_launch_config" => "SELECT count(*) FROM game_launch_config",
        "game_processes" => "SELECT count(*) FROM game_processes",
        "game_backup_config" => "SELECT count(*) FROM game_backup_config",
        other => panic!("no count for {other}"),
    };
    sqlx::query_scalar(sql)
        .fetch_one(core.pool())
        .await
        .expect("count")
}

fn dropped(summary: &LegacySummary) -> Vec<(u32, ConfigDropReason)> {
    summary
        .backup_configs_dropped
        .iter()
        .map(|d| (d.index, d.reason))
        .collect()
}

#[tokio::test]
async fn save_settings_are_mapped_clamped_and_checked_on_windows() {
    let core = core().await;
    let dir = case("save-paths");
    let plan = plan(&core, &dir, Platform::Windows).await.expect("plan");
    let counts = *plan.counts();
    assert_eq!(counts.games, 8);
    assert_eq!(counts.backup_configs, 3);
    assert_eq!(counts.backup_configs_dropped, 4);
    assert_eq!(counts.backup_configs_already_set, 0);
    let (_, text) = plan.confirm_text();
    assert!(text.contains("Save backup settings added: 3."), "{text}");
    assert!(text.contains(
        "Save folders that the import adds or changes (3):\n  C:\\Users\\player\\Saved Games\\Starfall\n  D:\\Saves\\Harbor\n  D:\\Saves\\Old"
    ), "{text}");
    assert!(text.contains("Programs that the import adds or changes (8):"));
    assert!(!text.contains("server"));
    assert!(!text.contains("Starfall Odyssey"), "no game name: {text}");

    let mut events = core.events().subscribe();
    let summary = core.legacy().apply_at(plan, NOW).await.expect("apply");
    assert_eq!(summary.backup_configs_added, 3);
    assert_eq!(summary.backup_configs_already_set, 0);
    use ConfigDropReason as R;
    assert_eq!(
        dropped(&summary),
        vec![
            (2, R::Home),
            (3, R::InvalidValue),
            (4, R::InvalidPath),
            (7, R::InvalidValue)
        ]
    );
    let starfall = config_of(&core, game_named(&core, "Starfall Odyssey").await)
        .await
        .expect("Starfall");
    assert_eq!(starfall.save_path, r"C:\Users\player\Saved Games\Starfall");
    assert!(starfall.auto_enabled);
    assert_eq!(starfall.min_session_minutes, 0);
    assert_eq!(starfall.auto_keep_days, Some(7));
    assert_eq!(starfall.auto_keep_last, None);
    assert_eq!(starfall.auto_keep_rule, KeepRule::Or);
    assert_eq!(starfall.manual_keep_last, None);
    assert_eq!(starfall.manual_keep_days, None);
    assert_eq!(starfall.include_globs, None);
    let harbor = config_of(&core, game_named(&core, "Moonlit Harbor").await)
        .await
        .expect("Harbor");
    assert_eq!(harbor.save_path, r"D:\Saves\Harbor");
    assert!(!harbor.auto_enabled);
    assert_eq!(harbor.min_session_minutes, 1440);
    assert_eq!(harbor.auto_keep_days, Some(3650));
    let old = config_of(&core, game_named(&core, "Old Defaults").await)
        .await
        .expect("Old Defaults");
    assert!(!old.auto_enabled);
    assert_eq!(old.min_session_minutes, 60);
    assert_eq!(old.auto_keep_days, Some(30));
    for name in [
        "Pixel Kart Rush",
        "Bad Type",
        "Network Saves",
        "No Saves",
        "Float Minutes",
    ] {
        assert_eq!(
            config_of(&core, game_named(&core, name).await).await,
            None,
            "{name}"
        );
    }
    let names: Vec<&str> = drain(&mut events).iter().map(CoreEvent::name).collect();
    assert_eq!(names.iter().filter(|n| **n == "backups-changed").count(), 3);
}

#[tokio::test]
async fn on_linux_every_save_path_is_dropped_and_listed() {
    let core = core().await;
    let plan = plan(&core, &case("save-paths"), Platform::Unix)
        .await
        .expect("plan");
    assert_eq!(plan.counts().backup_configs, 0);
    assert_eq!(plan.counts().backup_configs_dropped, 7);
    let (_, text) = plan.confirm_text();
    assert!(!text.contains("Save folders"), "{text}");
    assert!(!text.contains("Programs"), "{text}");
    let summary = core.legacy().apply_at(plan, NOW).await.expect("apply");
    assert_eq!(summary.backup_configs_added, 0);
    assert_eq!(summary.backup_configs_dropped.len(), 7);
    assert!(
        summary
            .backup_configs_dropped
            .iter()
            .all(|d| d.reason == ConfigDropReason::WindowsPath)
    );
    assert_eq!(rows(&core, "game_backup_config").await, 0);
    assert_eq!(summary.games.len(), 8);
}

/// A library imported in M3 (no backup configs): the import, run again, creates no game, session,
/// offset, launch config or matcher, and only fills the backup configs, also of a deleted game.
/// A game that has a config keeps it.
#[tokio::test]
async fn the_rerun_fills_only_the_backup_configs() {
    let core = core().await;
    let dir = case("save-paths");
    import(&core, &dir, Platform::Windows).await;
    // As M3 left it: no backup config.
    sqlx::query("DELETE FROM game_backup_config")
        .execute(core.pool())
        .await
        .expect("as in M3");
    let harbor = game_named(&core, "Moonlit Harbor").await;
    core.games().delete(harbor).await.expect("soft delete");
    let starfall = game_named(&core, "Starfall Odyssey").await;
    let own = BackupConfig::new(starfall, r"E:\My Saves\Starfall".to_owned(), 1);
    {
        let mut conn = core.pool().acquire().await.expect("conn");
        crate::backups::store_config(&mut conn, &own)
            .await
            .expect("own config");
    }
    let before: Vec<i64> = library_counts(&core).await;
    let totals_before = core.stats().totals().await.expect("totals");
    let imported_at_before: Option<i64> = {
        let mut conn = core.pool().acquire().await.expect("conn");
        store::read_time(&mut conn, IMPORTED_AT_KEY)
            .await
            .expect("time")
    };

    let plan = plan(&core, &dir, Platform::Windows).await.expect("plan");
    assert_eq!(plan.counts().games, 0);
    assert_eq!(plan.counts().duplicates, 8);
    assert_eq!(plan.counts().backup_configs, 2);
    assert_eq!(plan.counts().backup_configs_already_set, 1);
    assert_eq!(plan.counts().backup_configs_dropped, 4);
    let (_, text) = plan.confirm_text();
    assert!(!text.contains("Programs"), "{text}");
    assert!(
        text.contains("(2):\n  D:\\Saves\\Harbor\n  D:\\Saves\\Old"),
        "{text}"
    );
    let summary = core
        .legacy()
        .apply_at(plan, NOW + 60_000)
        .await
        .expect("apply");
    assert!(summary.games.is_empty());
    assert_eq!(summary.backup_configs_added, 2);
    assert_eq!(summary.backup_configs_already_set, 1);
    assert_eq!(summary.backup_configs_dropped.len(), 4);

    assert_eq!(library_counts(&core).await, before);
    assert_eq!(core.stats().totals().await.expect("totals"), totals_before);
    assert_eq!(config_of(&core, starfall).await, Some(own));
    assert_eq!(
        config_of(&core, harbor)
            .await
            .map(|c| c.save_path)
            .as_deref(),
        Some(r"D:\Saves\Harbor")
    );
    let mut conn = core.pool().acquire().await.expect("conn");
    let imported_at = store::read_time(&mut conn, IMPORTED_AT_KEY)
        .await
        .expect("time");
    assert_ne!(imported_at, imported_at_before);
    assert_eq!(imported_at, Some(NOW + 60_000));
}

/// The rows a re-run must not add to.
async fn library_counts(core: &Core) -> Vec<i64> {
    let mut out = Vec::new();
    for table in [
        "game",
        "game_session",
        "game_launch_config",
        "game_processes",
    ] {
        out.push(rows(core, table).await);
    }
    let offsets: i64 = sqlx::query_scalar("SELECT coalesce(sum(imported_seconds), 0) FROM game")
        .fetch_one(core.pool())
        .await
        .expect("offsets");
    out.push(offsets);
    out
}

/// A game had a config when the review was made, so its folder was not shown; the config is
/// deleted before the write. The write would add the v2 folder: it is not in the review, so it is
/// dropped as `not_reviewed`.
#[tokio::test]
async fn the_write_never_adds_a_save_folder_that_the_review_did_not_show() {
    let core = core().await;
    let dir = case("save-paths");
    import(&core, &dir, Platform::Windows).await;
    let plan = plan(&core, &dir, Platform::Windows).await.expect("plan");
    assert_eq!(plan.counts().backup_configs, 0);
    assert_eq!(plan.counts().backup_configs_already_set, 3);
    sqlx::query("DELETE FROM game_backup_config")
        .execute(core.pool())
        .await
        .expect("meddle");
    let summary = core.legacy().apply_at(plan, NOW).await.expect("apply");
    assert_eq!(summary.backup_configs_added, 0);
    assert_eq!(rows(&core, "game_backup_config").await, 0);
    let not_reviewed = summary
        .backup_configs_dropped
        .iter()
        .filter(|d| d.reason == ConfigDropReason::NotReviewed)
        .count();
    assert_eq!(not_reviewed, 3);
}
