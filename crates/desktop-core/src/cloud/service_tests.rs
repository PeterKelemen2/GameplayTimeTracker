//! The [`Cloud`] service against the fake server and the fake browser of [`super::fake_server`].

use std::sync::atomic::Ordering;
use std::time::Duration;

use uuid::Uuid;

use super::fake_server::{Browser, FakeServer, FakeUi, InfoReply, RefreshMode, user};
use super::http::ClientLimits;
use super::loopback::LoopbackLimits;
use super::service::Timing;
use super::{AccountStatus, Cloud, CloudAccount, ConnectOutcome, OutboxKind, accounts, mapping};
use crate::Core;
use crate::db::testing::{insert_game, outbox_rows};
use crate::events::CoreEvent;
use crate::ids::{CloudAccountId, GameId};
use crate::secrets::{SecretName, Storage};

fn timing() -> Timing {
    Timing {
        client: ClientLimits {
            timeout: Duration::from_secs(3),
            max_body: 64 * 1024,
        },
        loopback: LoopbackLimits {
            lifetime: Duration::from_secs(15),
            read_timeout: Duration::from_secs(2),
            ..LoopbackLimits::default()
        },
        refresh_window: Duration::from_secs(10),
        refresh_retry_delay: Duration::from_millis(50),
        access_margin: Duration::from_secs(60),
        pending_lifetime: Duration::from_secs(600),
        sync: super::sync::SyncTiming::default(),
    }
}

async fn setup_with(timing: Timing) -> (Core, Cloud, FakeServer) {
    let core = Core::open_temporary().await.expect("core");
    let cloud = Cloud::new(
        core.pool().clone(),
        core.local_user_id(),
        core.events().clone(),
        core.secrets().clone(),
        timing,
    );
    (core, cloud, FakeServer::start().await)
}

async fn setup() -> (Core, Cloud, FakeServer) {
    setup_with(timing()).await
}

async fn account(core: &Core) -> Option<CloudAccount> {
    let mut conn = core.pool().acquire().await.expect("acquire");
    accounts::current(&mut conn).await.expect("current")
}

async fn stored_token(core: &Core, id: CloudAccountId) -> Option<String> {
    core.secrets()
        .get(SecretName::CloudRefresh(id))
        .await
        .expect("secret")
        .map(|key| key.expose().to_owned())
}

async fn connect(cloud: &Cloud, server: &FakeServer) -> ConnectOutcome {
    let ui = FakeUi::new(server, true, Browser::Approve);
    cloud
        .connect_begin(&server.url, "Gaming PC", &ui)
        .await
        .expect("connect")
}

async fn set_status(core: &Core, id: CloudAccountId, status: AccountStatus) {
    let mut conn = core.pool().acquire().await.expect("acquire");
    accounts::set_status(&mut conn, id, status, 5)
        .await
        .expect("status");
}

async fn map(core: &Core, account: CloudAccountId, game: GameId) {
    let mut conn = core.pool().acquire().await.expect("acquire");
    mapping::set(&mut conn, account, game, Uuid::now_v7(), 1)
        .await
        .expect("map");
}

async fn mapping_count(core: &Core) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM game_cloud_mapping")
        .fetch_one(core.pool())
        .await
        .expect("count")
}

fn resolve(game: GameId) -> (OutboxKind, Uuid) {
    (OutboxKind::GameResolve, game.as_uuid())
}

fn sorted(mut rows: Vec<(OutboxKind, Uuid)>) -> Vec<(OutboxKind, Uuid)> {
    rows.sort_by_key(|(kind, id)| (kind.as_str(), *id));
    rows
}

fn last_token_request(server: &FakeServer) -> serde_json::Value {
    server.with(|s| s.token_requests.last().cloned().expect("a token request"))
}

#[tokio::test]
async fn the_full_pairing_flow() {
    let (core, cloud, server) = setup().await;
    let a = insert_game(&core, "A").await;
    let b = insert_game(&core, "B").await;
    let gone = insert_game(&core, "Gone").await;
    core.games().delete(gone).await.expect("delete");
    let mut events = core.events().subscribe();

    let ui = FakeUi::new(&server, true, Browser::Approve);
    let typed = format!("  {}/  ", server.url.to_uppercase().replace("HTTP", "http"));
    let outcome = cloud
        .connect_begin(&typed, " Gaming PC ", &ui)
        .await
        .expect("connect");
    assert_eq!(outcome, ConnectOutcome::Connected);

    // The dialog named the origin, with the plain-HTTP warning, and the slot was freed once.
    let asked = ui.asked();
    assert_eq!(asked.len(), 1);
    assert!(
        asked[0]
            .message
            .contains(&format!("Server: {}\n", server.url))
    );
    assert!(asked[0].message.contains("plain HTTP"));
    assert!(asked[0].message.contains("Device name: Gaming PC"));
    assert_eq!(ui.done.load(Ordering::SeqCst), 1);

    // The browser got the authorize address that Rust built.
    let opened = ui.opened();
    assert_eq!(opened.len(), 1);
    let authorize = url::Url::parse(&opened[0]).expect("url");
    assert!(opened[0].starts_with(&format!("{}/oauth/authorize?", server.url)));
    let query: std::collections::HashMap<String, String> =
        authorize.query_pairs().into_owned().collect();
    assert_eq!(query["device_name"], "Gaming PC");
    assert!(query["redirect_uri"].starts_with("http://127.0.0.1:"));

    // The exchange: PKCE (the fake checks it), the platform and the version, no earlier device.
    let request = last_token_request(&server);
    assert_eq!(request["grant_type"], "authorization_code");
    assert_eq!(request["client_id"], "gtt-desktop");
    assert_eq!(request["client_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(request["redirect_uri"], query["redirect_uri"].as_str());
    assert!(request.get("previous_device_id").is_none());
    if cfg!(target_os = "linux") {
        assert_eq!(request["platform"], "linux");
    }

    let row = account(&core).await.expect("account");
    let (device, user, refresh, access) = server.with(|s| {
        (
            s.device.expect("device"),
            s.user.clone(),
            s.current_refresh().expect("refresh"),
            s.current_access().expect("access"),
        )
    });
    assert_eq!(row.status, AccountStatus::Active);
    assert_eq!(row.server_url, server.url);
    assert_eq!(row.remote_device_id, device);
    assert_eq!(row.remote_user_id, user.id);
    assert_eq!(row.display_name, "ada Lovelace");
    assert!(row.plain_http_acknowledged);
    assert_eq!(
        stored_token(&core, row.id).await.as_deref(),
        Some(&*refresh)
    );

    // The access token is in memory: no refresh is needed to use it.
    let (_, token) = cloud.access_token().await.expect("access");
    assert_eq!(token.expose(), access);
    assert_eq!(server.with(|s| s.refresh_calls), 0);

    // The first connect resolves every game that is not deleted.
    assert_eq!(
        outbox_rows(&core).await,
        sorted(vec![resolve(a), resolve(b)])
    );

    let status = cloud.status().await.expect("status").expect("an account");
    assert_eq!(status.status, AccountStatus::Active);
    assert_eq!(status.server_url, server.url);
    assert!(status.plain_http);
    assert_eq!(status.token_storage, Some(Storage::Keyring));
    assert_eq!(status.pending_changes, 2);

    let event = events.recv().await.expect("event");
    assert!(
        matches!(&event, CoreEvent::CloudSyncChanged(e) if e.status == Some(AccountStatus::Active) && e.pending == 2),
        "{event:?}"
    );
}

#[tokio::test]
async fn a_declined_dialog_opens_nothing() {
    let (core, cloud, server) = setup().await;
    let ui = FakeUi::new(&server, false, Browser::Approve);
    let outcome = cloud
        .connect_begin(&server.url, "PC", &ui)
        .await
        .expect("begin");
    assert_eq!(outcome, ConnectOutcome::Declined);
    assert!(ui.opened().is_empty());
    assert_eq!(ui.done.load(Ordering::SeqCst), 1);
    assert!(account(&core).await.is_none());
}

#[tokio::test]
async fn deny_in_the_browser_cancels() {
    let (core, cloud, server) = setup().await;
    let ui = FakeUi::new(&server, true, Browser::Deny);
    let outcome = cloud
        .connect_begin(&server.url, "PC", &ui)
        .await
        .expect("begin");
    assert_eq!(outcome, ConnectOutcome::Cancelled);
    assert!(account(&core).await.is_none());
    assert!(server.with(|s| s.token_requests.is_empty()));
}

#[tokio::test]
async fn a_rate_limited_or_failed_open_ends_the_pairing() {
    let (_core, cloud, server) = setup().await;
    let ui = FakeUi::new(&server, true, Browser::RateLimited);
    assert_eq!(
        cloud
            .connect_begin(&server.url, "PC", &ui)
            .await
            .expect("begin"),
        ConnectOutcome::Declined
    );
    let ui = FakeUi::new(&server, true, Browser::Fail);
    assert_eq!(
        cloud
            .connect_begin(&server.url, "PC", &ui)
            .await
            .expect_err("failed")
            .code(),
        "cloud.open_failed"
    );
}

#[tokio::test]
async fn nobody_in_the_browser_times_out() {
    let mut fast = timing();
    fast.loopback.lifetime = Duration::from_millis(300);
    let (core, cloud, server) = setup_with(fast).await;
    let ui = FakeUi::new(&server, true, Browser::Ignore);
    let error = cloud
        .connect_begin(&server.url, "PC", &ui)
        .await
        .expect_err("timeout");
    assert_eq!(error.code(), "cloud.pairing_timeout");
    assert!(account(&core).await.is_none());
}

#[tokio::test]
async fn a_new_pairing_cancels_the_one_that_waits() {
    let (_core, cloud, server) = setup().await;
    let waiting = {
        let cloud = cloud.clone();
        let server = server.clone();
        tokio::spawn(async move {
            let ui = FakeUi::new(&server, true, Browser::Ignore);
            cloud.connect_begin(&server.url, "PC", &ui).await
        })
    };
    // Let the first one get past its dialog.
    while !cloud.has_waiting_pairing() {
        assert!(!waiting.is_finished());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(connect(&cloud, &server).await, ConnectOutcome::Connected);
    assert_eq!(
        waiting.await.expect("join").expect("first"),
        ConnectOutcome::Cancelled
    );
}

#[tokio::test]
async fn the_server_info_checks_stop_before_the_dialog() {
    let (core, cloud, server) = setup().await;
    type Change = Box<dyn Fn(&mut super::fake_server::FakeState)>;
    let cases: Vec<(Change, &str)> = vec![
        (Box::new(|s| s.info.api_version = 0), "cloud.server_too_old"),
        (Box::new(|s| s.info.api_version = 2), "cloud.server_too_new"),
        (
            Box::new(|s| s.info.min_desktop_version = "99.0.0".to_owned()),
            "cloud.desktop_too_old",
        ),
        (
            Box::new(|s| s.info.setup_required = true),
            "cloud.server_not_set_up",
        ),
        (
            Box::new(|s| s.info_reply = Some(InfoReply::Huge)),
            "cloud.bad_response",
        ),
        (
            Box::new(|s| s.info_reply = Some(InfoReply::Redirect)),
            "cloud.bad_response",
        ),
        (
            Box::new(|s| s.info_reply = Some(InfoReply::NotJson)),
            "cloud.bad_response",
        ),
    ];
    for (change, code) in cases {
        server.with(|s| {
            s.info = super::fake_server::server_info();
            s.info_reply = None;
            change(s);
        });
        let ui = FakeUi::new(&server, true, Browser::Approve);
        let error = cloud
            .connect_begin(&server.url, "PC", &ui)
            .await
            .expect_err(code);
        assert_eq!(error.code(), code);
        assert!(ui.asked().is_empty(), "{code}: no dialog");
        assert!(ui.opened().is_empty());
        assert_eq!(
            ui.done.load(Ordering::SeqCst),
            1,
            "{code}: the slot is freed"
        );
    }
    assert!(account(&core).await.is_none());

    // No server at all.
    let ui = FakeUi::new(&server, true, Browser::Approve);
    let error = cloud
        .connect_begin("http://127.0.0.1:1", "PC", &ui)
        .await
        .expect_err("unreachable");
    assert_eq!(error.code(), "cloud.unreachable");
    // A bad address or name fails before any request.
    let error = cloud
        .connect_begin("ftp://x", "PC", &ui)
        .await
        .expect_err("url");
    assert_eq!(error.code(), "cloud.url_invalid");
    let error = cloud
        .connect_begin(&server.url, "a\nb", &ui)
        .await
        .expect_err("name");
    assert_eq!(error.code(), "validation.invalid");
}

#[tokio::test]
async fn pairing_again_sends_the_previous_device_and_keeps_the_mappings() {
    let (core, cloud, server) = setup().await;
    let mapped = insert_game(&core, "Mapped").await;
    connect(&cloud, &server).await;
    let first = account(&core).await.expect("account");
    map(&core, first.id, mapped).await;
    sqlx::query("DELETE FROM sync_outbox")
        .execute(core.pool())
        .await
        .expect("clear");
    // A game added while the account needed a new pairing.
    set_status(&core, first.id, AccountStatus::Disconnected).await;
    let later = insert_game(&core, "Later").await;

    // After `needs_reauth`, the same address skips the dialog.
    set_status(&core, first.id, AccountStatus::NeedsReauth).await;
    let ui = FakeUi::new(&server, false, Browser::Approve);
    let outcome = cloud
        .connect_begin(&server.url, "PC", &ui)
        .await
        .expect("re-pair");
    assert_eq!(outcome, ConnectOutcome::Connected);
    assert!(ui.asked().is_empty(), "no dialog for the same origin");
    assert_eq!(ui.done.load(Ordering::SeqCst), 1);

    let request = last_token_request(&server);
    assert_eq!(
        request["previous_device_id"],
        first.remote_device_id.to_string()
    );
    let second = account(&core).await.expect("account");
    assert_eq!(second.id, first.id, "the same row");
    assert_ne!(second.remote_device_id, first.remote_device_id);
    assert_eq!(second.status, AccountStatus::Active);
    assert_eq!(mapping_count(&core).await, 1, "the mappings stay");
    assert_eq!(outbox_rows(&core).await, vec![resolve(later)]);
    let refresh = server.with(|s| s.current_refresh());
    assert_eq!(stored_token(&core, second.id).await, refresh);

    // After a disconnect, the dialog is asked again.
    set_status(&core, first.id, AccountStatus::Disconnected).await;
    let ui = FakeUi::new(&server, true, Browser::Approve);
    cloud
        .connect_begin(&server.url, "PC", &ui)
        .await
        .expect("re-pair");
    assert_eq!(ui.asked().len(), 1);
    assert_eq!(
        last_token_request(&server)["previous_device_id"],
        second.remote_device_id.to_string()
    );
}

#[tokio::test]
async fn a_pairing_for_another_user_asks_first() {
    let (core, cloud, server) = setup().await;
    let game = insert_game(&core, "Game").await;
    connect(&cloud, &server).await;
    let ada = account(&core).await.expect("account");
    map(&core, ada.id, game).await;
    let ada_token = stored_token(&core, ada.id).await;
    set_status(&core, ada.id, AccountStatus::NeedsReauth).await;

    let bob = user("bob");
    server.with(|s| s.user = bob.clone());
    let ui = FakeUi::new(&server, true, Browser::Approve);
    let outcome = cloud
        .connect_begin(&server.url, "PC", &ui)
        .await
        .expect("pair");
    assert_eq!(
        outcome,
        ConnectOutcome::OtherUser {
            pending_changes: 1,
            username: "bob".to_owned(),
            display_name: Some("bob Lovelace".to_owned()),
        }
    );
    // Nothing changed yet.
    assert_eq!(
        account(&core).await.expect("account").remote_user_id,
        ada.remote_user_id
    );
    assert_eq!(stored_token(&core, ada.id).await, ada_token);

    // No: no dialog, the new device is revoked, and nothing changes.
    let dialog = FakeUi::new(&server, true, Browser::Ignore);
    assert_eq!(
        cloud.connect_replace(false, &dialog).await.expect("no"),
        ConnectOutcome::Declined
    );
    assert!(dialog.asked().is_empty());
    assert_eq!(server.with(|s| s.deletes), 1);
    assert_eq!(account(&core).await.expect("account").id, ada.id);
    assert_eq!(
        cloud
            .connect_replace(true, &dialog)
            .await
            .expect_err("nothing waits")
            .code(),
        "cloud.no_pending_pairing"
    );

    // Yes, but the native dialog is declined: the same as no.
    cloud
        .connect_begin(&server.url, "PC", &ui)
        .await
        .expect("pair again");
    let declined = FakeUi::new(&server, false, Browser::Ignore);
    assert_eq!(
        cloud
            .connect_replace(true, &declined)
            .await
            .expect("declined"),
        ConnectOutcome::Declined
    );
    let asked = declined.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].approve, "Replace account");
    assert!(asked[0].message.contains("Waiting changes: 1 change\n"));
    assert!(
        asked[0]
            .message
            .contains(&format!("Old server: {}", server.url))
    );
    assert!(asked[0].message.contains("New account: bob Lovelace (bob)"));
    assert_eq!(server.with(|s| s.deletes), 2, "the new device was revoked");
    assert_eq!(account(&core).await.expect("account").id, ada.id);
    assert_eq!(mapping_count(&core).await, 1);
    assert_eq!(stored_token(&core, ada.id).await, ada_token);

    // Yes, and approved: the old row goes with its mappings and outbox, and the new one is
    // stored.
    cloud
        .connect_begin(&server.url, "PC", &ui)
        .await
        .expect("pair again");
    assert_eq!(
        cloud.connect_replace(true, &dialog).await.expect("yes"),
        ConnectOutcome::Connected
    );
    assert_eq!(dialog.asked().len(), 1);
    let row = account(&core).await.expect("account");
    assert_ne!(row.id, ada.id);
    assert_eq!(row.remote_user_id, bob.id);
    assert_eq!(row.display_name, "bob Lovelace");
    assert_eq!(mapping_count(&core).await, 0);
    assert_eq!(
        stored_token(&core, ada.id).await,
        None,
        "the old token is gone"
    );
    assert_eq!(
        stored_token(&core, row.id).await,
        server.with(|s| s.current_refresh())
    );
    assert_eq!(outbox_rows(&core).await, vec![resolve(game)]);
}

#[tokio::test]
async fn another_server_or_a_downgrade_is_refused() {
    let (core, cloud, server) = setup().await;
    let port = server.url.rsplit(':').next().expect("port").to_owned();
    // An account paired over https with the fake server's host.
    let mut conn = core.pool().acquire().await.expect("acquire");
    accounts::insert(
        &mut conn,
        core.local_user_id(),
        &super::NewCloudAccount {
            server_url: format!("https://127.0.0.1:{port}"),
            remote_user_id: Uuid::now_v7(),
            remote_device_id: Uuid::now_v7(),
            display_name: "Ada".to_owned(),
            plain_http_acknowledged: false,
        },
        1,
    )
    .await
    .expect("insert");
    drop(conn);

    let ui = FakeUi::new(&server, true, Browser::Approve);
    let error = cloud
        .connect_begin(&server.url, "PC", &ui)
        .await
        .expect_err("downgrade");
    assert_eq!(error.code(), "cloud.scheme_downgrade");
    let error = cloud
        .connect_begin("http://127.0.0.1", "PC", &ui)
        .await
        .expect_err("downgrade, other port");
    assert_eq!(error.code(), "cloud.scheme_downgrade");
    let error = cloud
        .connect_begin("https://other.example", "PC", &ui)
        .await
        .expect_err("another server");
    assert_eq!(error.code(), "cloud.account_exists");
    assert!(ui.asked().is_empty());
    assert!(server.with(|s| s.token_requests.is_empty()));
}

/// The paths that `server` saw with an `Authorization` header.
fn authorized_requests(server: &FakeServer) -> Vec<String> {
    server.with(|s| {
        s.seen
            .iter()
            .filter(|(_, authorization)| authorization.is_some())
            .map(|(path, _)| path.clone())
            .collect()
    })
}

#[tokio::test]
async fn change_address_needs_https_and_an_account() {
    let (core, cloud, server) = setup().await;
    let ui = FakeUi::new(&server, true, Browser::Approve);
    assert_eq!(
        cloud
            .change_url("https://gtt.example", &ui)
            .await
            .expect_err("no account")
            .code(),
        "cloud.no_account"
    );
    connect(&cloud, &server).await;
    for (typed, code) in [
        ("http://gtt.example", "cloud.https_required"),
        ("https://gtt.example/sub", "cloud.url_invalid"),
    ] {
        assert_eq!(
            cloud.change_url(typed, &ui).await.expect_err(typed).code(),
            code
        );
    }
    // The stored address: nothing to do.
    let same = super::url::normalize(&server.url).expect("url");
    assert_eq!(
        cloud.change_url_checked(same, &ui).await.expect("same"),
        ConnectOutcome::Declined
    );
    assert!(ui.asked().is_empty());
    assert!(ui.opened().is_empty());
    assert_eq!(
        ui.done.load(Ordering::SeqCst),
        4,
        "the slot is freed each time"
    );
    assert!(account(&core).await.is_some());
}

#[tokio::test]
async fn change_address_never_sends_a_token_to_the_new_address() {
    let (core, cloud, server) = setup().await;
    connect(&cloud, &server).await;
    let before = account(&core).await.expect("account");
    let old_tokens = server.with(|s| s.issued.clone());
    // Any address: a separate server with its own state, as an attacker's would be. It names
    // the same user, as the same server at a new address would.
    let new = FakeServer::start().await;
    let ada = server.with(|s| s.user.clone());
    new.with(|s| s.user = ada);
    let new_url = super::url::normalize(&new.url).expect("url");

    // Declined: the new address saw only `server-info`, and nothing changed.
    let declined = FakeUi::new(&new, false, Browser::Approve);
    assert_eq!(
        cloud
            .change_url_checked(new_url.clone(), &declined)
            .await
            .expect("declined"),
        ConnectOutcome::Declined
    );
    let asked = declined.asked();
    assert_eq!(asked.len(), 1);
    assert!(
        asked[0]
            .message
            .contains(&format!("Old server: {}\n", server.url))
    );
    assert!(
        asked[0]
            .message
            .contains(&format!("New server: {}\n", new.url))
    );
    assert!(asked[0].message.contains("sign-in page"));
    assert!(declined.opened().is_empty());
    assert_eq!(declined.done.load(Ordering::SeqCst), 1);
    assert_eq!(
        new.with(|s| s.seen.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>()),
        vec!["/api/v1/server-info".to_owned()]
    );
    assert_eq!(account(&core).await.expect("account"), before);

    // Approved: a new pairing at the new address.
    let ui = FakeUi::new(&new, true, Browser::Approve);
    assert_eq!(
        cloud.change_url_checked(new_url, &ui).await.expect("moved"),
        ConnectOutcome::Connected
    );
    let opened = ui.opened();
    assert_eq!(opened.len(), 1);
    assert!(opened[0].starts_with(&format!("{}/oauth/authorize?", new.url)));
    assert!(
        authorized_requests(&new).is_empty(),
        "no Authorization header"
    );
    let sent = new.with(|s| format!("{:?} {:?}", s.seen, s.token_requests));
    for token in &old_tokens {
        assert!(
            !sent.contains(token.as_str()),
            "a token of the old pairing reached it"
        );
    }
    let request = new.with(|s| s.token_requests.clone());
    assert_eq!(request.len(), 1);
    assert_eq!(request[0]["grant_type"], "authorization_code");
    assert_eq!(
        request[0]["previous_device_id"],
        before.remote_device_id.to_string()
    );

    // Only now the address and the token changed; the row and its mappings stay.
    let after = account(&core).await.expect("account");
    assert_eq!(after.id, before.id);
    assert_eq!(after.server_url, new.url);
    assert_eq!(after.status, AccountStatus::Active);
    assert_ne!(after.remote_device_id, before.remote_device_id);
    assert_eq!(
        stored_token(&core, after.id).await,
        new.with(|s| s.current_refresh())
    );
    // The old address never heard of the change.
    assert_eq!(server.with(|s| s.token_requests.len()), 1);
    // The new access token is used with the new address only.
    let (address, _) = cloud.access_token().await.expect("token");
    assert_eq!(address.as_str(), new.url);
}

#[tokio::test]
async fn change_address_for_another_user_asks_as_a_connect_does() {
    let (core, cloud, server) = setup().await;
    let game = insert_game(&core, "Game").await;
    connect(&cloud, &server).await;
    let ada = account(&core).await.expect("account");
    map(&core, ada.id, game).await;
    let new = FakeServer::start().await;
    new.with(|s| s.user = user("bob"));

    let ui = FakeUi::new(&new, true, Browser::Approve);
    let outcome = cloud
        .change_url_checked(super::url::normalize(&new.url).expect("url"), &ui)
        .await
        .expect("pair");
    assert!(
        matches!(outcome, ConnectOutcome::OtherUser { .. }),
        "{outcome:?}"
    );
    let unchanged = account(&core).await.expect("account");
    assert_eq!(unchanged.server_url, server.url, "nothing changed yet");
    assert_eq!(unchanged.id, ada.id);

    assert_eq!(
        cloud.connect_replace(true, &ui).await.expect("replace"),
        ConnectOutcome::Connected
    );
    let row = account(&core).await.expect("account");
    assert_ne!(row.id, ada.id);
    assert_eq!(row.server_url, new.url);
    assert_eq!(mapping_count(&core).await, 0);
    assert!(
        authorized_requests(&new)
            .iter()
            .all(|path| path != "/api/v1/devices/me")
    );
}

#[tokio::test]
async fn cancel_ends_a_pairing_that_waits_for_the_browser() {
    let (core, cloud, server) = setup().await;
    // Nothing waits: nothing happens.
    cloud.connect_cancel();
    let waiting = {
        let cloud = cloud.clone();
        let server = server.clone();
        tokio::spawn(async move {
            let ui = FakeUi::new(&server, true, Browser::Ignore);
            cloud.connect_begin(&server.url, "PC", &ui).await
        })
    };
    while !cloud.has_waiting_pairing() {
        assert!(!waiting.is_finished());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    cloud.connect_cancel();
    assert_eq!(
        waiting.await.expect("join").expect("begin"),
        ConnectOutcome::Cancelled
    );
    assert!(!cloud.has_waiting_pairing());
    assert!(account(&core).await.is_none());
    assert!(server.with(|s| s.token_requests.is_empty()));
}

#[tokio::test]
async fn game_mapping_returns_the_mapped_user_game() {
    let (core, cloud, server) = setup().await;
    let game = insert_game(&core, "Game").await;
    assert_eq!(cloud.game_mapping(game).await.expect("none"), None);
    connect(&cloud, &server).await;
    assert_eq!(cloud.game_mapping(game).await.expect("unmapped"), None);
    let row = account(&core).await.expect("account");
    let user_game = Uuid::now_v7();
    {
        let mut conn = core.pool().acquire().await.expect("acquire");
        mapping::set(&mut conn, row.id, game, user_game, 1)
            .await
            .expect("map");
    }
    assert_eq!(
        cloud.game_mapping(game).await.expect("mapped"),
        Some(super::GameCloudMapping {
            user_game_id: user_game
        })
    );
}

#[tokio::test]
async fn disconnect_keeps_mappings_and_outbox() {
    let (core, cloud, server) = setup().await;
    let game = insert_game(&core, "Game").await;
    connect(&cloud, &server).await;
    let row = account(&core).await.expect("account");
    map(&core, row.id, game).await;
    let outbox_before = outbox_rows(&core).await;
    assert!(!outbox_before.is_empty());

    cloud.disconnect().await.expect("disconnect");
    assert_eq!(server.with(|s| s.deletes), 1, "the device was revoked");
    let after = account(&core).await.expect("account stays");
    assert_eq!(after.status, AccountStatus::Disconnected);
    assert_eq!(stored_token(&core, row.id).await, None);
    assert_eq!(mapping_count(&core).await, 1);
    assert_eq!(outbox_rows(&core).await, outbox_before);
    assert_eq!(
        cloud.access_token().await.expect_err("no token").code(),
        "cloud.not_connected"
    );
    let status = cloud.status().await.expect("status").expect("account");
    assert_eq!(status.token_storage, None);

    // A server that does not answer does not stop a disconnect.
    let (core, cloud, server) = setup().await;
    connect(&cloud, &server).await;
    drop(server);
    tokio::time::sleep(Duration::from_millis(50)).await;
    cloud.disconnect().await.expect("disconnect offline");
    assert_eq!(
        account(&core).await.expect("account").status,
        AccountStatus::Disconnected
    );
}

#[tokio::test]
async fn forget_needs_a_disconnected_account_and_deletes_it() {
    let (core, cloud, server) = setup().await;
    let game = insert_game(&core, "Game").await;
    let yes = FakeUi::new(&server, true, Browser::Ignore);
    assert_eq!(
        cloud.forget(&yes).await.expect_err("none").code(),
        "cloud.no_account"
    );
    connect(&cloud, &server).await;
    let row = account(&core).await.expect("account");
    map(&core, row.id, game).await;
    assert_eq!(
        cloud.forget(&yes).await.expect_err("active").code(),
        "cloud.account_active"
    );
    assert!(yes.asked().is_empty(), "no dialog before the checks pass");
    cloud.disconnect().await.expect("disconnect");
    let waiting = outbox_rows(&core).await.len();
    assert!(waiting > 0);

    // A declined dialog changes nothing.
    let no = FakeUi::new(&server, false, Browser::Ignore);
    assert_eq!(
        cloud.forget(&no).await.expect("declined"),
        super::ForgetOutcome::Declined
    );
    let asked = no.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].approve, "Forget server");
    assert!(
        asked[0]
            .message
            .contains(&format!("Server: {}", server.url))
    );
    assert!(
        asked[0]
            .message
            .contains(&format!("Waiting changes: {waiting} change"))
    );
    assert!(account(&core).await.is_some());
    assert_eq!(mapping_count(&core).await, 1);
    assert_eq!(outbox_rows(&core).await.len(), waiting);

    assert_eq!(
        cloud.forget(&yes).await.expect("forget"),
        super::ForgetOutcome::Forgotten
    );
    assert!(account(&core).await.is_none());
    assert_eq!(mapping_count(&core).await, 0);
    assert!(outbox_rows(&core).await.is_empty());
    assert_eq!(stored_token(&core, row.id).await, None);
    assert_eq!(cloud.status().await.expect("status"), None);

    // `needs_reauth` can be forgotten too, and its token goes.
    connect(&cloud, &server).await;
    let row = account(&core).await.expect("account");
    set_status(&core, row.id, AccountStatus::NeedsReauth).await;
    cloud.forget(&yes).await.expect("forget");
    assert_eq!(stored_token(&core, row.id).await, None);
}

#[tokio::test]
async fn a_lost_refresh_answer_is_retried_with_the_same_token() {
    let mut fast = timing();
    fast.client.timeout = Duration::from_millis(300);
    let (core, cloud, server) = setup_with(fast).await;
    connect(&cloud, &server).await;
    let row = account(&core).await.expect("account");
    let old = stored_token(&core, row.id).await.expect("token");
    server.with(|s| s.refresh_mode = RefreshMode::StallFirst(Duration::from_secs(1)));

    cloud.refresh().await.expect("refresh");
    let (calls, presented, refresh, access) = server.with(|s| {
        let presented: Vec<String> = s
            .token_requests
            .iter()
            .filter(|r| r["grant_type"] == "refresh_token")
            .map(|r| r["refresh_token"].as_str().expect("token").to_owned())
            .collect();
        (
            s.refresh_calls,
            presented,
            s.current_refresh().expect("refresh"),
            s.current_access().expect("access"),
        )
    });
    assert_eq!(calls, 2);
    assert_eq!(presented, vec![old.clone(), old], "the same token twice");
    assert_eq!(
        stored_token(&core, row.id).await.as_deref(),
        Some(&*refresh)
    );
    let (_, token) = cloud.access_token().await.expect("access");
    assert_eq!(token.expose(), access);
    assert_eq!(
        account(&core).await.expect("account").status,
        AccountStatus::Active
    );
}

#[tokio::test]
async fn network_errors_stop_after_the_retry_window() {
    let mut fast = timing();
    fast.client.timeout = Duration::from_millis(200);
    fast.refresh_window = Duration::from_millis(600);
    let (core, cloud, server) = setup_with(fast).await;
    connect(&cloud, &server).await;
    let row = account(&core).await.expect("account");
    let token = stored_token(&core, row.id).await;
    server.with(|s| s.refresh_mode = RefreshMode::Slow(Duration::from_secs(5)));
    let error = cloud.refresh().await.expect_err("no answer");
    assert_eq!(error.code(), "cloud.unreachable");
    assert!(server.with(|s| s.refresh_calls) >= 2);
    // Nothing was lost: the account and its token stay.
    assert_eq!(stored_token(&core, row.id).await, token);
    assert_eq!(
        account(&core).await.expect("account").status,
        AccountStatus::Active
    );
}

#[tokio::test]
async fn a_refused_refresh_needs_a_new_pairing() {
    let (core, cloud, server) = setup().await;
    connect(&cloud, &server).await;
    let row = account(&core).await.expect("account");
    let mut events = core.events().subscribe();
    server.with(|s| s.refresh_mode = RefreshMode::Reject);

    let error = cloud.refresh().await.expect_err("refused");
    assert_eq!(error.code(), "cloud.needs_reauth");
    assert_eq!(
        account(&core).await.expect("account").status,
        AccountStatus::NeedsReauth
    );
    assert_eq!(stored_token(&core, row.id).await, None);
    assert!(matches!(
        events.recv().await.expect("event"),
        CoreEvent::CloudSyncChanged(e) if e.status == Some(AccountStatus::NeedsReauth)
    ));
    // No token in memory either, and no second request.
    assert_eq!(
        cloud.access_token().await.expect_err("none").code(),
        "cloud.needs_reauth"
    );
    assert_eq!(server.with(|s| s.refresh_calls), 1);
}

#[tokio::test]
async fn a_missing_stored_token_needs_a_new_pairing() {
    let (core, cloud, server) = setup().await;
    connect(&cloud, &server).await;
    let row = account(&core).await.expect("account");
    core.secrets()
        .clear(SecretName::CloudRefresh(row.id))
        .await
        .expect("clear");
    assert_eq!(
        cloud.refresh().await.expect_err("missing").code(),
        "cloud.needs_reauth"
    );
    assert_eq!(
        account(&core).await.expect("account").status,
        AccountStatus::NeedsReauth
    );
}

#[tokio::test]
async fn concurrent_refreshes_make_one_request() {
    let (core, cloud, server) = setup().await;
    connect(&cloud, &server).await;
    server.with(|s| s.refresh_mode = RefreshMode::Slow(Duration::from_millis(200)));
    let (a, b, c) = tokio::join!(cloud.refresh(), cloud.refresh(), cloud.refresh());
    a.expect("a");
    b.expect("b");
    c.expect("c");
    assert_eq!(server.with(|s| s.refresh_calls), 1);
    let row = account(&core).await.expect("account");
    assert_eq!(
        stored_token(&core, row.id).await,
        server.with(|s| s.current_refresh())
    );
}

#[tokio::test]
async fn no_token_reaches_an_ipc_type_or_debug_output() {
    let (core, cloud, server) = setup().await;
    let mut events = core.events().subscribe();
    let ui = FakeUi::new(&server, true, Browser::Approve);
    let outcome = cloud
        .connect_begin(&server.url, "PC", &ui)
        .await
        .expect("connect");
    let (access, refresh) = server.with(|s| {
        (
            s.current_access().expect("access"),
            s.current_refresh().expect("refresh"),
        )
    });
    let status = cloud.status().await.expect("status").expect("account");
    let event = events.recv().await.expect("event");
    let texts = [
        serde_json::to_string(&outcome).expect("json"),
        serde_json::to_string(&status).expect("json"),
        serde_json::to_string(&event).expect("json"),
        format!("{outcome:?} {status:?} {event:?} {cloud:?} {core:?}"),
        format!("{:?}", cloud.access_token().await.expect("access")),
    ];
    for text in &texts {
        assert!(!text.contains(&access), "the access token leaked: {text}");
        assert!(!text.contains(&refresh), "the refresh token leaked: {text}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_token_in_the_fallback_file_is_reported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = Core::open_temporary().await.expect("core");
    let secrets = crate::secrets::Secrets::in_memory_with(
        crate::secrets::MemoryMode::Unavailable,
        Some(dir.path().join("secrets.json")),
    );
    let cloud = Cloud::new(
        core.pool().clone(),
        core.local_user_id(),
        core.events().clone(),
        secrets.clone(),
        timing(),
    );
    let server = FakeServer::start().await;
    connect(&cloud, &server).await;
    let status = cloud.status().await.expect("status").expect("account");
    assert_eq!(status.token_storage, Some(Storage::File));
    let row = account(&core).await.expect("account");
    assert_eq!(
        secrets
            .get(SecretName::CloudRefresh(row.id))
            .await
            .expect("get")
            .map(|k| k.expose().to_owned()),
        server.with(|s| s.current_refresh())
    );
    let text = std::fs::read_to_string(dir.path().join("secrets.json")).expect("file");
    assert!(text.contains(&format!("cloud_refresh.{}", row.id)));
}
