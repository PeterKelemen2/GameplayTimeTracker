use std::path::{Path, PathBuf};

use sqlx::sqlite::SqliteConnectOptions;

use super::name::{Kind, file_name};
use super::*;
use crate::{Core, CoreConfig, ShutdownMode};

/// 2026-12-16T21:30:05Z.
const T: i64 = 1_797_456_605;
const DAY: i64 = 24 * 60 * 60;

/// A core on a database in `dir`, with its backups in `dir/bk/db`.
async fn open(dir: &tempfile::TempDir) -> (Core, PathBuf) {
    let folder = dir.path().join("bk").join("db");
    let config = CoreConfig::new(dir.path().join("gtt.db")).with_db_backups_root(&folder);
    (Core::open(config).await.expect("open"), folder)
}

fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .expect("read dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn touch(folder: &Path, name: &str) {
    std::fs::create_dir_all(folder).expect("mkdir");
    std::fs::write(folder.join(name), b"planted").expect("write");
}

/// The rows of `game` in the database file at `path`, by name.
async fn game_names(path: &Path) -> Vec<String> {
    let options = SqliteConnectOptions::new().filename(path).read_only(true);
    let pool = SqlitePool::connect_with(options).await.expect("open copy");
    let names = sqlx::query_scalar("SELECT name FROM game ORDER BY name")
        .fetch_all(&pool)
        .await
        .expect("query copy");
    pool.close().await;
    names
}

#[test]
fn an_exit_backup_is_due_after_24_hours_or_with_a_future_name() {
    assert!(is_due(None, T));
    assert!(!is_due(Some(T), T));
    assert!(!is_due(Some(T - DAY + 60), T), "23 h 59 m");
    assert!(!is_due(Some(T - DAY + 1), T));
    assert!(is_due(Some(T - DAY), T), "24 h");
    assert!(is_due(Some(T - 30 * DAY), T));
    assert!(is_due(Some(T + 1), T), "a future name counts as old");
}

#[tokio::test]
async fn a_backup_is_a_valid_database_with_the_same_rows() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (core, folder) = open(&dir).await;
    crate::db::testing::insert_game(&core, "Alpha").await;
    crate::db::testing::insert_game(&core, "Beta").await;

    let path = core
        .db_backups()
        .exit_at(T)
        .await
        .expect("backup")
        .expect("due");
    assert_eq!(path, folder.join("gtt-2026-12-16T21-30-05Z.db"));
    assert_eq!(names_in(&folder), ["gtt-2026-12-16T21-30-05Z.db"]);
    assert_eq!(game_names(&path).await, ["Alpha", "Beta"]);

    let path = core.db_backups().pre_import_at(T).await.expect("backup");
    assert_eq!(path, folder.join("pre-import-2026-12-16T21-30-05Z.db"));
    assert_eq!(game_names(&path).await, ["Alpha", "Beta"]);
    core.shutdown().await;
}

#[tokio::test]
async fn exit_backups_keep_7_and_leave_everything_else_alone() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (core, folder) = open(&dir).await;
    // Nine old exit backups, two days apart; six pre-import backups.
    for k in 1..=9 {
        touch(&folder, &file_name(Kind::Exit, T - 2 * k * DAY, 1));
    }
    for k in 1..=6 {
        touch(&folder, &file_name(Kind::PreImport, T - k * DAY, 1));
    }
    let foreign = [
        "notes.txt",
        "gtt-garbage.db",
        "gtt-2020-02-30T00-00-00Z.db",
        "gtt-2020-01-01T00-00-00Z.db.bak",
        "gtt-2020-01-01T00-00-00Z-01.db",
        "GTT-2020-01-01T00-00-00Z.db",
        "gtt.db",
    ];
    for name in foreign {
        touch(&folder, name);
    }
    // A folder with a backup's name is no backup.
    let folder_named_like_a_backup = file_name(Kind::Exit, T - 100 * DAY, 1);
    std::fs::create_dir(folder.join(&folder_named_like_a_backup)).expect("mkdir");

    core.db_backups().exit_at(T).await.expect("backup");

    let names = names_in(&folder);
    let mut exits: Vec<_> = names
        .iter()
        .filter(|n| name::parse(Kind::Exit, n).is_some() && **n != folder_named_like_a_backup)
        .cloned()
        .collect();
    exits.sort();
    let mut expected: Vec<_> = (1..=6)
        .map(|k| file_name(Kind::Exit, T - 2 * k * DAY, 1))
        .chain([file_name(Kind::Exit, T, 1)])
        .collect();
    expected.sort();
    assert_eq!(exits, expected, "the new one and the 6 newest old ones");
    for k in 1..=6 {
        assert!(names.contains(&file_name(Kind::PreImport, T - k * DAY, 1)));
    }
    for name in foreign {
        assert!(names.iter().any(|n| n == name), "{name} was removed");
    }
    assert!(folder.join(&folder_named_like_a_backup).is_dir());
    core.shutdown().await;
}

#[tokio::test]
async fn pre_import_backups_keep_5_and_leave_exit_backups_alone() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (core, folder) = open(&dir).await;
    for k in 1..=3 {
        touch(&folder, &file_name(Kind::Exit, T - k * DAY, 1));
    }
    for k in 1..=7 {
        touch(&folder, &file_name(Kind::PreImport, T - k * 60, 1));
    }
    core.db_backups().pre_import_at(T).await.expect("backup");

    let names = names_in(&folder);
    let pre: Vec<_> = names
        .iter()
        .filter(|n| name::parse(Kind::PreImport, n).is_some())
        .cloned()
        .collect();
    let mut expected: Vec<_> = (1..=4)
        .map(|k| file_name(Kind::PreImport, T - k * 60, 1))
        .chain([file_name(Kind::PreImport, T, 1)])
        .collect();
    expected.sort();
    assert_eq!(pre, expected);
    for k in 1..=3 {
        assert!(names.contains(&file_name(Kind::Exit, T - k * DAY, 1)));
    }
    core.shutdown().await;
}

#[tokio::test]
async fn an_exit_backup_runs_at_most_once_a_day() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (core, folder) = open(&dir).await;
    let backups = core.db_backups();
    assert!(backups.exit_at(T).await.expect("first").is_some());
    assert!(backups.exit_at(T).await.expect("again").is_none());
    assert!(
        backups
            .exit_at(T + DAY - 60)
            .await
            .expect("23 h 59 m")
            .is_none()
    );
    assert_eq!(names_in(&folder).len(), 1);
    assert!(backups.exit_at(T + DAY).await.expect("24 h").is_some());
    assert_eq!(names_in(&folder).len(), 2);
    // Pre-import backups do not count, and always run.
    backups.pre_import_at(T + DAY).await.expect("pre-import");
    backups
        .pre_import_at(T + DAY)
        .await
        .expect("pre-import again");
    assert!(backups.exit_at(T + DAY + 60).await.expect("x").is_none());
    core.shutdown().await;
}

#[tokio::test]
async fn a_future_name_counts_as_old_and_is_kept() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (core, folder) = open(&dir).await;
    let future = file_name(Kind::Exit, T + 30 * DAY, 1);
    touch(&folder, &future);
    let path = core
        .db_backups()
        .exit_at(T)
        .await
        .expect("backup")
        .expect("due");
    assert_eq!(path, folder.join(file_name(Kind::Exit, T, 1)));
    assert!(folder.join(&future).is_file());

    // With 7 future names, the new backup still stays and the oldest future one goes.
    for k in 1..=6 {
        touch(&folder, &file_name(Kind::Exit, T + (30 + k) * DAY, 1));
    }
    let path = core
        .db_backups()
        .exit_at(T + 1)
        .await
        .expect("backup")
        .expect("due");
    assert!(path.is_file());
    assert_eq!(names_in(&folder).len(), 7);
    assert!(!folder.join(&future).exists());
    core.shutdown().await;
}

#[tokio::test]
async fn two_backups_in_one_second_get_a_counter() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (core, folder) = open(&dir).await;
    let first = core.db_backups().pre_import_at(T).await.expect("first");
    let second = core.db_backups().pre_import_at(T).await.expect("second");
    assert_eq!(first, folder.join("pre-import-2026-12-16T21-30-05Z.db"));
    assert_eq!(second, folder.join("pre-import-2026-12-16T21-30-05Z-2.db"));
    for path in [&first, &second] {
        let name = path.file_name().and_then(|n| n.to_str()).expect("name");
        assert!(!name.contains(':'), "{name}");
    }
    core.shutdown().await;
}

#[tokio::test]
async fn stale_temporary_files_are_removed_but_not_links_or_folders() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (core, folder) = open(&dir).await;
    touch(&folder, ".tmp-dead.db");
    touch(&folder, ".tmp-dead.db-journal");
    std::fs::create_dir(folder.join(".tmp-folder.db")).expect("mkdir");
    #[cfg(unix)]
    let victim = {
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "keep").expect("write");
        std::os::unix::fs::symlink(&victim, folder.join(".tmp-link.db")).expect("symlink");
        victim
    };

    let path = core.db_backups().pre_import_at(T).await.expect("backup");

    let names = names_in(&folder);
    assert!(!names.contains(&".tmp-dead.db".to_owned()));
    assert!(names.contains(&".tmp-dead.db-journal".to_owned()));
    assert!(folder.join(".tmp-folder.db").is_dir());
    #[cfg(unix)]
    {
        assert!(names.contains(&".tmp-link.db".to_owned()));
        assert_eq!(std::fs::read_to_string(&victim).expect("read"), "keep");
    }
    // No temporary file of this run is left.
    let temps: Vec<_> = names
        .iter()
        .filter(|n| name::is_temp_name(n) && n.as_str() != ".tmp-folder.db")
        .filter(|n| cfg!(not(unix)) || n.as_str() != ".tmp-link.db")
        .collect();
    assert!(temps.is_empty(), "{temps:?}");
    assert!(path.is_file());
    core.shutdown().await;
}

#[tokio::test]
async fn a_non_empty_target_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (core, _) = open(&dir).await;
    let target = dir.path().join("taken.db");
    std::fs::write(&target, "not empty").expect("write");
    assert!(vacuum_into(core.pool(), &target).await.is_err());
    assert_eq!(std::fs::read_to_string(&target).expect("read"), "not empty");
    core.shutdown().await;
}

#[test]
fn verify_refuses_a_file_that_is_no_database() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(".tmp-x.db");
    drop(file::create_private(&path).expect("create"));
    assert!(file::verify_and_sync(&path).is_err(), "empty");
    std::fs::write(&path, [0x42_u8; 64]).expect("write");
    assert!(file::verify_and_sync(&path).is_err(), "not SQLite");
}

#[tokio::test]
async fn shutdown_backs_up_when_the_setting_is_on() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (core, folder) = open(&dir).await;
    core.shutdown().await;
    let names = names_in(&folder);
    assert_eq!(names.len(), 1, "{names:?}");
    assert!(name::parse(Kind::Exit, &names[0]).is_some(), "{names:?}");
}

#[tokio::test]
async fn shutdown_makes_no_backup_when_the_setting_is_off() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (core, folder) = open(&dir).await;
    core.settings()
        .set("data.backup_db_on_exit", serde_json::json!(false))
        .await
        .expect("set");
    core.shutdown().await;
    assert!(!folder.exists());
}

#[tokio::test]
async fn the_fast_shutdown_makes_no_backup_and_closes_the_pool() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (core, folder) = open(&dir).await;
    core.shutdown_with(ShutdownMode::SkipBackup).await;
    assert!(!folder.exists());
    let error = core.sessions().active().await.expect_err("closed");
    assert_eq!(error.code(), "internal.database");
}

#[tokio::test]
async fn shutdown_closes_the_pool_when_the_backup_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    // A file where the folder should be: the folder cannot be created.
    let folder = dir.path().join("backups");
    std::fs::write(&folder, "a file").expect("write");
    let config = CoreConfig::new(dir.path().join("gtt.db")).with_db_backups_root(&folder);
    let core = Core::open(config).await.expect("open");
    core.shutdown().await;
    let error = core.sessions().active().await.expect_err("closed");
    assert_eq!(error.code(), "internal.database");
    assert_eq!(std::fs::read_to_string(&folder).expect("read"), "a file");
}

#[tokio::test]
async fn a_failed_pre_import_backup_is_transfer_backup_failed_without_a_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let folder = dir.path().join("backups");
    std::fs::write(&folder, "a file").expect("write");
    let config = CoreConfig::new(dir.path().join("gtt.db")).with_db_backups_root(&folder);
    let core = Core::open(config).await.expect("open");
    let error = core.db_backups().pre_import().await.expect_err("fails");
    assert_eq!(error.code(), "transfer.backup_failed");
    let payload = crate::error::ErrorPayload::from(&error);
    assert!(
        !payload.message.contains(['/', '\\']),
        "{}",
        payload.message
    );
    assert_eq!(payload.details, None);
    core.shutdown().await;
}

#[tokio::test]
async fn the_default_folder_is_backups_db_next_to_the_database() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = CoreConfig::new(dir.path().join("gtt.db"));
    assert_eq!(
        config.effective_db_backups_root(),
        dir.path().join("backups").join("db")
    );
    // A temporary core backs up into its own folder.
    let core = Core::open_temporary().await.expect("open");
    let path = core.db_backups().pre_import().await.expect("backup");
    assert!(path.starts_with(core.db_backups().folder()));
    assert!(
        core.db_backups()
            .folder()
            .ends_with(Path::new("backups").join("db"))
    );
    core.shutdown().await;
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path)
            .expect("stat")
            .permissions()
            .mode()
            & 0o7777
    }

    #[tokio::test]
    async fn the_folder_is_0700_and_backups_are_0600() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (core, folder) = open(&dir).await;
        let path = core.db_backups().pre_import_at(T).await.expect("backup");
        assert_eq!(mode(&folder), 0o700);
        assert_eq!(mode(&path), 0o600);

        // An existing folder that others can read is narrowed.
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let path = core
            .db_backups()
            .exit_at(T)
            .await
            .expect("backup")
            .expect("due");
        assert_eq!(mode(&folder), 0o700);
        assert_eq!(mode(&path), 0o600);
        core.shutdown().await;
    }

    #[test]
    fn a_temporary_file_is_empty_and_0600_from_its_creation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = file::create_temp(dir.path()).expect("create");
        assert_eq!(mode(&path), 0o600);
        assert_eq!(std::fs::metadata(&path).expect("stat").len(), 0);
        let name = path.file_name().and_then(|n| n.to_str()).expect("name");
        assert!(name::is_temp_name(name), "{name}");
    }

    #[test]
    fn a_planted_symlink_at_the_temporary_name_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "keep").expect("write");
        let link = dir.path().join(".tmp-planted.db");
        std::os::unix::fs::symlink(&victim, &link).expect("symlink");
        assert!(file::create_private(&link).is_err());
        let dangling = dir.path().join(".tmp-dangling.db");
        std::os::unix::fs::symlink(dir.path().join("nowhere"), &dangling).expect("symlink");
        assert!(file::create_private(&dangling).is_err());
        assert!(!dir.path().join("nowhere").exists());
        assert_eq!(std::fs::read_to_string(&victim).expect("read"), "keep");
    }

    #[tokio::test]
    async fn a_symlinked_folder_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).expect("mkdir");
        let folder = dir.path().join("db");
        std::os::unix::fs::symlink(&elsewhere, &folder).expect("symlink");
        let config = CoreConfig::new(dir.path().join("gtt.db")).with_db_backups_root(&folder);
        let core = Core::open(config).await.expect("open");
        let error = core.db_backups().pre_import().await.expect_err("refused");
        assert_eq!(error.code(), "transfer.backup_failed");
        assert!(core.db_backups().exit_at(T).await.is_err());
        assert!(names_in(&elsewhere).is_empty());
        core.shutdown().await;
        assert!(names_in(&elsewhere).is_empty());
    }

    #[test]
    fn verify_refuses_a_wide_mode() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(".tmp-x.db");
        let mut header = b"SQLite format 3\0".to_vec();
        header.resize(512, 0);
        std::fs::write(&path, &header).expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
        assert!(file::verify_and_sync(&path).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        file::verify_and_sync(&path).expect("0600 passes");
    }
}
