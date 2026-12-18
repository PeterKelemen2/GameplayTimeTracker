//! Tests of the schema and the startup step. They need a running Postgres: see [`crate::testing`].

use std::collections::BTreeSet;

use sqlx::{Connection, PgConnection, PgPool, postgres::PgConnectOptions};
use uuid::Uuid;

use super::*;
use crate::testing::{config, db_test, hasher};

const ALL_PERMISSIONS: [&str; 7] = [
    "users.manage",
    "server.settings",
    "audit.read",
    "catalog.merge",
    "stats.view_public",
    "files.read_any",
    "storage.view",
];

async fn insert_user(pool: &PgPool, email: &str, username: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO users (id, email, username, password_hash, created_at) VALUES ($1, $2, $3, 'x', now())",
    )
    .bind(id)
    .bind(email)
    .bind(username)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The constraint that a unique violation names, or a panic for any other result.
fn unique_violation(result: Result<Uuid, sqlx::Error>) -> String {
    let error = result.expect_err("the insert should fail");
    let db_error = error.as_database_error().expect("a database error");
    assert!(db_error.is_unique_violation(), "{error}");
    db_error.constraint().expect("a constraint name").to_owned()
}

async fn permissions_of(pool: &PgPool, role: &str) -> BTreeSet<String> {
    sqlx::query_scalar(
        "SELECT p.name FROM role_permissions rp
         JOIN roles r ON r.id = rp.role_id
         JOIN permissions p ON p.id = rp.permission_id
         WHERE r.name = $1",
    )
    .bind(role)
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .collect()
}

db_test! {
    async fn migrations_seed_the_roles_and_their_permissions(pool: PgPool) {
        let roles: Vec<(Uuid, String)> = sqlx::query_as("SELECT id, name FROM roles ORDER BY name")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(
            roles,
            [(ADMIN_ROLE_ID, "admin".to_owned()), (USER_ROLE_ID, "user".to_owned())]
        );

        let permissions: BTreeSet<String> = sqlx::query_scalar("SELECT name FROM permissions")
            .fetch_all(&pool)
            .await
            .unwrap()
            .into_iter()
            .collect();
        let all: BTreeSet<String> = ALL_PERMISSIONS.iter().map(|&p| p.to_owned()).collect();
        assert_eq!(permissions, all);

        assert_eq!(permissions_of(&pool, "admin").await, all);
        assert_eq!(
            permissions_of(&pool, "user").await,
            BTreeSet::from(["stats.view_public".to_owned()])
        );
    }
}

db_test! {
    /// Every `Permission` marker type names a seeded permission, and every seeded permission has a marker.
    async fn permission_markers_match_the_seeded_permissions(pool: PgPool) {
        let seeded: BTreeSet<String> = sqlx::query_scalar("SELECT name FROM permissions")
            .fetch_all(&pool)
            .await
            .unwrap()
            .into_iter()
            .collect();
        let markers: BTreeSet<String> = crate::auth::extract::ALL_PERMISSION_NAMES
            .iter()
            .map(|&name| name.to_owned())
            .collect();
        assert_eq!(markers, seeded);
    }
}

db_test! {
    async fn the_audit_log_takes_inserts_and_refuses_every_change(pool: PgPool) {
        let insert = "INSERT INTO audit_log (id, action, created_at) VALUES ($1, 'user.create', now())";
        let id = Uuid::now_v7();
        sqlx::query(insert).bind(id).execute(&pool).await.unwrap();

        for statement in [
            "UPDATE audit_log SET action = 'changed'",
            "DELETE FROM audit_log",
            "TRUNCATE audit_log",
        ] {
            let error = sqlx::query(statement).execute(&pool).await.expect_err(statement);
            let db_error = error.as_database_error().expect("a database error");
            assert_eq!(db_error.code().as_deref(), Some("42501"), "{statement}: {error}");
            assert!(db_error.message().contains("append-only"), "{statement}: {error}");
        }

        // The row is unchanged, and the next insert still works.
        let action: String = sqlx::query_scalar("SELECT action FROM audit_log WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(action, "user.create");
        sqlx::query(insert).bind(Uuid::now_v7()).execute(&pool).await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 2);
    }
}

db_test! {
    async fn usernames_are_unique_after_nfkc_and_lower_case(pool: PgPool) {
        insert_user(&pool, "a@example.com", "admin").await.unwrap();

        for (n, taken) in ["Admin", "ADMIN", "ａｄｍｉｎ", "ＡＤＭＩＮ"].into_iter().enumerate() {
            let result = insert_user(&pool, &format!("b{n}@example.com"), taken).await;
            assert_eq!(unique_violation(result), "users_username_key", "{taken}");
        }

        // Different names are fine.
        insert_user(&pool, "c@example.com", "admin2").await.unwrap();
        insert_user(&pool, "d@example.com", "ádmin").await.unwrap();
    }
}

db_test! {
    async fn emails_are_unique(pool: PgPool) {
        insert_user(&pool, "same@example.com", "first").await.unwrap();
        let result = insert_user(&pool, "same@example.com", "second").await;
        assert_eq!(unique_violation(result), "users_email_key");
    }
}

db_test! {
    async fn check_constraints_refuse_unknown_values(pool: PgPool) {
        let user = insert_user(&pool, "a@example.com", "alice").await.unwrap();

        let visibility = sqlx::query("UPDATE users SET default_visibility = 'friends' WHERE id = $1")
            .bind(user)
            .execute(&pool)
            .await;
        assert!(visibility.is_err(), "default_visibility accepted 'friends'");

        let device = Uuid::now_v7();
        sqlx::query("INSERT INTO devices (id, user_id, name, created_at) VALUES ($1, $2, 'PC', now())")
            .bind(device)
            .bind(user)
            .execute(&pool)
            .await
            .unwrap();

        let session = "INSERT INTO auth_sessions (id, user_id, device_id, session_type, expires_at, created_at)
                       VALUES ($1, $2, $3, $4, now() + interval '30 days', now())";
        // An unknown type, a web session with a device, a device session without one (M6), and a device session whose
        // device does not exist (the M6 foreign key).
        for (session_type, device) in [
            ("api", None),
            ("web", Some(device)),
            ("device", None),
            ("device", Some(Uuid::now_v7())),
        ] {
            let result = sqlx::query(session)
                .bind(Uuid::now_v7())
                .bind(user)
                .bind(device)
                .bind(session_type)
                .execute(&pool)
                .await;
            assert!(result.is_err(), "accepted a {session_type} session with device {device:?}");
        }
        // A web session without a device, and a device session with its device.
        for (session_type, device) in [("web", None), ("device", Some(device))] {
            sqlx::query(session)
                .bind(Uuid::now_v7())
                .bind(user)
                .bind(device)
                .bind(session_type)
                .execute(&pool)
                .await
                .unwrap();
        }
    }
}

db_test! {
    migrations = false;
    /// Two replicas start at once: both succeed, the migrations run once, and the lock is free afterwards.
    async fn prepare_runs_safely_twice_at_once(pool: PgPool) {
        let (config, hasher) = (config(), hasher(2));
        let (first, second) = tokio::join!(
            prepare(&pool, &config, &hasher),
            prepare(&pool, &config, &hasher)
        );
        // No user and no env bootstrap: each start stores and logs its own setup token.
        for outcome in [first.unwrap(), second.unwrap()] {
            assert!(matches!(outcome, StartupOutcome::SetupTokenIssued { .. }), "{outcome:?}");
        }

        let applied: i64 = sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE success")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(applied, i64::try_from(MIGRATOR.iter().count()).unwrap());
        let roles: i64 = sqlx::query_scalar("SELECT count(*) FROM roles")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(roles, 2);

        // Another session can take the startup lock, so neither call left it held.
        let options = PgConnectOptions::clone(&pool.connect_options());
        let mut conn = PgConnection::connect_with(&options).await.unwrap();
        let free: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(STARTUP_LOCK_KEY)
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert!(free);
        conn.close().await.unwrap();

        // A later start finds nothing to do.
        prepare(&pool, &config, &hasher).await.unwrap();
    }
}

db_test! {
    async fn a_superuser_role_is_warned_about_and_a_plain_role_is_not(pool: PgPool) {
        let mut conn = pool.acquire().await.unwrap();
        let superuser: bool =
            sqlx::query_scalar("SELECT rolsuper FROM pg_roles WHERE rolname = current_user")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
        let log = crate::testing::LogCapture::start();
        assert_eq!(warn_if_superuser(&mut conn).await.unwrap(), superuser);
        assert_eq!(log.text().contains("the database role is a superuser"), superuser);

        // A plain role, for this connection only. Role names are cluster-wide, so the name is unique.
        if superuser {
            let role = format!("gtt_plain_{}", Uuid::now_v7().simple());
            sqlx::query(sqlx::AssertSqlSafe(format!("CREATE ROLE {role} NOLOGIN"))).execute(&mut *conn).await.unwrap();
            sqlx::query(sqlx::AssertSqlSafe(format!("SET ROLE {role}"))).execute(&mut *conn).await.unwrap();
            let log = crate::testing::LogCapture::start();
            assert!(!warn_if_superuser(&mut conn).await.unwrap());
            assert!(!log.text().contains("superuser"), "{}", log.text());
            sqlx::query("RESET ROLE").execute(&mut *conn).await.unwrap();
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE {role}"))).execute(&mut *conn).await.unwrap();
        }
    }
}

db_test! {
    /// Postgres does not index foreign keys on its own: every foreign key's columns lead some index.
    async fn every_foreign_key_is_indexed(pool: PgPool) {
        let missing: Vec<(String, String)> = sqlx::query_as(
            "SELECT c.conrelid::regclass::text, c.conname::text
             FROM pg_constraint c
             WHERE c.contype = 'f'
               AND NOT EXISTS (
                   SELECT 1 FROM pg_index i
                   WHERE i.indrelid = c.conrelid
                     AND (string_to_array(i.indkey::text, ' ')::int2[])[1:cardinality(c.conkey)] = c.conkey
               )
             ORDER BY 1, 2",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert!(missing.is_empty(), "foreign keys without an index: {missing:?}");
    }
}

db_test! {
    /// The M6 tables refuse rows that the server's own checks would never write.
    async fn m6_check_constraints_refuse_bad_rows(pool: PgPool) {
        let user = insert_user(&pool, "a@example.com", "alice").await.unwrap();
        let device = Uuid::now_v7();
        sqlx::query("INSERT INTO devices (id, user_id, name, created_at) VALUES ($1, $2, 'PC', now())")
            .bind(device)
            .bind(user)
            .execute(&pool)
            .await
            .unwrap();
        let user_game = Uuid::now_v7();
        sqlx::query("INSERT INTO user_games (id, user_id, display_name, created_at) VALUES ($1, $2, 'Game', now())")
            .bind(user_game)
            .bind(user)
            .execute(&pool)
            .await
            .unwrap();

        let refused = [
            "INSERT INTO devices (id, user_id, name, created_at) VALUES (gen_random_uuid(), $1, '', now())",
            "INSERT INTO devices (id, user_id, name, platform, created_at) VALUES (gen_random_uuid(), $1, 'x', 'macos', now())",
            "INSERT INTO devices (id, user_id, name, client_version, created_at)
             VALUES (gen_random_uuid(), $1, 'x', repeat('1', 33), now())",
            "INSERT INTO devices (id, user_id, name, created_at) VALUES (gen_random_uuid(), $1, repeat('a', 65), now())",
            "INSERT INTO user_games (id, user_id, display_name, auto_keep_rule, created_at)
             VALUES (gen_random_uuid(), $1, 'G', 'xor', now())",
            "INSERT INTO user_games (id, user_id, display_name, created_at) VALUES (gen_random_uuid(), $1, '', now())",
        ];
        for sql in refused {
            assert!(sqlx::query(sql).bind(user).execute(&pool).await.is_err(), "{sql}");
        }

        let session = "INSERT INTO game_sessions
                (id, user_id, user_game_id, device_id, local_session_id, started_at, ended_at, source, visibility, created_at)
             VALUES (gen_random_uuid(), $1, $2, $3, gen_random_uuid(), $4::timestamptz, $5::timestamptz, $6, $7, now())";
        for (started, ended, source, visibility) in [
            ("2026-01-01T10:00:00Z", "2026-01-01T10:00:00Z", "tracked", "public"),
            ("2026-01-01T10:00:00Z", "2026-01-01T09:00:00Z", "tracked", "public"),
            ("2026-01-01T10:00:00Z", "2026-01-08T10:00:01Z", "tracked", "public"),
            ("1999-12-31T23:00:00Z", "1999-12-31T23:30:00Z", "tracked", "public"),
            ("2026-01-01T10:00:00Z", "2026-01-01T11:00:00Z", "live", "public"),
            ("2026-01-01T10:00:00Z", "2026-01-01T11:00:00Z", "tracked", "friends"),
        ] {
            let result = sqlx::query(session)
                .bind(user).bind(user_game).bind(device)
                .bind(started).bind(ended).bind(source).bind(visibility)
                .execute(&pool)
                .await;
            assert!(result.is_err(), "{started} {ended} {source} {visibility}");
        }
        sqlx::query(session)
            .bind(user).bind(user_game).bind(device)
            .bind("2026-01-01T10:00:00Z").bind("2026-01-08T10:00:00Z").bind("imported").bind("private")
            .execute(&pool)
            .await
            .unwrap();

        let offset = "INSERT INTO imported_offsets (user_id, legacy_key, user_game_id, device_id, seconds, created_at)
                      VALUES ($1, gen_random_uuid(), $2, $3, $4, now())";
        for (seconds, ok) in [(-1_i64, false), (360_000_001, false), (0, true), (360_000_000, true)] {
            let result = sqlx::query(offset)
                .bind(user).bind(user_game).bind(device).bind(seconds)
                .execute(&pool)
                .await;
            assert_eq!(result.is_ok(), ok, "{seconds}");
        }

        // One live user game per identified game and user; a deleted one does not count.
        let game = Uuid::now_v7();
        sqlx::query("INSERT INTO games (id, name, created_at) VALUES ($1, 'Game', now())")
            .bind(game)
            .execute(&pool)
            .await
            .unwrap();
        let identified = "INSERT INTO user_games (id, user_id, game_id, display_name, deleted_at, created_at)
                          VALUES (gen_random_uuid(), $1, $2, 'G', $3, now())";
        let deleted: Option<time::OffsetDateTime> = Some(time::OffsetDateTime::now_utc());
        sqlx::query(identified).bind(user).bind(game).bind(deleted).execute(&pool).await.unwrap();
        sqlx::query(identified).bind(user).bind(game).bind(None::<time::OffsetDateTime>).execute(&pool).await.unwrap();
        assert!(
            sqlx::query(identified).bind(user).bind(game).bind(None::<time::OffsetDateTime>).execute(&pool).await.is_err()
        );

        // An SGDB ID is a positive decimal integer.
        let external = "INSERT INTO game_external_ids (id, game_id, provider, external_id) VALUES (gen_random_uuid(), $1, $2, $3)";
        for (provider, id) in [("sgdb", "0"), ("sgdb", "12a"), ("sgdb", "-5"), ("steam", "570")] {
            assert!(sqlx::query(external).bind(game).bind(provider).bind(id).execute(&pool).await.is_err(), "{provider} {id}");
        }
        sqlx::query(external).bind(game).bind("sgdb").bind("5254").execute(&pool).await.unwrap();
    }
}
