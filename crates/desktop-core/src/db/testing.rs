//! Test helpers that write rows directly, for tests that need a game row without a file behind it:
//! the schema tests, which must bypass the service, and the sessions tests. A test of games itself
//! adds them with `core.games().create_from_path`.

use crate::Core;
use crate::ids::GameId;

/// Inserts a game added by the local user.
pub(crate) async fn insert_game(core: &Core, name: &str) -> GameId {
    let id = GameId::generate();
    sqlx::query("INSERT INTO game (id, name, added_by_id, created_at) VALUES (?1, ?2, ?3, 0)")
        .bind(id)
        .bind(name)
        .bind(core.local_user_id())
        .execute(core.pool())
        .await
        .expect("insert game");
    id
}

/// Adds a cloud account with this status and session sync, as a pairing and later changes would
/// leave it. Uses the cloud repository, not the network.
pub(crate) async fn insert_cloud_account(
    core: &Core,
    status: crate::cloud::AccountStatus,
    session_sync: crate::cloud::SessionSync,
) -> crate::ids::CloudAccountId {
    let mut conn = core.pool().acquire().await.expect("acquire");
    let account = crate::cloud::accounts::insert(
        &mut conn,
        core.local_user_id(),
        &crate::cloud::NewCloudAccount {
            server_url: "https://gtt.example".to_owned(),
            remote_user_id: uuid::Uuid::now_v7(),
            remote_device_id: uuid::Uuid::now_v7(),
            display_name: "Player".to_owned(),
            plain_http_acknowledged: false,
        },
        1,
    )
    .await
    .expect("insert account");
    crate::cloud::accounts::set_status(&mut conn, account.id, status, 2)
        .await
        .expect("status");
    crate::cloud::accounts::set_session_sync(&mut conn, account.id, session_sync, 2)
        .await
        .expect("session sync");
    account.id
}

/// Every outbox row as `(kind, entity_id)`, sorted, for comparisons.
pub(crate) async fn outbox_rows(core: &Core) -> Vec<(crate::cloud::OutboxKind, uuid::Uuid)> {
    let mut rows: Vec<(crate::cloud::OutboxKind, uuid::Uuid)> =
        sqlx::query_as("SELECT kind, entity_id FROM sync_outbox")
            .fetch_all(core.pool())
            .await
            .expect("outbox");
    rows.sort_by_key(|(kind, id)| (kind.as_str(), *id));
    rows
}

/// Makes every insert into `sync_outbox` fail, to prove that a change and its outbox row commit
/// together.
pub(crate) async fn break_outbox(core: &Core) {
    sqlx::query(
        "CREATE TRIGGER test_break_outbox BEFORE INSERT ON sync_outbox
         BEGIN SELECT RAISE(ABORT, 'outbox broken by the test'); END",
    )
    .execute(core.pool())
    .await
    .expect("trigger");
}
