//! `GET /api/v1/server-info`.

use super::*;

db_test! {
    async fn server_info_is_public_and_says_setup_is_needed_on_an_empty_server(pool: PgPool) {
        let server = Server::new(pool);
        // No cookie, no CSRF header, no Origin: a plain GET.
        let reply = server.get("/api/v1/server-info").origin(None).without_csrf_header().send().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.json);
        assert_eq!(
            reply.json,
            json!({
                "version": env!("CARGO_PKG_VERSION"),
                "min_desktop_version": "3.0.0",
                "registration_mode": "closed",
                "tls": false,
                "sgdb_proxy": false,
                "setup_required": true,
                "api_version": 1,
            })
        );
    }
}

db_test! {
    async fn server_info_follows_the_users_and_the_registration_mode(pool: PgPool) {
        let server = Server::new(pool);
        server.user("a@example.com", "alice", USER_ROLE_ID, false).await;
        let mut conn = server.pool().acquire().await.unwrap();
        crate::settings::set_registration_mode(&mut conn, protocol::RegistrationMode::Invite)
            .await
            .unwrap();

        let reply = server.get("/api/v1/server-info").send().await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json["setup_required"], false);
        assert_eq!(reply.json["registration_mode"], "invite");

        // An unknown stored value reads as closed.
        sqlx::query("UPDATE server_settings SET value = '\"later\"' WHERE key = 'registration_mode'")
            .execute(server.pool())
            .await
            .unwrap();
        let reply = server.get("/api/v1/server-info").send().await;
        assert_eq!(reply.json["registration_mode"], "closed");
    }
}
