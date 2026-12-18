//! Replace: everything is deleted first, then the file is imported (ADR 0024 § Replace).

use super::*;
use crate::secrets::SecretInput;
use crate::themes::{DARK_ID, LIGHT_ID, ThemeMode};
use crate::tracker::UnwrittenSession;

#[tokio::test]
async fn replace_is_refused_while_a_session_runs() {
    let core = core().await;
    let hades = game_id(1);
    insert_game(&core, hades, "Hades").await;
    insert_session(&core, SessionId::generate(), hades, NOW - HOUR, None).await;
    let before = snapshot(&core).await;
    let answer = Answer::yes();
    let error = core
        .transfer()
        .import_bytes(bytes(&base()), ImportMode::Replace, &answer)
        .await
        .expect_err("running");
    assert_eq!(error.code(), "transfer.session_running");
    assert!(answer.asked().is_empty(), "asked before it was refused");
    assert_eq!(snapshot(&core).await, before);
    assert!(!core.db_backups().folder().exists());
    // Merge is not refused.
    assert!(matches!(
        import(&core, &base(), ImportMode::Merge).await,
        Ok(ImportOutcome::Imported(_))
    ));
}

#[tokio::test]
async fn replace_is_refused_while_the_tracker_has_an_unwritten_session() {
    let core = core().await;
    insert_game(&core, game_id(1), "Hades").await;
    core.sessions().unwritten().lock().push(UnwrittenSession {
        session_id: SessionId::generate(),
        game_id: game_id(1),
        started_at: NOW - 5_000,
        ended_at: None,
    });
    let error = import(&core, &base(), ImportMode::Replace)
        .await
        .expect_err("running");
    assert_eq!(error.code(), "transfer.session_running");
    assert_eq!(count(&core, "game").await, 1);
}

#[tokio::test]
async fn replace_deletes_everything_but_what_it_keeps() {
    let core = core().await;
    let old = game_id(1);
    insert_game(&core, old, "Old").await;
    insert_session(
        &core,
        SessionId::generate(),
        old,
        NOW - 3 * HOUR,
        Some(NOW - 2 * HOUR),
    )
    .await;
    sqlx::query("UPDATE game SET is_deleted = 1 WHERE id = ?1")
        .bind(old)
        .execute(core.pool())
        .await
        .expect("soft delete");
    let dark = core.themes().get(DARK_ID).await.expect("dark").document;
    core.themes().create("Mine", &dark).await.expect("theme");
    let settings = core.settings();
    settings
        .set("startup.launch_on_login", json!(true))
        .await
        .expect("set");
    settings
        .set("ui.layout", json!("compact"))
        .await
        .expect("set");
    settings
        .set("tracking.min_session_s", json!(60))
        .await
        .expect("set");
    sqlx::query(
        "INSERT INTO application_settings (key, value) VALUES ('legacy.offer_dismissed_at', '1')",
    )
    .execute(core.pool())
    .await
    .expect("internal");
    core.secrets()
        .set_sgdb_api_key(SecretInput::new("abc123".to_owned()))
        .await
        .expect("key");
    let user = core.local_user_id();

    let mut file = base();
    push(&mut file, "games", game(2, "New"));
    file["settings"] = json!({ "ui.layout": "vertical" });
    let mut events = core.events().subscribe();
    let summary = imported(&core, &file, ImportMode::Replace).await;
    let deleted = summary.deleted.expect("deleted counts");
    assert_eq!((deleted.games, deleted.sessions, deleted.themes), (1, 1, 1));
    assert_eq!(summary.games.new, 1);
    let mut changed = summary.settings_changed.clone();
    changed.sort();
    assert_eq!(changed, vec!["tracking.min_session_s", "ui.layout"]);

    let ids: Vec<GameId> = sqlx::query_scalar("SELECT id FROM game")
        .fetch_all(core.pool())
        .await
        .expect("games");
    assert_eq!(ids, vec![game_id(2)]);
    assert_eq!(count(&core, "game_session").await, 0);
    let themes: Vec<ThemeProfileId> = core
        .themes()
        .list()
        .await
        .expect("themes")
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(themes, vec![DARK_ID, LIGHT_ID]);
    assert_eq!(core.local_user_id(), user);
    let all = core.settings().get_all().await.expect("settings");
    assert_eq!(all["startup.launch_on_login"], true);
    assert_eq!(all["ui.layout"], "vertical");
    assert_eq!(all["tracking.min_session_s"], 10);
    let internal: Option<String> = sqlx::query_scalar(
        "SELECT value FROM application_settings WHERE key = 'legacy.offer_dismissed_at'",
    )
    .fetch_optional(core.pool())
    .await
    .expect("internal");
    assert_eq!(internal.as_deref(), Some("1"));
    assert!(core.secrets().sgdb_api_key().await.expect("key").is_some());

    let events = drain(&mut events);
    let games: Vec<Vec<GameId>> = events
        .iter()
        .filter_map(|e| match e {
            CoreEvent::GamesChanged(c) => Some(c.game_ids.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(games, vec![vec![old, game_id(2)]]);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, CoreEvent::SettingsChanged(_)))
    );
}

#[tokio::test]
async fn a_pinned_custom_theme_goes_back_to_system_unless_the_file_has_it() {
    for file_has_it in [false, true] {
        let core = core().await;
        let dark = core.themes().get(DARK_ID).await.expect("dark").document;
        let mine = core.themes().create("Mine", &dark).await.expect("theme");
        core.themes().set_active(Some(mine.id)).await.expect("pin");
        let mut file = base();
        if file_has_it {
            let mut entry = theme(1, "Mine from the file");
            entry["id"] = json!(mine.id);
            entry["document"] = dark.clone();
            push(&mut file, "themes", entry);
        }
        let mut events = core.events().subscribe();
        imported(&core, &file, ImportMode::Replace).await;
        let active = core.themes().active().await.expect("active");
        let theme_events = drain(&mut events)
            .into_iter()
            .filter(|e| matches!(e, CoreEvent::ThemeChanged(_)))
            .count();
        if file_has_it {
            assert_eq!(active.mode, ThemeMode::Pinned);
            assert_eq!(active.selected_id, Some(mine.id));
            assert_eq!(active.name, "Mine from the file");
            assert_eq!(theme_events, 0);
        } else {
            assert_eq!(active.mode, ThemeMode::System);
            assert_eq!(theme_events, 1);
        }
    }
}

#[tokio::test]
async fn the_image_folders_of_deleted_games_are_removed_after_the_commit() {
    let images = tempfile::tempdir().expect("tempdir");
    let core = Core::open_temporary_with_images(images.path())
        .await
        .expect("open");
    core.sessions().use_clocks(Arc::new(FakeClocks::new(NOW)));
    let old = game_id(1);
    let kept_id = game_id(2);
    insert_game(&core, old, "Old").await;
    insert_game(&core, kept_id, "Same ID in the file").await;
    for game in [old, kept_id] {
        let dir = images.path().join(game.to_string());
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("icon.0123abcd.png"), b"png").expect("write");
    }
    let unrelated = images.path().join("not-a-game");
    std::fs::create_dir_all(&unrelated).expect("mkdir");

    let mut file = base();
    let mut entry = game(2, "Same ID in the file");
    entry["is_deleted"] = json!(true);
    push(&mut file, "games", entry);
    imported(&core, &file, ImportMode::Replace).await;
    assert!(!images.path().join(old.to_string()).exists());
    // An imported game with a deleted game's ID starts with no images.
    assert!(!images.path().join(kept_id.to_string()).exists());
    assert!(unrelated.exists());
}

#[tokio::test]
async fn replace_needs_every_reference_in_the_file() {
    let core = core().await;
    insert_game(&core, game_id(1), "Only in the database").await;
    let mut file = base();
    push(
        &mut file,
        "sessions",
        session(10, 1, NOW - 2 * HOUR, NOW - HOUR),
    );
    let error = import(&core, &file, ImportMode::Replace)
        .await
        .expect_err("dangling");
    assert_eq!(field_of(&error).as_deref(), Some("game_id"));
    assert_eq!(count(&core, "game").await, 1);
}

#[tokio::test]
async fn replace_with_ids_that_were_in_the_database_works() {
    let core = core().await;
    let hades = game_id(1);
    insert_game(&core, hades, "Hades").await;
    let session_id = SessionId::from_uuid(Uuid::from_u128(10));
    insert_session(
        &core,
        session_id,
        hades,
        NOW - 3 * HOUR,
        Some(NOW - 2 * HOUR),
    )
    .await;
    let mut file = base();
    let mut entry = game(1, "Hades");
    entry["imported_seconds"] = json!(100);
    push(&mut file, "games", entry);
    push(
        &mut file,
        "sessions",
        session(10, 1, NOW - 5 * HOUR, NOW - 4 * HOUR),
    );
    push(
        &mut file,
        "launch_configs",
        config(20, 1, &absolute("h.exe")),
    );
    let summary = imported(&core, &file, ImportMode::Replace).await;
    assert_eq!(summary.sessions.new, 1);
    let started: i64 = sqlx::query_scalar("SELECT started_at FROM game_session WHERE id = ?1")
        .bind(session_id)
        .fetch_one(core.pool())
        .await
        .expect("session");
    assert_eq!(started, NOW - 5 * HOUR);
    let total: i64 = sqlx::query_scalar("SELECT total_seconds FROM game_totals WHERE game_id = ?1")
        .bind(hades)
        .fetch_one(core.pool())
        .await
        .expect("total");
    assert_eq!(total, 3600 + 100);
    assert_totals_add_up(&core).await;
    let configs = core
        .games()
        .launch_configs()
        .list(hades)
        .await
        .expect("list");
    assert!(configs[0].is_default);
}

/// A replace deletes every session. The ones the file does not bring back get a tombstone in the
/// same transaction; an import queues no upsert and no resolve (ADR 0047).
#[tokio::test]
async fn replace_writes_tombstones_for_the_sessions_it_drops() {
    use crate::cloud::{AccountStatus, OutboxKind, SessionSync};
    use crate::db::testing::{insert_cloud_account, outbox_rows};

    let core = core().await;
    insert_cloud_account(&core, AccountStatus::Active, SessionSync::On).await;
    let hades = game_id(1);
    insert_game(&core, hades, "Hades").await;
    let kept = SessionId::from_uuid(Uuid::from_u128(10));
    let dropped = SessionId::from_uuid(Uuid::from_u128(11));
    insert_session(&core, kept, hades, NOW - 3 * HOUR, Some(NOW - 2 * HOUR)).await;
    insert_session(&core, dropped, hades, NOW - 5 * HOUR, Some(NOW - 4 * HOUR)).await;

    let mut file = base();
    push(&mut file, "games", game(1, "Hades"));
    push(&mut file, "games", game(2, "Celeste"));
    push(
        &mut file,
        "sessions",
        session(10, 1, NOW - 3 * HOUR, NOW - 2 * HOUR),
    );
    push(
        &mut file,
        "sessions",
        session(12, 2, NOW - HOUR, NOW - HOUR / 2),
    );
    imported(&core, &file, ImportMode::Replace).await;
    // The games the import writes are resolved in its transaction; its sessions are not queued.
    let resolve = |n: u128| (OutboxKind::GameResolve, Uuid::from_u128(n));
    assert_eq!(
        outbox_rows(&core).await,
        vec![
            resolve(1),
            resolve(2),
            (OutboxKind::SessionDelete, dropped.as_uuid())
        ]
    );

    // A merge deletes nothing; its new game is resolved, its session is not queued.
    let mut more = base();
    push(&mut more, "games", game(3, "Inside"));
    push(
        &mut more,
        "sessions",
        session(13, 3, NOW - 9 * HOUR, NOW - 8 * HOUR),
    );
    imported(&core, &more, ImportMode::Merge).await;
    assert_eq!(
        outbox_rows(&core).await,
        vec![
            resolve(1),
            resolve(2),
            resolve(3),
            (OutboxKind::SessionDelete, dropped.as_uuid())
        ]
    );
}
