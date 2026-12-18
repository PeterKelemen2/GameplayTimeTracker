//! `cloud-server reset-password` ([ADR 0049]): the core function against a real database, and through the login
//! afterwards.
//!
//! [ADR 0049]: ../../../../../docs/decisions/0049-recovering-an-admin-from-the-command-line-and-no-published-image-yet.md

use axum::http::StatusCode;
use serde_json::json;
use sqlx::PgPool;

use super::{PASSWORD, Server};
use crate::{
    db::{ADMIN_ROLE_ID, MIGRATOR, USER_ROLE_ID},
    reset_password::{self, ResetError},
    testing::{db_test, hasher},
};

db_test! {
    async fn a_reset_sets_a_temporary_password_and_signs_the_user_out_everywhere(pool: PgPool) {
        let server = Server::new(pool);
        let admin = server.user("root@example.com", "Root", ADMIN_ROLE_ID, false).await;
        let cookie = server.login("root@example.com", PASSWORD).await;
        let first = server.pair(&cookie, None).await;
        let second = server.pair(&cookie, None).await;
        let (_, bob_cookie) = server.logged_in("bob@example.com", "bob").await;

        let reset = reset_password::reset(server.pool(), &hasher(1), " ROOT@Example.com ").await.unwrap();
        assert_eq!(reset.user_id, admin);
        assert_eq!(reset.username, "Root");
        assert!(!reset.disabled);
        assert_eq!((reset.revoked_sessions, reset.revoked_devices), (3, 2));
        let temporary = reset.temporary_password.expose().clone();
        assert_eq!(temporary.len(), 20);
        let report = reset_password::report(&reset);
        assert!(report.contains(&temporary));

        // Every session and device is gone; Bob is untouched.
        server.get("/api/v1/me").session(&cookie).send().await.assert_error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
        assert!(!server.bearer_works(&first.access).await);
        assert!(server.device_revoked(second.device).await);
        assert_eq!(server.get("/api/v1/me").session(&bob_cookie).send().await.status, StatusCode::OK);

        // The old password is gone, the temporary one works and must be changed.
        server.post("/api/v1/auth/login", json!({ "email": "root@example.com", "password": PASSWORD })).send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.invalid_credentials");
        let fresh = server.login("root@example.com", &temporary).await;
        let me = server.get("/api/v1/me").session(&fresh).send().await;
        assert_eq!(me.json["must_change_password"], true);
        server.get("/api/v1/admin/users").session(&fresh).send().await
            .assert_error(StatusCode::FORBIDDEN, "auth.password_change_required");

        let audit = server.audit().await;
        let row = audit.iter().find(|row| row.action == "user.password_reset").unwrap();
        assert_eq!(row.actor_user_id, None);
        assert_eq!((row.target_type.as_deref(), row.target_id), (Some("user"), Some(admin)));
        assert_eq!(row.details(), json!({ "via": "cli", "revoked_sessions": 3, "revoked_devices": 2 }));
        assert_eq!(row.ip, None);
        assert!(!row.details.contains(&temporary));
    }
}

db_test! {
    async fn the_user_is_found_by_username_without_case_and_an_unknown_name_fails(pool: PgPool) {
        let server = Server::new(pool);
        let alice = server.user("alice@example.com", "Alice", USER_ROLE_ID, false).await;
        for who in ["alice", "ALICE", " Ａｌｉｃｅ "] {
            let reset = reset_password::reset(server.pool(), &hasher(1), who).await.unwrap();
            assert_eq!(reset.user_id, alice, "{who}");
        }
        for who in ["nobody", "nobody@example.com", "alice@", "Alice@example.org"] {
            let error = reset_password::reset(server.pool(), &hasher(1), who).await.unwrap_err();
            assert!(matches!(error, ResetError::UnknownUser), "{who}: {error}");
            assert!(!error.to_string().contains("alice"), "{error}");
        }
        // Three resets, three audit rows; the unknown names wrote none.
        assert_eq!(server.count("SELECT count(*) FROM audit_log WHERE action = 'user.password_reset'").await, 3);
    }
}

db_test! {
    async fn a_disabled_user_gets_a_password_but_stays_disabled(pool: PgPool) {
        let server = Server::new(pool);
        let id = server.user("carol@example.com", "carol", USER_ROLE_ID, false).await;
        sqlx::query("UPDATE users SET is_active = false WHERE id = $1").bind(id).execute(server.pool()).await.unwrap();
        let reset = reset_password::reset(server.pool(), &hasher(1), "carol").await.unwrap();
        assert!(reset.disabled);
        assert!(reset_password::report(&reset).contains("this account is disabled"));
        let active: bool = sqlx::query_scalar("SELECT is_active FROM users WHERE id = $1").bind(id).fetch_one(server.pool()).await.unwrap();
        assert!(!active);
        server.post("/api/v1/auth/login", json!({ "email": "carol@example.com", "password": reset.temporary_password.expose() }))
            .send().await
            .assert_error(StatusCode::UNAUTHORIZED, "auth.invalid_credentials");
    }
}

db_test! {
    migrations = false;
    /// It never migrates: an empty database, a pending migration, a failed one, a changed one and one from a newer
    /// binary are all refused, and nothing changes.
    async fn a_database_that_is_not_exactly_this_versions_is_refused(pool: PgPool) {
        fn not_ready<T: std::fmt::Debug>(result: Result<T, ResetError>) -> String {
            match result {
                Err(ResetError::NotReady(text)) => text,
                other => panic!("expected NotReady, got {other:?}"),
            }
        }
        let text = not_ready(reset_password::reset(&pool, &hasher(1), "admin").await);
        assert!(text.contains("start the server once first"), "{text}");
        let tables: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_tables WHERE schemaname = 'public'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(tables, 0, "the command created tables");

        MIGRATOR.run(&pool).await.unwrap();
        let user = sqlx::query_scalar::<_, uuid::Uuid>(
            "INSERT INTO users (id, email, username, password_hash, created_at)
             VALUES (gen_random_uuid(), 'admin@example.com', 'admin', 'x', now()) RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let latest: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations").fetch_one(&pool).await.unwrap();

        // Only the first migration "ran": the rest are pending.
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("DELETE FROM _sqlx_migrations WHERE version = $1").bind(latest).execute(&mut *tx).await.unwrap();
        let text = not_ready(reset_password::check_schema(&mut tx).await);
        assert!(text.contains("start the server once first"), "{text}");
        tx.rollback().await.unwrap();

        for (sql, expected) in [
            ("UPDATE _sqlx_migrations SET success = false WHERE version = $1", "failed"),
            ("UPDATE _sqlx_migrations SET checksum = '\\x00'::bytea WHERE version = $1", "differs"),
            (
                "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
                 VALUES ($1 + 1, 'future', true, '\\x00'::bytea, 0)",
                "newer than this binary",
            ),
        ] {
            let mut tx = pool.begin().await.unwrap();
            sqlx::query(sql).bind(latest).execute(&mut *tx).await.unwrap();
            let text = not_ready(reset_password::check_schema(&mut tx).await);
            assert!(text.contains(expected), "{sql}: {text}");
            tx.rollback().await.unwrap();
        }

        // Unchanged: the password and the audit log.
        let hash: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1").bind(user).fetch_one(&pool).await.unwrap();
        assert_eq!(hash, "x");
        let audit: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log").fetch_one(&pool).await.unwrap();
        assert_eq!(audit, 0);
        // And as it should be, it works.
        reset_password::reset(&pool, &hasher(1), "admin").await.unwrap();
    }
}
