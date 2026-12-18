//! Tests of the pool settings, the migrations and the schema, against real SQLite.

use sqlx::{SqliteConnection, SqlitePool};

use super::*;
use crate::db::testing::insert_game;
use crate::ids::{GameId, LaunchConfigId, LocalUserId, MatcherId, SessionId};
use crate::{Core, CoreConfig};

/// Reads `(journal_mode, foreign_keys, busy_timeout, synchronous)` on one connection.
async fn pragmas(conn: &mut SqliteConnection) -> (String, i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT journal_mode FROM pragma_journal_mode),
                (SELECT foreign_keys FROM pragma_foreign_keys),
                (SELECT timeout FROM pragma_busy_timeout),
                (SELECT synchronous FROM pragma_synchronous)",
    )
    .fetch_one(conn)
    .await
    .expect("pragmas")
}

#[tokio::test]
async fn pragmas_are_set_on_every_pooled_connection() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pool = open(&dir.path().join("gtt.db")).await.expect("open");
    // Hold several connections at once, so the pool must open more than one.
    let mut conns = Vec::new();
    for _ in 0..MAX_CONNECTIONS {
        conns.push(pool.acquire().await.expect("acquire"));
    }
    for conn in &mut conns {
        // synchronous 1 = NORMAL
        assert_eq!(pragmas(conn).await, ("wal".to_owned(), 1, 5000, 1));
    }
    drop(conns);
    pool.close().await;
}

#[tokio::test]
async fn a_temporary_database_has_the_app_settings_and_its_own_file() {
    let (pool, folder) = open_temporary().await.expect("open");
    let mut a = pool.acquire().await.expect("acquire");
    let mut b = pool.acquire().await.expect("acquire");
    sqlx::query("CREATE TABLE t (x INTEGER) STRICT")
        .execute(&mut *a)
        .await
        .expect("create");
    sqlx::query("INSERT INTO t VALUES (1)")
        .execute(&mut *a)
        .await
        .expect("insert");
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM t")
        .fetch_one(&mut *b)
        .await
        .expect("read");
    assert_eq!(n, 1);
    for conn in [&mut a, &mut b] {
        // The same pragmas as the app's database file.
        assert_eq!(pragmas(conn).await, ("wal".to_owned(), 1, 5000, 1));
    }
    drop((a, b));

    // A second temporary database is a different one.
    let (other, _other_folder) = open_temporary().await.expect("open");
    assert!(
        sqlx::query("SELECT * FROM t")
            .execute(&other)
            .await
            .is_err()
    );

    // Dropping the guard removes the folder.
    let path = folder.folder.clone();
    assert!(path.join("gtt.db").is_file());
    pool.close().await;
    drop(folder);
    assert!(!path.exists());
}

/// A write next to another connection's write transaction waits for it (the busy timeout), as
/// in the app, instead of failing at once with a lock error.
#[tokio::test]
async fn a_write_waits_for_another_writer() {
    let (pool, _folder) = open_temporary().await.expect("open");
    sqlx::query("CREATE TABLE t (x INTEGER) STRICT")
        .execute(&pool)
        .await
        .expect("create");
    let mut holder = pool.acquire().await.expect("acquire");
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *holder)
        .await
        .expect("begin");
    sqlx::query("INSERT INTO t VALUES (1)")
        .execute(&mut *holder)
        .await
        .expect("insert");

    let writer = {
        let pool = pool.clone();
        tokio::spawn(async move {
            sqlx::query("INSERT INTO t VALUES (2)")
                .execute(&pool)
                .await
                .map(|_| ())
        })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!writer.is_finished(), "the second write must wait");
    sqlx::query("COMMIT")
        .execute(&mut *holder)
        .await
        .expect("commit");
    writer
        .await
        .expect("join")
        .expect("the waiting write succeeds");

    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM t")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(n, 2);
}

async fn migration_count(pool: &SqlitePool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE success = 1")
        .fetch_one(pool)
        .await
        .expect("migrations table")
}

#[tokio::test]
async fn migrations_run_once_and_reopening_is_idempotent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("gtt.db");
    let expected = i64::try_from(MIGRATOR.iter().count()).expect("count");
    assert!(expected >= 1);

    let first = Core::open(CoreConfig::new(&path)).await.expect("open");
    let user = first.local_user_id();
    let first_startup: i64 = sqlx::query_scalar("SELECT last_startup_at FROM local_users")
        .fetch_one(first.pool())
        .await
        .expect("startup");
    assert_eq!(migration_count(first.pool()).await, expected);
    migrate(first.pool()).await.expect("migrate again");
    assert_eq!(migration_count(first.pool()).await, expected);
    first.shutdown().await;

    // Make the second start's timestamp later than the first one's.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let second = Core::open(CoreConfig::new(&path)).await.expect("reopen");
    assert_eq!(migration_count(second.pool()).await, expected);
    assert_eq!(
        second.local_user_id(),
        user,
        "the local user is created once"
    );
    let users: Vec<(LocalUserId, i64)> =
        sqlx::query_as("SELECT id, last_startup_at FROM local_users")
            .fetch_all(second.pool())
            .await
            .expect("users");
    assert_eq!(users.len(), 1);
    assert!(
        users[0].1 > first_startup,
        "last_startup_at is updated on each start"
    );
    second.shutdown().await;
}

#[tokio::test]
async fn schema_has_no_foreign_key_errors_and_only_the_known_tables() {
    let core = Core::open_temporary().await.expect("open");
    let problems: Vec<(String,)> = sqlx::query_as("SELECT \"table\" FROM pragma_foreign_key_check")
        .fetch_all(core.pool())
        .await
        .expect("check");
    assert!(problems.is_empty());
    let mut tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_schema
         WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name != '_sqlx_migrations'
         ORDER BY name",
    )
    .fetch_all(core.pool())
    .await
    .expect("tables");
    tables.sort();
    assert_eq!(
        tables,
        [
            "application_settings",
            "backup_blob",
            "backup_snapshot",
            "backup_snapshot_file",
            "cloud_accounts",
            "game",
            "game_backup_config",
            "game_cloud_mapping",
            "game_launch_config",
            "game_processes",
            "game_session",
            "local_users",
            "sync_outbox",
            "sync_rejection",
            "theme_profile",
            "user_settings",
        ]
    );
    let strict: Vec<(String, i64)> = sqlx::query_as(
        "SELECT name, strict FROM pragma_table_list WHERE schema = 'main' AND type = 'table'
         AND name NOT LIKE 'sqlite_%' AND name != '_sqlx_migrations'",
    )
    .fetch_all(core.pool())
    .await
    .expect("table list");
    assert!(strict.iter().all(|(_, s)| *s == 1), "{strict:?}");
    let theme_column: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pragma_table_info('local_users') WHERE name = 'active_theme_profile_id'",
    )
    .fetch_one(core.pool())
    .await
    .expect("columns");
    assert_eq!(
        theme_column, 1,
        "added in migration 4 together with theme_profile"
    );
}

#[tokio::test]
async fn theme_profile_rules_hold_in_the_schema() {
    let core = Core::open_temporary().await.expect("open");
    let pool = core.pool();
    let user = core.local_user_id();
    let theme = |name: &'static str, settings: &'static str| {
        sqlx::query(
            "INSERT INTO theme_profile (id, local_user_id, name, settings, created_at)
             VALUES (?1, ?2, ?3, ?4, 0)",
        )
        .bind(crate::ids::ThemeProfileId::generate())
        .bind(user)
        .bind(name)
        .bind(settings)
    };
    assert_rejected(pool, theme("x", "not json"), "settings that are no JSON").await;
    assert_rejected(pool, theme("", "{}"), "an empty name").await;
    // The core compares Unicode lower-case; the index catches ASCII case as a backstop.
    assert_rejected(
        pool,
        theme("dark", "{}"),
        "a built-in theme's name in other case",
    )
    .await;
    assert_rejected(
        pool,
        sqlx::query(
            "INSERT INTO theme_profile (id, local_user_id, name, settings, created_at)
             VALUES (?1, ?2, 'x', '{}', 0)",
        )
        .bind(crate::ids::ThemeProfileId::generate())
        .bind(LocalUserId::generate()),
        "a theme of an unknown user",
    )
    .await;
    assert_rejected(
        pool,
        sqlx::query("UPDATE local_users SET active_theme_profile_id = ?1")
            .bind(crate::ids::ThemeProfileId::generate()),
        "an active theme that does not exist",
    )
    .await;
    assert_rejected(
        pool,
        sqlx::query("UPDATE local_users SET active_theme_profile_id = x'00'"),
        "an id that is not 16 bytes",
    )
    .await;
}

#[tokio::test]
async fn ids_are_stored_as_16_byte_blobs() {
    let core = Core::open_temporary().await.expect("open");
    let game = insert_game(&core, "Game").await;
    core.sessions()
        .start_tracked(crate::ids::SessionId::generate(), game, 0, 10_000)
        .await
        .expect("session");
    for sql in [
        "SELECT typeof(id), length(id) FROM local_users",
        "SELECT typeof(id), length(id) FROM game",
        "SELECT typeof(added_by_id), length(added_by_id) FROM game",
        "SELECT typeof(id), length(id) FROM game_session",
        "SELECT typeof(game_id), length(game_id) FROM game_session",
        "SELECT typeof(local_user_id), length(local_user_id) FROM game_session",
    ] {
        let (kind, len): (String, i64) = sqlx::query_as(sql)
            .fetch_one(core.pool())
            .await
            .expect("typeof");
        assert_eq!((kind.as_str(), len), ("blob", 16), "{sql}");
    }
}

/// Runs a statement that must fail with a constraint error.
async fn assert_rejected(
    pool: &SqlitePool,
    query: sqlx::query::Query<'_, sqlx::Sqlite, sqlx::sqlite::SqliteArguments>,
    what: &str,
) {
    match query.execute(pool).await {
        Err(sqlx::Error::Database(e)) => {
            let message = e.message().to_owned();
            assert!(
                message.contains("constraint") || message.contains("cannot store"),
                "{what}: unexpected error {message}"
            );
        }
        other => panic!("{what}: expected a constraint error, got {other:?}"),
    }
}

#[tokio::test]
async fn foreign_keys_are_enforced() {
    let core = Core::open_temporary().await.expect("open");
    let pool = core.pool();
    assert_rejected(
        pool,
        sqlx::query("INSERT INTO game (id, name, added_by_id, created_at) VALUES (?1, 'x', ?2, 0)")
            .bind(GameId::generate())
            .bind(LocalUserId::generate()),
        "game with an unknown user",
    )
    .await;
    assert_rejected(
        pool,
        sqlx::query(
            "INSERT INTO game_session (id, game_id, local_user_id, started_at, created_at)
             VALUES (?1, ?2, ?3, 0, 0)",
        )
        .bind(SessionId::generate())
        .bind(GameId::generate())
        .bind(core.local_user_id()),
        "session with an unknown game",
    )
    .await;
    assert_rejected(
        pool,
        sqlx::query("INSERT INTO user_settings (local_user_id, key, value) VALUES (?1, 'k', '1')")
            .bind(LocalUserId::generate()),
        "user setting for an unknown user",
    )
    .await;
}

#[tokio::test]
async fn purging_a_game_cascades_its_config_but_not_its_sessions() {
    let core = Core::open_temporary().await.expect("open");
    let pool = core.pool();
    let game = insert_game(&core, "Game").await;
    sqlx::query(
        "INSERT INTO game_launch_config (id, game_id, name, target, created_at)
         VALUES (?1, ?2, 'Play', '/bin/game', 0)",
    )
    .bind(LaunchConfigId::generate())
    .bind(game)
    .execute(pool)
    .await
    .expect("config");
    sqlx::query("INSERT INTO game_processes (id, game_id, value) VALUES (?1, ?2, 'game')")
        .bind(MatcherId::generate())
        .bind(game)
        .execute(pool)
        .await
        .expect("matcher");
    let session = core
        .sessions()
        .start_tracked(crate::ids::SessionId::generate(), game, 0, 10_000)
        .await
        .expect("session");

    // Sessions: RESTRICT.
    assert_rejected(
        pool,
        sqlx::query("DELETE FROM game WHERE id = ?1").bind(game),
        "purge with sessions",
    )
    .await;

    // Once the sessions are gone, the purge removes the config with the game.
    sqlx::query("DELETE FROM game_session WHERE id = ?1")
        .bind(session.id)
        .execute(pool)
        .await
        .expect("delete");
    sqlx::query("DELETE FROM game WHERE id = ?1")
        .bind(game)
        .execute(pool)
        .await
        .expect("purge");
    let left: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM game_launch_config) + (SELECT count(*) FROM game_processes)",
    )
    .fetch_one(pool)
    .await
    .expect("count");
    assert_eq!(left, 0);

    // Local users: RESTRICT while a game refers to them.
    insert_game(&core, "Other").await;
    assert_rejected(
        pool,
        sqlx::query("DELETE FROM local_users WHERE id = ?1").bind(core.local_user_id()),
        "delete a user who added a game",
    )
    .await;
}

#[tokio::test]
async fn check_constraints_reject_bad_values() {
    let core = Core::open_temporary().await.expect("open");
    let pool = core.pool();
    let user = core.local_user_id();
    let game = insert_game(&core, "Game").await;

    let session =
        |source: &'static str, visibility: &'static str, started: i64, ended: Option<i64>| {
            sqlx::query(
            "INSERT INTO game_session (id, game_id, local_user_id, started_at, ended_at, source,
                                       visibility, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)",
        )
        .bind(SessionId::generate())
        .bind(game)
        .bind(user)
        .bind(started)
        .bind(ended)
        .bind(source)
        .bind(visibility)
        };
    assert_rejected(
        pool,
        session("automatic", "public", 0, Some(1)),
        "bad source",
    )
    .await;
    assert_rejected(
        pool,
        session("tracked", "friends", 0, Some(1)),
        "bad visibility",
    )
    .await;
    assert_rejected(
        pool,
        session("tracked", "public", 10, Some(5)),
        "ends before it starts",
    )
    .await;
    session("manual", "private", 0, Some(1))
        .execute(pool)
        .await
        .expect("valid session");

    assert_rejected(
        pool,
        sqlx::query("INSERT INTO game_processes (id, game_id, match_kind, value) VALUES (?1, ?2, 'regex', 'x')")
            .bind(MatcherId::generate())
            .bind(game),
        "bad match_kind",
    )
    .await;
    let config = |kind: &'static str, is_default: i64| {
        sqlx::query(
            "INSERT INTO game_launch_config (id, game_id, name, kind, target, is_default, created_at)
             VALUES (?1, ?2, 'Play', ?3, 'x', ?4, 0)",
        )
        .bind(LaunchConfigId::generate())
        .bind(game)
        .bind(kind)
        .bind(is_default)
    };
    assert_rejected(pool, config("shell", 0), "bad launch kind").await;
    assert_rejected(pool, config("uri", 2), "boolean 2").await;

    let game_row = |id: Vec<u8>, is_deleted: i64, imported: i64| {
        sqlx::query(
            "INSERT INTO game (id, name, added_by_id, is_deleted, imported_seconds, created_at)
             VALUES (?1, 'x', ?2, ?3, ?4, 0)",
        )
        .bind(id)
        .bind(user)
        .bind(is_deleted)
        .bind(imported)
    };
    let good_id = || GameId::generate().as_uuid().as_bytes().to_vec();
    assert_rejected(pool, game_row(good_id(), -1, 0), "boolean -1").await;
    assert_rejected(pool, game_row(vec![0; 15], 0, 0), "15-byte id").await;
    assert_rejected(
        pool,
        game_row(good_id(), 0, -5),
        "negative imported_seconds",
    )
    .await;
    game_row(good_id(), 1, 5)
        .execute(pool)
        .await
        .expect("valid game");

    // STRICT: a UUID as text is not a BLOB.
    assert_rejected(
        pool,
        sqlx::query("INSERT INTO game (id, name, added_by_id, created_at) VALUES (?1, 'x', ?2, 0)")
            .bind(GameId::generate().to_string())
            .bind(user),
        "text id",
    )
    .await;
    // Settings hold JSON.
    assert_rejected(
        pool,
        sqlx::query("INSERT INTO application_settings (key, value) VALUES ('k', 'not json')"),
        "invalid JSON",
    )
    .await;
}

#[tokio::test]
async fn one_default_launch_config_per_game() {
    let core = Core::open_temporary().await.expect("open");
    let pool = core.pool();
    let a = insert_game(&core, "A").await;
    let b = insert_game(&core, "B").await;
    let config = |game: GameId, is_default: bool| {
        sqlx::query(
            "INSERT INTO game_launch_config (id, game_id, name, target, is_default, created_at)
             VALUES (?1, ?2, 'Play', 'x', ?3, 0)",
        )
        .bind(LaunchConfigId::generate())
        .bind(game)
        .bind(is_default)
    };
    config(a, true).execute(pool).await.expect("first default");
    config(a, false).execute(pool).await.expect("non-default");
    config(a, false)
        .execute(pool)
        .await
        .expect("another non-default");
    config(b, true)
        .execute(pool)
        .await
        .expect("default of another game");
    assert_rejected(pool, config(a, true), "second default").await;
}

#[tokio::test]
async fn migration_3_keeps_every_matcher_and_allows_exe_folder() {
    // ADR 0015: the CHECK list of game_processes.match_kind is changed by rebuilding the table.
    let dir = tempfile::tempdir().expect("tempdir");
    let pool = open(&dir.path().join("gtt.db")).await.expect("open");
    MIGRATOR.run_to(2, &pool).await.expect("migrate to 2");

    let user = LocalUserId::generate();
    sqlx::query("INSERT INTO local_users (id, created_at) VALUES (?1, 0)")
        .bind(user)
        .execute(&pool)
        .await
        .expect("user");
    let game = GameId::generate();
    sqlx::query("INSERT INTO game (id, name, added_by_id, created_at) VALUES (?1, 'Game', ?2, 0)")
        .bind(game)
        .bind(user)
        .execute(&pool)
        .await
        .expect("game");
    let insert = |kind: &'static str, value: &'static str| {
        sqlx::query(
            "INSERT INTO game_processes (id, game_id, match_kind, value) VALUES (?1, ?2, ?3, ?4)",
        )
        .bind(MatcherId::generate())
        .bind(game)
        .bind(kind)
        .bind(value)
    };
    for (kind, value) in [
        ("exe_name", "Game.exe"),
        ("exe_path", "/g/Game.exe"),
        ("cmdline_contains", "-game"),
    ] {
        insert(kind, value).execute(&pool).await.expect("matcher");
    }
    assert_rejected(
        &pool,
        insert("exe_folder", "/g"),
        "exe_folder before migration 3",
    )
    .await;
    let before: Vec<(MatcherId, String, String)> =
        sqlx::query_as("SELECT id, match_kind, value FROM game_processes ORDER BY id")
            .fetch_all(&pool)
            .await
            .expect("before");

    migrate(&pool).await.expect("migrate");
    let after: Vec<(MatcherId, String, String)> =
        sqlx::query_as("SELECT id, match_kind, value FROM game_processes ORDER BY id")
            .fetch_all(&pool)
            .await
            .expect("after");
    assert_eq!(after, before, "every row is kept");
    insert("exe_folder", "/g")
        .execute(&pool)
        .await
        .expect("exe_folder");
    assert_rejected(
        &pool,
        insert("exe_name", "Game.exe"),
        "the unique index is back",
    )
    .await;
    assert_rejected(
        &pool,
        insert("exe_glob", "*"),
        "the CHECK list is still there",
    )
    .await;
    let fk: Vec<(String,)> = sqlx::query_as("SELECT \"table\" FROM pragma_foreign_key_check")
        .fetch_all(&pool)
        .await
        .expect("foreign key check");
    assert!(fk.is_empty(), "{fk:?}");
}

#[tokio::test]
async fn matchers_are_unique_per_game_kind_and_value() {
    let core = Core::open_temporary().await.expect("open");
    let game = insert_game(&core, "Game").await;
    let matcher = |kind: &'static str| {
        sqlx::query("INSERT INTO game_processes (id, game_id, match_kind, value) VALUES (?1, ?2, ?3, 'game.exe')")
            .bind(MatcherId::generate())
            .bind(game)
            .bind(kind)
    };
    matcher("exe_name")
        .execute(core.pool())
        .await
        .expect("first");
    matcher("exe_path")
        .execute(core.pool())
        .await
        .expect("other kind");
    assert_rejected(core.pool(), matcher("exe_name"), "duplicate matcher").await;
}

#[tokio::test]
async fn totals_view_counts_ended_sessions_plus_imported_seconds() {
    let core = Core::open_temporary().await.expect("open");
    let pool = core.pool();
    let played = insert_game(&core, "Played").await;
    let untouched = insert_game(&core, "Untouched").await;
    sqlx::query("UPDATE game SET imported_seconds = 100 WHERE id IN (?1, ?2)")
        .bind(played)
        .bind(untouched)
        .execute(pool)
        .await
        .expect("imported");

    let sessions = core.sessions();
    // 1.5 s + 2.5 s = 4 s; summed before truncation, so not 1 + 2.
    let s = sessions
        .start_tracked(crate::ids::SessionId::generate(), played, 10_000, 10_000)
        .await
        .expect("start");
    sessions.close(s.id, 11_500).await.expect("close");
    let s = sessions
        .start_tracked(crate::ids::SessionId::generate(), played, 20_000, 20_000)
        .await
        .expect("start");
    sessions.close(s.id, 22_500).await.expect("close");
    // A running session does not count.
    sessions
        .start_tracked(crate::ids::SessionId::generate(), played, 30_000, 90_000)
        .await
        .expect("running");

    let totals: Vec<(GameId, i64, i64, i64)> = sqlx::query_as(
        "SELECT game_id, session_ms, imported_seconds, total_seconds FROM game_totals",
    )
    .fetch_all(pool)
    .await
    .expect("totals");
    let row = |game: GameId| totals.iter().find(|t| t.0 == game).copied();
    assert_eq!(row(played), Some((played, 4_000, 100, 104)));
    assert_eq!(row(untouched), Some((untouched, 0, 100, 100)));
    assert_eq!(totals.len(), 2);
}

/// Inserts a backup config with the defaults of migration 7.
fn backup_config(
    game: GameId,
) -> sqlx::query::Query<'static, sqlx::Sqlite, sqlx::sqlite::SqliteArguments> {
    sqlx::query(
        "INSERT INTO game_backup_config (game_id, save_path, created_at) VALUES (?1, '/s', 0)",
    )
    .bind(game)
}

fn blob(sha256: &str) -> sqlx::query::Query<'_, sqlx::Sqlite, sqlx::sqlite::SqliteArguments> {
    sqlx::query("INSERT INTO backup_blob (sha256, size, created_at) VALUES (?1, 3, 0)").bind(sha256)
}

fn snapshot(
    id: uuid::Uuid,
    game: GameId,
    session: Option<SessionId>,
    trigger: &'static str,
    note: Option<&'static str>,
) -> sqlx::query::Query<'static, sqlx::Sqlite, sqlx::sqlite::SqliteArguments> {
    sqlx::query(
        "INSERT INTO backup_snapshot (id, game_id, session_id, trigger, note, file_count,
                                      total_size, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 1, 3, 0)",
    )
    .bind(id)
    .bind(game)
    .bind(session)
    .bind(trigger)
    .bind(note)
}

fn snapshot_file(
    snapshot: uuid::Uuid,
    path: &'static str,
    sha256: &'static str,
) -> sqlx::query::Query<'static, sqlx::Sqlite, sqlx::sqlite::SqliteArguments> {
    sqlx::query(
        "INSERT INTO backup_snapshot_file (snapshot_id, relative_path, sha256, size, mtime)
         VALUES (?1, ?2, ?3, 3, 0)",
    )
    .bind(snapshot)
    .bind(path)
    .bind(sha256)
}

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[tokio::test]
async fn migration_7_backup_config_has_the_defaults_and_ranges() {
    let core = Core::open_temporary().await.expect("open");
    let pool = core.pool();
    let game = insert_game(&core, "Game").await;
    backup_config(game).execute(pool).await.expect("config");
    #[allow(clippy::type_complexity)]
    let defaults: (
        i64,
        i64,
        Option<i64>,
        Option<i64>,
        String,
        Option<i64>,
        Option<i64>,
        String,
    ) = sqlx::query_as(
        "SELECT auto_enabled, min_session_minutes, auto_keep_last, auto_keep_days,
                    auto_keep_rule, manual_keep_last, manual_keep_days, manual_keep_rule
             FROM game_backup_config",
    )
    .fetch_one(pool)
    .await
    .expect("defaults");
    assert_eq!(
        defaults,
        (
            0,
            60,
            None,
            Some(30),
            "or".to_owned(),
            None,
            None,
            "or".to_owned()
        )
    );
    assert_rejected(pool, backup_config(game), "a second config of one game").await;

    let other = insert_game(&core, "Other").await;
    for (column, value) in [
        ("min_session_minutes", "-1"),
        ("min_session_minutes", "1441"),
        ("auto_enabled", "2"),
        ("auto_keep_last", "0"),
        ("auto_keep_last", "1001"),
        ("manual_keep_last", "0"),
        ("auto_keep_days", "0"),
        ("manual_keep_days", "3651"),
        ("auto_keep_rule", "'xor'"),
        ("manual_keep_rule", "'AND'"),
        ("include_globs", "'not json'"),
        ("include_globs", "'{}'"),
        (
            "exclude_globs",
            "json_array(1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33)",
        ),
    ] {
        let sql = format!(
            "INSERT INTO game_backup_config (game_id, save_path, created_at, {column})
             VALUES (?1, '/s', 0, {value})"
        );
        let sql: &'static str = Box::leak(sql.into_boxed_str());
        assert_rejected(pool, sqlx::query(sql).bind(other), column).await;
    }
    assert_rejected(
        pool,
        sqlx::query(
            "INSERT INTO game_backup_config (game_id, save_path, created_at) VALUES (?1, '', 0)",
        )
        .bind(other),
        "an empty save path",
    )
    .await;
    sqlx::query(
        "INSERT INTO game_backup_config (game_id, save_path, created_at, include_globs,
                                         exclude_globs, auto_keep_days, manual_keep_last)
         VALUES (?1, '/s', 0, '[\"*.sav\"]', NULL, NULL, 1000)",
    )
    .bind(other)
    .execute(pool)
    .await
    .expect("valid config");
}

#[tokio::test]
async fn migration_7_snapshot_rows_are_checked() {
    let core = Core::open_temporary().await.expect("open");
    let pool = core.pool();
    let game = insert_game(&core, "Game").await;
    for sha in [
        "",
        "abc",
        &SHA_A.to_uppercase(),
        &format!("{}g", &SHA_A[..63]),
    ] {
        let sha: &'static str = Box::leak(sha.to_owned().into_boxed_str());
        assert_rejected(pool, blob(sha), "a bad hash").await;
    }
    blob(SHA_A).execute(pool).await.expect("blob");
    blob(SHA_B).execute(pool).await.expect("blob");
    assert_rejected(pool, blob(SHA_A), "a blob twice").await;

    let id = uuid::Uuid::now_v7;
    assert_rejected(
        pool,
        snapshot(id(), game, None, "cloud_restore", None),
        "trigger",
    )
    .await;
    assert_rejected(
        pool,
        snapshot(id(), game, None, "auto", Some("note")),
        "a note on auto",
    )
    .await;
    let long: &'static str = Box::leak("x".repeat(201).into_boxed_str());
    assert_rejected(
        pool,
        snapshot(id(), game, None, "manual", Some(long)),
        "a long note",
    )
    .await;
    assert_rejected(
        pool,
        snapshot(id(), GameId::generate(), None, "manual", None),
        "an unknown game",
    )
    .await;
    assert_rejected(
        pool,
        snapshot(id(), game, Some(SessionId::generate()), "auto", None),
        "an unknown session",
    )
    .await;
    for trigger in ["auto", "manual", "pre_restore"] {
        snapshot(id(), game, None, trigger, None)
            .execute(pool)
            .await
            .expect(trigger);
    }
    let manual = id();
    snapshot(manual, game, None, "manual", Some(""))
        .execute(pool)
        .await
        .expect("an empty note");
    let skipped: i64 =
        sqlx::query_scalar("SELECT skipped_count FROM backup_snapshot WHERE id = ?1")
            .bind(manual)
            .fetch_one(pool)
            .await
            .expect("skipped");
    assert_eq!(skipped, 0);

    snapshot_file(manual, "a/b.sav", SHA_A)
        .execute(pool)
        .await
        .expect("file");
    assert_rejected(
        pool,
        snapshot_file(manual, "a/b.sav", SHA_B),
        "a path twice",
    )
    .await;
    assert_rejected(pool, snapshot_file(manual, "", SHA_B), "an empty path").await;
    assert_rejected(
        pool,
        snapshot_file(
            manual,
            "c.sav",
            "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
        ),
        "a blob without a row",
    )
    .await;
    assert_rejected(
        pool,
        snapshot_file(uuid::Uuid::now_v7(), "c.sav", SHA_A),
        "an unknown snapshot",
    )
    .await;
}

#[tokio::test]
async fn migration_7_foreign_key_actions() {
    let core = Core::open_temporary().await.expect("open");
    let pool = core.pool();
    let game = insert_game(&core, "Game").await;
    backup_config(game).execute(pool).await.expect("config");
    let session = core
        .sessions()
        .start_tracked(SessionId::generate(), game, 0, 10_000)
        .await
        .expect("session");
    core.sessions()
        .close(session.id, 20_000)
        .await
        .expect("end");
    blob(SHA_A).execute(pool).await.expect("blob");
    let snap = uuid::Uuid::now_v7();
    snapshot(snap, game, Some(session.id), "auto", None)
        .execute(pool)
        .await
        .expect("snapshot");
    snapshot_file(snap, "save.dat", SHA_A)
        .execute(pool)
        .await
        .expect("file");

    // A referenced blob: RESTRICT.
    assert_rejected(
        pool,
        sqlx::query("DELETE FROM backup_blob WHERE sha256 = ?1").bind(SHA_A),
        "delete a referenced blob",
    )
    .await;

    // Deleting the session keeps the snapshot, without its session.
    sqlx::query("DELETE FROM game_session WHERE id = ?1")
        .bind(session.id)
        .execute(pool)
        .await
        .expect("delete session");
    let session_id: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT session_id FROM backup_snapshot WHERE id = ?1")
            .bind(snap)
            .fetch_one(pool)
            .await
            .expect("snapshot");
    assert_eq!(session_id, None);

    // A game with snapshots: RESTRICT.
    assert_rejected(
        pool,
        sqlx::query("DELETE FROM game WHERE id = ?1").bind(game),
        "purge a game with snapshots",
    )
    .await;

    // The files go with their snapshot; then the blob can go.
    sqlx::query("DELETE FROM backup_snapshot WHERE id = ?1")
        .bind(snap)
        .execute(pool)
        .await
        .expect("delete snapshot");
    let files: i64 = sqlx::query_scalar("SELECT count(*) FROM backup_snapshot_file")
        .fetch_one(pool)
        .await
        .expect("files");
    assert_eq!(files, 0);
    sqlx::query("DELETE FROM backup_blob WHERE sha256 = ?1")
        .bind(SHA_A)
        .execute(pool)
        .await
        .expect("delete blob");

    // Without snapshots, the purge takes the config with it.
    sqlx::query("DELETE FROM game WHERE id = ?1")
        .bind(game)
        .execute(pool)
        .await
        .expect("purge");
    let configs: i64 = sqlx::query_scalar("SELECT count(*) FROM game_backup_config")
        .fetch_one(pool)
        .await
        .expect("configs");
    assert_eq!(configs, 0);
}

/// Inserts a cloud account row with the defaults of migration 8.
fn cloud_account(
    id: uuid::Uuid,
    user: LocalUserId,
    url: &'static str,
    remote_user: uuid::Uuid,
) -> sqlx::query::Query<'static, sqlx::Sqlite, sqlx::sqlite::SqliteArguments> {
    sqlx::query(
        "INSERT INTO cloud_accounts (id, local_user_id, server_url, remote_user_id,
                                     remote_device_id, display_name, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 'Player', 0)",
    )
    .bind(id)
    .bind(user)
    .bind(url)
    .bind(remote_user)
    .bind(uuid::Uuid::now_v7())
}

fn outbox_row(
    account: uuid::Uuid,
    kind: &'static str,
    entity: uuid::Uuid,
) -> sqlx::query::Query<'static, sqlx::Sqlite, sqlx::sqlite::SqliteArguments> {
    sqlx::query(
        "INSERT INTO sync_outbox (id, cloud_account_id, kind, entity_id, next_attempt_at,
                                  created_at)
         VALUES (?1, ?2, ?3, ?4, 0, 0)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(account)
    .bind(kind)
    .bind(entity)
}

#[tokio::test]
async fn migration_8_cloud_rows_are_checked() {
    let core = Core::open_temporary().await.expect("open");
    let pool = core.pool();
    let user = core.local_user_id();
    let account = uuid::Uuid::now_v7();
    let remote_user = uuid::Uuid::now_v7();
    cloud_account(account, user, "https://a.example", remote_user)
        .execute(pool)
        .await
        .expect("account");
    let (status, sync, http): (String, String, i64) =
        sqlx::query_as("SELECT status, session_sync, plain_http_acknowledged FROM cloud_accounts")
            .fetch_one(pool)
            .await
            .expect("defaults");
    assert_eq!((status.as_str(), sync.as_str(), http), ("active", "on", 0));

    assert_rejected(
        pool,
        cloud_account(
            uuid::Uuid::now_v7(),
            user,
            "https://a.example",
            uuid::Uuid::now_v7(),
        ),
        "the same server twice for the user",
    )
    .await;
    for (column, value) in [
        ("status", "gone"),
        ("session_sync", "maybe"),
        ("server_url", ""),
    ] {
        assert_rejected(
            pool,
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE cloud_accounts SET {column} = ?1"
            )))
            .bind(value),
            column,
        )
        .await;
    }
    assert_rejected(
        pool,
        sqlx::query("UPDATE cloud_accounts SET plain_http_acknowledged = 2"),
        "a boolean",
    )
    .await;
    assert_rejected(
        pool,
        sqlx::query("UPDATE cloud_accounts SET remote_device_id = x'00'"),
        "a short id",
    )
    .await;

    let entity = uuid::Uuid::now_v7();
    outbox_row(account, "session.upsert", entity)
        .execute(pool)
        .await
        .expect("outbox");
    for kind in [
        "session.delete",
        "snapshot.upload",
        "game.resolve",
        "profile.update",
        "privacy.update",
    ] {
        outbox_row(account, kind, entity)
            .execute(pool)
            .await
            .unwrap_or_else(|e| panic!("{kind}: {e}"));
    }
    assert_rejected(
        pool,
        outbox_row(account, "session.upsert", entity),
        "the same work twice",
    )
    .await;
    assert_rejected(
        pool,
        outbox_row(account, "session.edit", uuid::Uuid::now_v7()),
        "an unknown kind",
    )
    .await;
    assert_rejected(
        pool,
        outbox_row(uuid::Uuid::now_v7(), "session.upsert", uuid::Uuid::now_v7()),
        "an unknown account",
    )
    .await;
    for (column, value) in [("payload", "{not json"), ("attempts", "-1")] {
        assert_rejected(
            pool,
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE sync_outbox SET {column} = ?1"
            )))
            .bind(value),
            column,
        )
        .await;
    }
    assert_rejected(
        pool,
        sqlx::query(
            "INSERT INTO sync_rejection (id, cloud_account_id, kind, entity_id, code, rejected_at)
             VALUES (?1, ?2, 'session.upsert', ?3, '', 0)",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(account)
        .bind(entity),
        "an empty code",
    )
    .await;
}

#[tokio::test]
async fn migration_8_foreign_key_actions() {
    let core = Core::open_temporary().await.expect("open");
    let pool = core.pool();
    let account = uuid::Uuid::now_v7();
    cloud_account(
        account,
        core.local_user_id(),
        "https://a.example",
        uuid::Uuid::now_v7(),
    )
    .execute(pool)
    .await
    .expect("account");
    let game = insert_game(&core, "Game").await;
    let other = insert_game(&core, "Other").await;
    for g in [game, other] {
        sqlx::query(
            "INSERT INTO game_cloud_mapping (cloud_account_id, game_id, remote_user_game_id,
                                             mapped_at)
             VALUES (?1, ?2, ?3, 0)",
        )
        .bind(account)
        .bind(g)
        .bind(uuid::Uuid::now_v7())
        .execute(pool)
        .await
        .expect("mapping");
    }
    // A tombstone outlives its session: no foreign key on entity_id.
    outbox_row(account, "session.delete", uuid::Uuid::now_v7())
        .execute(pool)
        .await
        .expect("tombstone");
    sqlx::query(
        "INSERT INTO sync_rejection (id, cloud_account_id, kind, entity_id, code, rejected_at)
         VALUES (?1, ?2, 'session.upsert', ?3, 'sessions.too_long', 0)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(account)
    .bind(uuid::Uuid::now_v7())
    .execute(pool)
    .await
    .expect("rejection");

    // The local user: RESTRICT.
    assert_rejected(
        pool,
        sqlx::query("DELETE FROM local_users"),
        "delete the user of an account",
    )
    .await;

    // A purged game takes its mapping.
    sqlx::query("DELETE FROM game WHERE id = ?1")
        .bind(game)
        .execute(pool)
        .await
        .expect("purge");
    let mappings: i64 = sqlx::query_scalar("SELECT count(*) FROM game_cloud_mapping")
        .fetch_one(pool)
        .await
        .expect("mappings");
    assert_eq!(mappings, 1);

    // Forget server takes everything of the account.
    sqlx::query("DELETE FROM cloud_accounts")
        .execute(pool)
        .await
        .expect("forget");
    for table in ["game_cloud_mapping", "sync_outbox", "sync_rejection"] {
        let n: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
                .fetch_one(pool)
                .await
                .expect("count");
        assert_eq!(n, 0, "{table}");
    }
    assert!(core.games().get(other).await.is_ok());
}
