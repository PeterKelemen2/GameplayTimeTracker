//! The [`Cloud`] service: connecting, the stored and in-memory tokens, Disconnect, Forget server,
//! Change address and the token refresh ([ADR 0043], [ADR 0044], [ADR 0047]).
//!
//! **Tokens.** The refresh token lives in the [`secrets`](crate::secrets) module as
//! `cloud_refresh.<cloud_account_id>`. The access token lives only in this service's memory. No
//! method returns either: the results are status objects, and every type here that holds a token
//! prints `<redacted>`.
//!
//! **Connecting** ([`Cloud::connect_begin`]): normalize the address, check `server-info`, ask in
//! a native dialog that names the origin (the shell shows it through [`ConnectUi`]), then build
//! the authorize address here, have the shell open it, wait on the loopback listener, and
//! exchange the code. One pairing runs at a time: a new one cancels the one that waits, and
//! [`Cloud::connect_cancel`] cancels it too.
//!
//! **Change address** ([`Cloud::change_url`]) is a new pairing with the new address: no token or
//! secret ever goes to an address other than the stored one. The stored address changes only
//! after the token exchange with the new address succeeds.
//!
//! **Dropping waiting changes** ([`Cloud::forget`], [`Cloud::connect_replace`] with `true`) asks
//! first in a native dialog that names the server and the number of waiting changes.
//!
//! **Refresh** ([`Cloud::refresh`], [ADR 0047] § The worker): one at a time; a caller that waited
//! while another refresh finished uses its result. A network error retries with the same refresh
//! token while under 2 minutes (the server's retry grace returns the same new pair). The new
//! refresh token is stored before the new access token is used. A `401` sets `needs_reauth` and
//! deletes the stored token.
//!
//! [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
//! [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
//! [ADR 0047]: ../../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md

use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use protocol::{SecretToken, TokenRequest, TokenResponse};
use reqwest::Method;
use serde::Serialize;
use sqlx::SqlitePool;
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::accounts::{
    self, AccountStatus, BackfillChoice, CloudAccount, NewCloudAccount, SessionSync,
};
use super::http::{ClientLimits, CloudClient, DESKTOP_VERSION, HttpError, check_server_info};
use super::loopback::{Callback, Loopback, LoopbackError, LoopbackLimits};
use super::mapping;
use super::outbox::{self, Jitter, SystemJitter};
use super::pkce::{PairingSecrets, authorize_url};
use super::sync::{SyncShared, SyncTiming};
use super::url::{ServerUrl, normalize};
use crate::backups::{BackupConfirmRequest, BackupConfirmer};
use crate::db;
use crate::error::{CloudFailure, CoreError, CoreResult};
use crate::events::{CloudSyncChanged, EventBus};
use crate::ids::{CloudAccountId, GameId, LocalUserId};
use crate::launcher::Confirmation;
use crate::model::Timestamp;
use crate::secrets::{SecretKey, SecretName, Secrets, Storage};

/// The time limits of the service. [`Timing::default`] holds the values of the ADRs; tests use
/// short ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Timing {
    pub(crate) client: ClientLimits,
    pub(crate) loopback: LoopbackLimits,
    /// How long a refresh retries the same token after network errors: the server's grace.
    pub(crate) refresh_window: Duration,
    /// The first wait between two refresh attempts; it doubles, up to 15 s.
    pub(crate) refresh_retry_delay: Duration,
    /// An access token that expires within this is refreshed before use.
    pub(crate) access_margin: Duration,
    /// How long a pairing for another user waits for `cloud_connect_replace`.
    pub(crate) pending_lifetime: Duration,
    /// The sync worker's schedule.
    pub(crate) sync: SyncTiming,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            client: ClientLimits::default(),
            loopback: LoopbackLimits::default(),
            refresh_window: Duration::from_secs(u64::from(protocol::REFRESH_GRACE_SECS)),
            refresh_retry_delay: Duration::from_secs(2),
            access_margin: Duration::from_secs(60),
            pending_lifetime: Duration::from_secs(10 * 60),
            sync: SyncTiming::default(),
        }
    }
}

/// The longest wait between two refresh attempts.
const MAX_REFRESH_RETRY_DELAY: Duration = Duration::from_secs(15);

/// What the shell does for [`Cloud::connect_begin`]: the native dialog and the browser.
pub trait ConnectUi: Sync {
    /// Shows the confirmation in a native dialog and waits for the answer without blocking the
    /// async runtime. A dialog that closes without an answer, or cannot open, is
    /// [`Confirmation::Declined`].
    fn confirm(&self, request: &BackupConfirmRequest) -> impl Future<Output = Confirmation> + Send;

    /// Called once the confirmation step is over (asked, skipped, or failed before it): the shell
    /// frees its native-dialog slot here, so that the wait for the browser holds no dialog.
    fn confirmation_done(&self);

    /// Opens the authorize address in the system browser.
    fn open_browser(&self, url: &str) -> impl Future<Output = BrowserOpen> + Send;
}

/// What [`ConnectUi::open_browser`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserOpen {
    Opened,
    /// The rate limit of [ADR 0033] dropped the call: nothing opened.
    ///
    /// [ADR 0033]: ../../../../docs/decisions/0033-external-links-through-fixed-link-ids.md
    RateLimited,
    /// The OS could not open it.
    Failed,
}

/// The result of `cloud_connect_begin` and `cloud_connect_replace` ([desktop.md § IPC surface]).
///
/// [desktop.md § IPC surface]: ../../../../docs/architecture/desktop.md#ipc-surface
#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ConnectOutcome {
    /// Paired: the account is `active`.
    Connected,
    /// The user did not confirm the native dialog (or another dialog was open, or the browser
    /// open was rate limited), or `cloud_connect_replace` was answered with `false` or its
    /// native dialog was not confirmed. Nothing changed.
    Declined,
    /// The user chose Deny in the browser, a newer pairing replaced this one, or the page called
    /// `cloud_connect_cancel`.
    Cancelled,
    /// The new pairing is for another remote user than the stored account. The page answers
    /// with `cloud_connect_replace`; with `true`, a native dialog names the waiting changes that
    /// would be dropped.
    OtherUser {
        pending_changes: u32,
        username: String,
        display_name: Option<String>,
    },
}

/// What `cloud_forget` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ForgetOutcome {
    /// The account is gone, with its mappings and waiting changes.
    Forgotten,
    /// The user did not confirm the native dialog, or another dialog was open. Nothing changed.
    Declined,
}

/// A game's mapping for the account (`cloud_game_mapping`). The desktop stores only the user
/// game's ID; the page gets its name from `cloud_user_games`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, specta::Type)]
pub struct GameCloudMapping {
    pub user_game_id: uuid::Uuid,
}

/// The account as Settings → Cloud shows it. Never a token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
pub struct CloudStatus {
    /// `scheme://host[:port]`.
    pub server_url: String,
    pub display_name: String,
    pub status: AccountStatus,
    pub session_sync: SessionSync,
    /// The address uses plain `http` ([ADR 0003]).
    ///
    /// [ADR 0003]: ../../../../docs/decisions/0003-plain-http-allowed.md
    pub plain_http: bool,
    /// Where the refresh token is: `keyring`, `file` (the UI warns), or `None` when there is none.
    pub token_storage: Option<Storage>,
    /// The outbox rows that wait.
    pub pending_changes: u32,
    pub last_connected_at: Option<Timestamp>,
    pub last_synced_at: Option<Timestamp>,
    /// The answer to the backfill question; `None` until the user answers it (the UI asks after
    /// the first connect).
    pub backfill_choice: Option<BackfillChoice>,
    /// Why the sync worker paused, as an error code (`cloud.server_too_old`, …); `None` while it
    /// runs. Cleared by `cloud_sync_now` and the next start.
    pub paused_reason: Option<String>,
    /// The error of the last sync run, as a code; `None` after a run without one.
    pub last_error: Option<String>,
}

/// The access token in memory.
struct AccessToken {
    account: CloudAccountId,
    token: SecretToken,
    expires_at: Instant,
}

#[derive(Default)]
struct Session {
    access: Option<AccessToken>,
    /// Counts the token pairs this run has received; a waiting refresh compares it.
    generation: u64,
}

/// A pairing for another remote user, waiting for `cloud_connect_replace`.
struct PendingPairing {
    old_account: CloudAccountId,
    /// The stored address of the old account, for the dialog.
    old_server: String,
    server: ServerUrl,
    account: NewCloudAccount,
    tokens: TokenResponse,
    created: Instant,
}

#[derive(Default)]
struct Pairing {
    /// Cancels the pairing that waits for the browser.
    cancel: Option<oneshot::Sender<()>>,
    pending: Option<PendingPairing>,
}

/// The cloud service. Cheap to clone; clones share the tokens and the locks.
#[derive(Clone)]
pub struct Cloud {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Cloud {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cloud")
            .field("timing", &self.inner.timing)
            .finish_non_exhaustive()
    }
}

pub(super) struct Inner {
    pool: SqlitePool,
    local_user_id: LocalUserId,
    events: EventBus,
    secrets: Secrets,
    client: CloudClient,
    timing: Timing,
    session: Mutex<Session>,
    /// One refresh at a time.
    refresh_lock: tokio::sync::Mutex<()>,
    pairing: Mutex<Pairing>,
    /// The jitter of the sync backoff.
    jitter: Arc<dyn Jitter>,
    /// The sync worker's state, its run lock and its task.
    sync: SyncShared,
}

/// What [`Cloud::prepare`] found out before the dialog.
struct Prepared {
    server: ServerUrl,
    device_name: String,
    /// The account of this install, if any; it has the same address.
    existing: Option<CloudAccount>,
    skip_dialog: bool,
}

impl Cloud {
    pub(crate) fn new(
        pool: SqlitePool,
        local_user_id: LocalUserId,
        events: EventBus,
        secrets: Secrets,
        timing: Timing,
    ) -> Self {
        Self::with_jitter(
            pool,
            local_user_id,
            events,
            secrets,
            timing,
            Arc::new(SystemJitter),
        )
    }

    /// [`new`](Self::new) with the jitter of the sync backoff; tests pass a fixed one.
    pub(crate) fn with_jitter(
        pool: SqlitePool,
        local_user_id: LocalUserId,
        events: EventBus,
        secrets: Secrets,
        timing: Timing,
        jitter: Arc<dyn Jitter>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                pool,
                local_user_id,
                events,
                secrets,
                client: CloudClient::new(timing.client),
                timing,
                session: Mutex::default(),
                refresh_lock: tokio::sync::Mutex::new(()),
                pairing: Mutex::default(),
                jitter,
                sync: SyncShared::default(),
            }),
        }
    }

    // What the sync, identify and proxy modules use.

    pub(super) fn from_inner(inner: Arc<Inner>) -> Self {
        Self { inner }
    }

    pub(super) fn downgrade(&self) -> std::sync::Weak<Inner> {
        Arc::downgrade(&self.inner)
    }

    pub(super) fn pool(&self) -> &SqlitePool {
        &self.inner.pool
    }

    pub(super) fn events(&self) -> &EventBus {
        &self.inner.events
    }

    pub(super) fn client(&self) -> &CloudClient {
        &self.inner.client
    }

    pub(super) fn timing(&self) -> &Timing {
        &self.inner.timing
    }

    pub(super) fn jitter(&self) -> &dyn Jitter {
        &*self.inner.jitter
    }

    pub(super) fn sync_shared(&self) -> &SyncShared {
        &self.inner.sync
    }

    /// The account of this install, if any.
    pub(super) async fn current_account(&self) -> CoreResult<Option<CloudAccount>> {
        self.current().await
    }

    fn session(&self) -> std::sync::MutexGuard<'_, Session> {
        self.inner
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn pairing(&self) -> std::sync::MutexGuard<'_, Pairing> {
        self.inner
            .pairing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    async fn current(&self) -> CoreResult<Option<CloudAccount>> {
        let mut conn = self.inner.pool.acquire().await?;
        accounts::current(&mut conn).await
    }

    async fn require_account(&self) -> CoreResult<CloudAccount> {
        self.current()
            .await?
            .ok_or_else(|| CloudFailure::NoAccount.into())
    }

    /// The account (`None` when there is none), with where its token is and the waiting changes.
    ///
    /// # Errors
    ///
    /// `internal.database`. A credential store that cannot be read gives `token_storage: None`.
    pub async fn status(&self) -> CoreResult<Option<CloudStatus>> {
        let Some(account) = self.current().await? else {
            return Ok(None);
        };
        let pending = {
            let mut conn = self.inner.pool.acquire().await?;
            outbox::count_pending(&mut conn, account.id).await?
        };
        let token_storage = match self
            .inner
            .secrets
            .status(SecretName::CloudRefresh(account.id))
            .await
        {
            Ok(status) => status.storage,
            Err(error) => {
                tracing::warn!(code = %error.code(), "cannot read where the cloud token is");
                None
            }
        };
        let (paused_reason, last_error) = self.inner.sync.reasons();
        Ok(Some(CloudStatus {
            backfill_choice: account.backfill_choice,
            paused_reason,
            last_error,
            plain_http: account.server_url.starts_with("http://"),
            server_url: account.server_url,
            display_name: account.display_name,
            status: account.status,
            session_sync: account.session_sync,
            token_storage,
            pending_changes: u32::try_from(pending).unwrap_or(u32::MAX),
            last_connected_at: account.last_connected_at,
            last_synced_at: account.last_synced_at,
        }))
    }

    /// Emits `cloud-sync-changed` with the current state: the account's status, the waiting
    /// changes, the last sync, and the worker's pause reason and last error. A failure to read it
    /// is logged.
    pub(crate) async fn emit_changed(&self) {
        let read = async {
            let mut conn = self.inner.pool.acquire().await?;
            let Some(account) = accounts::current(&mut conn).await? else {
                return Ok::<_, CoreError>(CloudSyncChanged {
                    status: None,
                    pending: 0,
                    last_synced_at: None,
                    paused_reason: None,
                    last_error: None,
                });
            };
            let pending = outbox::count_pending(&mut conn, account.id).await?;
            let (paused_reason, last_error) = self.inner.sync.reasons();
            Ok(CloudSyncChanged {
                status: Some(account.status),
                pending: u32::try_from(pending).unwrap_or(u32::MAX),
                last_synced_at: account.last_synced_at,
                paused_reason,
                last_error,
            })
        };
        match read.await {
            Ok(event) => self.inner.events.emit(event),
            Err(error) => tracing::warn!(code = %error.code(), "cannot read the cloud state"),
        }
    }

    // Connecting.

    /// Connects to the server the user typed ([ADR 0044]): see the module documentation.
    /// `device_name` is the name the server shows; empty means the host name.
    ///
    /// # Errors
    ///
    /// - `validation.invalid` (field `device_name`) for a name that breaks the server's rules
    /// - `cloud.url_invalid`, `cloud.scheme_downgrade`, `cloud.account_exists`
    /// - the `server-info` errors: `cloud.unreachable`, `cloud.bad_response`,
    ///   `cloud.server_too_old`, `cloud.server_too_new`, `cloud.desktop_too_old`,
    ///   `cloud.server_not_set_up`
    /// - `cloud.open_failed`, `cloud.pairing_timeout`, `cloud.pairing_failed`
    /// - the secrets errors, when the refresh token cannot be stored
    ///
    /// [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
    pub async fn connect_begin<U: ConnectUi>(
        &self,
        input: &str,
        device_name: &str,
        ui: &U,
    ) -> CoreResult<ConnectOutcome> {
        let prepared = match self.prepare(input, device_name).await {
            Ok(prepared) => prepared,
            Err(error) => {
                ui.confirmation_done();
                return Err(error);
            }
        };
        let approved = prepared.skip_dialog
            || ui.confirm(&connect_confirm_request(&prepared)).await == Confirmation::Approved;
        ui.confirmation_done();
        if !approved {
            return Ok(ConnectOutcome::Declined);
        }
        self.pair(prepared, ui).await
    }

    /// Cancels the pairing that waits for the browser: its listener stops, and its
    /// `cloud_connect_begin` (or `cloud_account_change_url`) returns `cancelled`. Nothing
    /// happens when no pairing waits.
    pub fn connect_cancel(&self) {
        if let Some(cancel) = self.pairing().cancel.take() {
            // The receiver is gone when that pairing has ended already.
            if cancel.send(()).is_ok() {
                tracing::info!("the pairing was cancelled");
            }
        }
    }

    /// The pairing after its dialog: the loopback listener, the browser, the wait and the
    /// exchange.
    async fn pair<U: ConnectUi>(&self, prepared: Prepared, ui: &U) -> CoreResult<ConnectOutcome> {
        // A new pairing replaces the one that waits, and any answer that waits for replace.
        let (cancel_tx, cancel_rx) = oneshot::channel();
        {
            let mut pairing = self.pairing();
            if let Some(previous) = pairing.cancel.replace(cancel_tx) {
                let _ = previous.send(());
            }
            pairing.pending = None;
        }

        let loopback = Loopback::bind().await?;
        let redirect_uri = loopback.redirect_uri();
        let secrets = PairingSecrets::generate();
        let url = authorize_url(
            &prepared.server,
            &redirect_uri,
            &secrets,
            &prepared.device_name,
        );
        match ui.open_browser(url.as_str()).await {
            BrowserOpen::Opened => {}
            BrowserOpen::RateLimited => return Ok(ConnectOutcome::Declined),
            BrowserOpen::Failed => return Err(CloudFailure::OpenFailed.into()),
        }
        tracing::info!(server = %prepared.server, "waiting for the pairing in the browser");
        let callback = tokio::select! {
            callback = loopback.wait(&secrets.state, self.inner.timing.loopback) => callback,
            _ = cancel_rx => {
                tracing::info!("the pairing was cancelled, or a newer one replaced it");
                return Ok(ConnectOutcome::Cancelled);
            }
        };
        match callback {
            Err(LoopbackError::Timeout) => Err(CloudFailure::PairingTimeout.into()),
            Ok(Callback::Denied) => {
                tracing::info!("the pairing was denied in the browser");
                Ok(ConnectOutcome::Cancelled)
            }
            Ok(Callback::Code(code)) => {
                self.finish(prepared, code, secrets.verifier, redirect_uri)
                    .await
            }
        }
    }

    /// The checks before the dialog: the name, the address against the stored account, and
    /// `server-info`.
    async fn prepare(&self, input: &str, device_name: &str) -> CoreResult<Prepared> {
        let device_name = checked_device_name(device_name)?;
        let server = normalize(input)?;
        let existing = self.current().await?;
        let mut skip_dialog = false;
        if let Some(account) = &existing {
            let stored = ServerUrl::from_stored(&account.server_url)?;
            if stored == server {
                // A new pairing after `needs_reauth` with the same scheme and origin skips the
                // dialog (ADR 0044).
                skip_dialog = account.status == AccountStatus::NeedsReauth;
            } else if stored.host() == server.host() && !stored.is_http() && server.is_http() {
                return Err(CloudFailure::SchemeDowngrade.into());
            } else {
                return Err(CoreError::CloudAccountExists);
            }
        }
        self.check_server(&server).await?;
        Ok(Prepared {
            server,
            device_name,
            existing,
            skip_dialog,
        })
    }

    async fn check_server(&self, server: &ServerUrl) -> CoreResult<()> {
        let info = self.inner.client.server_info(server).await?;
        check_server_info(&info, DESKTOP_VERSION)
    }

    /// The token exchange and what follows it.
    async fn finish(
        &self,
        prepared: Prepared,
        code: SecretToken,
        verifier: SecretToken,
        redirect_uri: String,
    ) -> CoreResult<ConnectOutcome> {
        let request = TokenRequest::AuthorizationCode {
            client_id: protocol::CLIENT_ID.to_owned(),
            code,
            code_verifier: verifier,
            redirect_uri,
            platform: protocol::Platform::current(),
            client_version: Some(DESKTOP_VERSION.to_owned()),
            previous_device_id: prepared.existing.as_ref().map(|a| a.remote_device_id),
        };
        let tokens: TokenResponse = self
            .inner
            .client
            .call(
                Method::POST,
                &prepared.server,
                "/oauth/token",
                None,
                Some(&request),
            )
            .await
            .map_err(|error| {
                if error.has_status(400) || error.has_status(401) {
                    tracing::warn!(?error, "the server refused the authorization code");
                    CoreError::from(CloudFailure::PairingFailed)
                } else {
                    error.into()
                }
            })?;
        check_tokens(&tokens)?;
        let account = NewCloudAccount {
            server_url: prepared.server.as_str().to_owned(),
            remote_user_id: tokens.user.id,
            remote_device_id: tokens.device_id,
            display_name: tokens
                .user
                .display_name
                .clone()
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| tokens.user.username.clone()),
            plain_http_acknowledged: prepared.server.is_http(),
        };
        match prepared.existing {
            Some(existing) if existing.remote_user_id != tokens.user.id => {
                let pending = {
                    let mut conn = self.inner.pool.acquire().await?;
                    outbox::count_pending(&mut conn, existing.id).await?
                };
                let outcome = ConnectOutcome::OtherUser {
                    pending_changes: u32::try_from(pending).unwrap_or(u32::MAX),
                    username: tokens.user.username.clone(),
                    display_name: tokens.user.display_name.clone(),
                };
                tracing::info!("the new pairing is for another remote user; asking");
                self.pairing().pending = Some(PendingPairing {
                    old_account: existing.id,
                    old_server: existing.server_url,
                    server: prepared.server,
                    account,
                    tokens,
                    created: Instant::now(),
                });
                Ok(outcome)
            }
            Some(existing) => {
                self.store_pairing(None, Some(existing.id), &account, tokens)
                    .await
            }
            None => self.store_pairing(None, None, &account, tokens).await,
        }
    }

    /// Answers [`ConnectOutcome::OtherUser`]. With `confirm`, `confirmer`'s native dialog names
    /// the old server, the new account and the waiting changes that would be dropped; once the
    /// user approves, the old account goes with its mappings and outbox, and the new pairing is
    /// stored. Without `confirm`, or when the dialog is not approved, the new device is revoked
    /// (best effort) and nothing changes here.
    ///
    /// # Errors
    ///
    /// `cloud.no_pending_pairing` when nothing waits (or it waited over 10 minutes); the secrets
    /// errors when the token cannot be stored.
    pub async fn connect_replace<C: BackupConfirmer>(
        &self,
        confirm: bool,
        confirmer: &C,
    ) -> CoreResult<ConnectOutcome> {
        let pending = self
            .pairing()
            .pending
            .take()
            .filter(|p| p.created.elapsed() < self.inner.timing.pending_lifetime)
            .ok_or_else(|| CoreError::from(CloudFailure::NoPendingPairing))?;
        let approved = confirm && {
            let waiting = self.pending_count(pending.old_account).await?;
            let request = replace_confirm_request(&pending, waiting);
            confirmer.confirm(&request).await == Confirmation::Approved
        };
        if !approved {
            self.revoke_quietly(&pending.server, &pending.tokens.access_token)
                .await;
            return Ok(ConnectOutcome::Declined);
        }
        self.store_pairing(
            Some(pending.old_account),
            None,
            &pending.account,
            pending.tokens,
        )
        .await
    }

    /// Writes a pairing: in one transaction, deletes `replace` (another user's account) and
    /// inserts the account, or updates `update` (the same user again), and queues the games to
    /// resolve. Then stores the refresh token, and keeps the access token in memory.
    async fn store_pairing(
        &self,
        replace: Option<CloudAccountId>,
        update: Option<CloudAccountId>,
        account: &NewCloudAccount,
        tokens: TokenResponse,
    ) -> CoreResult<ConnectOutcome> {
        let refresh = SecretKey::cloud_token(tokens.refresh_token.expose())?;
        // No refresh of the old pairing runs meanwhile: one that the server refuses (the device
        // succession revoked its token) must not mark the new pairing `needs_reauth` and delete
        // its token. A refresh that waits for this lock sees the new generation and stops.
        let _no_refresh = self.inner.refresh_lock.lock().await;
        let now = db::now();
        let local_user_id = self.inner.local_user_id;
        let stored = crate::games::write_tx(&self.inner.pool, async |conn| {
            if let Some(old) = replace {
                accounts::delete(conn, old).await?;
            }
            let id = match update {
                Some(id) => {
                    if !accounts::update_pairing(conn, id, account, now).await? {
                        return Err(CloudFailure::NoAccount.into());
                    }
                    id
                }
                None => {
                    accounts::insert(conn, local_user_id, account, now)
                        .await?
                        .id
                }
            };
            // The first pairing resolves every game; a new pairing with the same server keeps
            // its mappings and resolves the games it does not know yet.
            let queued = outbox::games_on_pairing(conn, id, update.is_some(), now).await?;
            Ok((id, queued))
        })
        .await;
        let (id, queued) = stored?;
        if let Some(old) = replace
            && let Err(error) = self
                .inner
                .secrets
                .clear(SecretName::CloudRefresh(old))
                .await
        {
            tracing::warn!(code = %error.code(), "cannot delete the old account's token");
        }
        if let Err(error) = self
            .inner
            .secrets
            .set(SecretName::CloudRefresh(id), refresh)
            .await
        {
            // Without its token the account cannot sync: undo the insert, or ask for a new
            // pairing (the old device was revoked by the device succession).
            tracing::error!(code = %error.code(), "cannot store the cloud token");
            let undo = crate::games::write_tx(&self.inner.pool, async |conn| {
                if update.is_some() {
                    accounts::set_status(conn, id, AccountStatus::NeedsReauth, db::now()).await?;
                } else {
                    accounts::delete(conn, id).await?;
                }
                Ok(())
            })
            .await;
            if let Err(undo) = undo {
                tracing::error!(code = %undo.code(), "cannot undo the pairing");
            }
            self.emit_changed().await;
            return Err(error);
        }
        self.set_access(id, &tokens);
        tracing::info!(%id, queued, "paired with the server");
        // A pairing checked the versions: a pause or a backoff of the old pairing is over.
        self.inner.sync.reset();
        self.emit_changed().await;
        self.inner.events.outbox_written();
        Ok(ConnectOutcome::Connected)
    }

    fn set_access(&self, account: CloudAccountId, tokens: &TokenResponse) {
        let mut session = self.session();
        session.access = Some(AccessToken {
            account,
            token: tokens.access_token.clone(),
            expires_at: Instant::now() + Duration::from_secs(u64::from(tokens.expires_in)),
        });
        session.generation += 1;
    }

    fn clear_access(&self) {
        self.session().access = None;
    }

    /// `DELETE /api/v1/devices/me`, best effort: a failure is logged.
    async fn revoke_quietly(&self, server: &ServerUrl, access: &SecretToken) {
        match self
            .inner
            .client
            .call_empty(Method::DELETE, server, "/api/v1/devices/me", Some(access))
            .await
        {
            Ok(()) => tracing::info!("the device was revoked on the server"),
            Err(error) => tracing::warn!(?error, "cannot revoke the device on the server"),
        }
    }

    /// The account's waiting changes, for a dialog.
    async fn pending_count(&self, account: CloudAccountId) -> CoreResult<u32> {
        let mut conn = self.inner.pool.acquire().await?;
        let pending = outbox::count_pending(&mut conn, account).await?;
        Ok(u32::try_from(pending).unwrap_or(u32::MAX))
    }

    // Disconnect, Forget, Change address.

    /// **Disconnect** ([ADR 0044]): revokes the device on the server (best effort, 10 s), deletes
    /// the stored token and sets `disconnected`. The mappings and the outbox stay.
    ///
    /// # Errors
    ///
    /// `cloud.no_account`; the secrets errors when the token cannot be deleted (the account is
    /// disconnected all the same).
    ///
    /// [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
    pub async fn disconnect(&self) -> CoreResult<()> {
        let account = self.require_account().await?;
        if account.status == AccountStatus::Active {
            match self.access_token().await {
                Ok((server, token)) => self.revoke_quietly(&server, &token).await,
                Err(error) => {
                    tracing::warn!(code = %error.code(), "no token to revoke the device with");
                }
            }
        }
        {
            let mut conn = self.inner.pool.acquire().await?;
            accounts::set_status(
                &mut conn,
                account.id,
                AccountStatus::Disconnected,
                db::now(),
            )
            .await?;
        }
        self.clear_access();
        let cleared = self
            .inner
            .secrets
            .clear(SecretName::CloudRefresh(account.id))
            .await;
        tracing::info!(id = %account.id, "disconnected from the server");
        self.emit_changed().await;
        cleared
    }

    /// **Forget server** ([ADR 0044]): only while disconnected or `needs_reauth`, and after the
    /// user approves `confirmer`'s native dialog, which names the server and the waiting
    /// changes. Deletes the account with its mappings and outbox, and its stored token.
    ///
    /// # Errors
    ///
    /// `cloud.no_account`, `cloud.account_active` (both before the dialog); the secrets errors
    /// (the row is gone all the same).
    ///
    /// [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
    pub async fn forget<C: BackupConfirmer>(&self, confirmer: &C) -> CoreResult<ForgetOutcome> {
        let account = self.require_account().await?;
        if account.status == AccountStatus::Active {
            return Err(CloudFailure::AccountActive.into());
        }
        let waiting = self.pending_count(account.id).await?;
        let request = forget_confirm_request(&account.server_url, waiting);
        if confirmer.confirm(&request).await != Confirmation::Approved {
            return Ok(ForgetOutcome::Declined);
        }
        // The account may have changed while the dialog was open.
        let Some(current) = self.current().await? else {
            return Err(CloudFailure::NoAccount.into());
        };
        if current.id != account.id {
            return Ok(ForgetOutcome::Declined);
        }
        if current.status == AccountStatus::Active {
            return Err(CloudFailure::AccountActive.into());
        }
        crate::games::write_tx(&self.inner.pool, async |conn| {
            accounts::delete(conn, account.id).await.map(drop)
        })
        .await?;
        self.clear_access();
        self.pairing().pending = None;
        let cleared = self
            .inner
            .secrets
            .clear(SecretName::CloudRefresh(account.id))
            .await;
        tracing::info!(id = %account.id, "forgot the server");
        self.emit_changed().await;
        cleared.map(|()| ForgetOutcome::Forgotten)
    }

    /// **Change address** ([ADR 0044] § Change address): a new pairing with an `https` address.
    /// `server-info` is checked there without a token, a native dialog names the old and the new
    /// origin, and on confirm the pairing runs as [`connect_begin`](Self::connect_begin) does,
    /// at the new address and with `previous_device_id`, so that the device succession keeps the
    /// history when it is the same server and user. The stored address and the refresh token
    /// change only after the token exchange succeeds. A pairing for another remote user answers
    /// [`ConnectOutcome::OtherUser`], as a connect does. No token or secret goes to the new
    /// address.
    ///
    /// # Errors
    ///
    /// `cloud.url_invalid`, `cloud.https_required`, `cloud.no_account`, the `server-info`
    /// errors, and the errors of a pairing (`cloud.open_failed`, `cloud.pairing_timeout`,
    /// `cloud.pairing_failed`, the secrets errors).
    ///
    /// [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
    pub async fn change_url<U: ConnectUi>(
        &self,
        input: &str,
        ui: &U,
    ) -> CoreResult<ConnectOutcome> {
        let server = match normalize(input).and_then(|server| {
            if server.is_http() {
                Err(CloudFailure::HttpsRequired.into())
            } else {
                Ok(server)
            }
        }) {
            Ok(server) => server,
            Err(error) => {
                ui.confirmation_done();
                return Err(error);
            }
        };
        self.change_url_checked(server, ui).await
    }

    /// [`change_url`](Self::change_url) after the `https` check. Tests call it with a plain
    /// `http` fake server.
    pub(crate) async fn change_url_checked<U: ConnectUi>(
        &self,
        server: ServerUrl,
        ui: &U,
    ) -> CoreResult<ConnectOutcome> {
        let prepared = async {
            let account = self.require_account().await?;
            if account.server_url == server.as_str() {
                return Ok(None);
            }
            self.check_server(&server).await?;
            Ok::<_, CoreError>(Some(Prepared {
                server,
                device_name: checked_device_name("")?,
                existing: Some(account),
                skip_dialog: false,
            }))
        };
        let prepared = match prepared.await {
            Ok(Some(prepared)) => prepared,
            Ok(None) => {
                ui.confirmation_done();
                return Ok(ConnectOutcome::Declined);
            }
            Err(error) => {
                ui.confirmation_done();
                return Err(error);
            }
        };
        let approved =
            ui.confirm(&change_url_confirm_request(&prepared)).await == Confirmation::Approved;
        ui.confirmation_done();
        if !approved {
            return Ok(ConnectOutcome::Declined);
        }
        self.pair(prepared, ui).await
    }

    /// A game's mapping for the account, or `None` (no account, or no mapping).
    ///
    /// # Errors
    ///
    /// `internal.database`.
    pub async fn game_mapping(&self, game: GameId) -> CoreResult<Option<GameCloudMapping>> {
        let mut conn = self.inner.pool.acquire().await?;
        let Some(account) = accounts::current(&mut conn).await? else {
            return Ok(None);
        };
        Ok(mapping::get(&mut conn, account.id, game)
            .await?
            .map(|row| GameCloudMapping {
                user_game_id: row.remote_user_game_id,
            }))
    }

    // Tokens.

    /// The stored address and a usable access token of the active account: the one in memory,
    /// or a new one from [`refresh`](Self::refresh) when it is missing or expires within a
    /// minute.
    ///
    /// # Errors
    ///
    /// As [`refresh`](Self::refresh).
    pub(crate) async fn access_token(&self) -> CoreResult<(ServerUrl, SecretToken)> {
        let account = self.require_account().await?;
        let server = ServerUrl::from_stored(&account.server_url)?;
        if let Some(token) = self.fresh_access(account.id) {
            return Ok((server, token));
        }
        self.refresh().await?;
        self.fresh_access(account.id)
            .map(|token| (server, token))
            .ok_or_else(|| CloudFailure::NotConnected.into())
    }

    fn fresh_access(&self, account: CloudAccountId) -> Option<SecretToken> {
        let margin = self.inner.timing.access_margin;
        self.session()
            .access
            .as_ref()
            .filter(|a| a.account == account && a.expires_at > Instant::now() + margin)
            .map(|a| a.token.clone())
    }

    /// Gets a new token pair with the stored refresh token (see the module documentation).
    ///
    /// # Errors
    ///
    /// - `cloud.no_account`, `cloud.not_connected` (disconnected), `cloud.needs_reauth` (the
    ///   account needs a new pairing, or the server refused the token now)
    /// - `cloud.unreachable` after 2 minutes of network errors; `cloud.server_error`,
    ///   `cloud.bad_response`
    /// - the secrets errors, when the new refresh token cannot be stored (the new access token is
    ///   then not used)
    pub async fn refresh(&self) -> CoreResult<()> {
        let observed = self.session().generation;
        let _one_at_a_time = self.inner.refresh_lock.lock().await;
        if self.session().generation != observed {
            // Another refresh finished while this one waited: its pair is in memory.
            return Ok(());
        }
        let account = self.require_account().await?;
        match account.status {
            AccountStatus::Active => {}
            AccountStatus::NeedsReauth => return Err(CloudFailure::NeedsReauth.into()),
            AccountStatus::Disconnected => return Err(CloudFailure::NotConnected.into()),
        }
        let server = ServerUrl::from_stored(&account.server_url)?;
        let Some(refresh) = self
            .inner
            .secrets
            .get(SecretName::CloudRefresh(account.id))
            .await?
        else {
            tracing::warn!("the cloud token is missing from the credential store");
            self.mark_needs_reauth(account.id).await;
            return Err(CloudFailure::NeedsReauth.into());
        };
        let request = TokenRequest::RefreshToken {
            client_id: protocol::CLIENT_ID.to_owned(),
            refresh_token: SecretToken::new(refresh.expose()),
        };
        drop(refresh);
        let started = Instant::now();
        let mut delay = self.inner.timing.refresh_retry_delay;
        let tokens: TokenResponse = loop {
            match self
                .inner
                .client
                .call(Method::POST, &server, "/oauth/token", None, Some(&request))
                .await
            {
                Ok(tokens) => break tokens,
                Err(HttpError::Network)
                    if started.elapsed() + delay < self.inner.timing.refresh_window =>
                {
                    tracing::info!(?delay, "the refresh got no answer; retrying the same token");
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(MAX_REFRESH_RETRY_DELAY);
                }
                Err(error) if error.has_status(401) => {
                    tracing::warn!(?error, "the server refused the refresh token");
                    self.mark_needs_reauth(account.id).await;
                    return Err(CloudFailure::NeedsReauth.into());
                }
                Err(error) => return Err(error.into()),
            }
        };
        check_tokens(&tokens)?;
        // The new refresh token is stored before the new access token is used: a crash after
        // this point still holds a working pair.
        self.inner
            .secrets
            .set(
                SecretName::CloudRefresh(account.id),
                SecretKey::cloud_token(tokens.refresh_token.expose())?,
            )
            .await?;
        self.set_access(account.id, &tokens);
        tracing::debug!("cloud tokens refreshed");
        Ok(())
    }

    /// The server refused the token: `needs_reauth`, the stored token deleted, an event.
    async fn mark_needs_reauth(&self, account: CloudAccountId) {
        self.clear_access();
        let marked = async {
            let mut conn = self.inner.pool.acquire().await?;
            accounts::set_status(&mut conn, account, AccountStatus::NeedsReauth, db::now()).await
        };
        if let Err(error) = marked.await {
            tracing::error!(code = %error.code(), "cannot mark the account as needing a pairing");
        }
        if let Err(error) = self
            .inner
            .secrets
            .clear(SecretName::CloudRefresh(account))
            .await
        {
            tracing::warn!(code = %error.code(), "cannot delete the refused cloud token");
        }
        self.emit_changed().await;
    }

    /// Whether a pairing has passed its dialog and may wait for the browser, for tests.
    #[cfg(test)]
    pub(crate) fn has_waiting_pairing(&self) -> bool {
        self.pairing().cancel.is_some()
    }
}

/// A token answer the desktop can use: `Bearer`, and tokens that pass the stored-token rule.
fn check_tokens(tokens: &TokenResponse) -> CoreResult<()> {
    let bad = || CoreError::from(CloudFailure::BadResponse);
    if !tokens.token_type.eq_ignore_ascii_case(protocol::TOKEN_TYPE) {
        return Err(bad());
    }
    SecretKey::cloud_token(tokens.access_token.expose()).map_err(|_| bad())?;
    SecretKey::cloud_token(tokens.refresh_token.expose()).map_err(|_| bad())?;
    Ok(())
}

/// The device name the user gave: trimmed, 1 to 64 characters, no control or format characters
/// (the server's rules, [ADR 0043]). Empty means the host name.
///
/// [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
fn checked_device_name(input: &str) -> CoreResult<String> {
    if input.trim().is_empty() {
        let host = sysinfo::System::host_name().unwrap_or_default();
        let host: String = host
            .chars()
            .filter(|c| !crate::games::validate::is_hidden(*c))
            .take(protocol::DEVICE_NAME_MAX_CHARS)
            .collect();
        let host = host.trim();
        return Ok(if host.is_empty() {
            "Desktop".to_owned()
        } else {
            host.to_owned()
        });
    }
    let name = crate::games::validate::name("device_name", input, protocol::DEVICE_NAME_MAX_CHARS)?;
    crate::games::validate::plain_text("device_name", &name)?;
    Ok(name)
}

/// The native confirmation of a connect: the origin, the device name, and for `http` the
/// plain-HTTP warning of [ADR 0003].
///
/// [ADR 0003]: ../../../../docs/decisions/0003-plain-http-allowed.md
fn connect_confirm_request(prepared: &Prepared) -> BackupConfirmRequest {
    let mut lines = vec![
        "Gameplay Time Tracker will open this server's sign-in page in your web browser. After \
         you sign in and approve, this PC syncs its games and play sessions with the server."
            .to_owned(),
        "Continue only if you know this server.".to_owned(),
    ];
    if prepared.server.is_http() {
        lines.push(String::new());
        lines.push(
            "Warning: this address uses plain HTTP, without encryption. Anyone on the network \
             can read and change what this PC and the server send, including the sign-in. Use \
             it only on a network you trust."
                .to_owned(),
        );
    }
    lines.push(String::new());
    lines.push(format!("Server: {}", prepared.server));
    lines.push(format!(
        "Device name: {}",
        crate::backups::confirm::shown_name(&prepared.device_name)
    ));
    BackupConfirmRequest {
        title: "Connect to this server?".to_owned(),
        message: lines.join("\n"),
        approve: "Connect".to_owned(),
        cancel: "Cancel".to_owned(),
    }
}

/// The native confirmation of **Change address**: the old and the new origin, and that the
/// browser opens to sign in again.
fn change_url_confirm_request(prepared: &Prepared) -> BackupConfirmRequest {
    let old = prepared
        .existing
        .as_ref()
        .map_or("", |account| account.server_url.as_str());
    let lines = [
        "Gameplay Time Tracker will open the sign-in page of the new address in your web \
         browser. Sign in again and approve this PC. The address changes only after that."
            .to_owned(),
        "If the new address is the same server and account, this PC keeps its synced history. \
         Continue only if you know the new server."
            .to_owned(),
        String::new(),
        format!("Old server: {}", crate::backups::confirm::shown_name(old)),
        format!("New server: {}", prepared.server),
        format!(
            "Device name: {}",
            crate::backups::confirm::shown_name(&prepared.device_name)
        ),
    ];
    BackupConfirmRequest {
        title: "Change the server address?".to_owned(),
        message: lines.join("\n"),
        approve: "Sign in again".to_owned(),
        cancel: "Cancel".to_owned(),
    }
}

/// `n change(s)`.
fn changes(n: u32) -> String {
    format!("{n} {}", if n == 1 { "change" } else { "changes" })
}

/// The native confirmation of **Forget server**: the server and the waiting changes.
fn forget_confirm_request(server: &str, waiting: u32) -> BackupConfirmRequest {
    let lines = [
        "Gameplay Time Tracker removes the server account from this PC, with its game mappings \
         and the changes that still wait for upload. The waiting changes are lost. Nothing is \
         deleted on the server."
            .to_owned(),
        String::new(),
        format!("Waiting changes: {}", changes(waiting)),
        format!("Server: {}", crate::backups::confirm::shown_name(server)),
    ];
    BackupConfirmRequest {
        title: "Forget this server?".to_owned(),
        message: lines.join("\n"),
        approve: "Forget server".to_owned(),
        cancel: "Cancel".to_owned(),
    }
}

/// The native confirmation of `cloud_connect_replace(true)`: the old server, the new account and
/// the waiting changes that would be dropped.
fn replace_confirm_request(pending: &PendingPairing, waiting: u32) -> BackupConfirmRequest {
    let user = &pending.tokens.user;
    let account = match user
        .display_name
        .as_deref()
        .filter(|n| !n.trim().is_empty())
    {
        Some(name) => format!("{name} ({})", user.username),
        None => user.username.clone(),
    };
    let lines = [
        "You signed in as another account than the one this PC is paired with. If you replace \
         it, the old account is removed from this PC, with its game mappings and the changes \
         that still wait for upload. The waiting changes are lost."
            .to_owned(),
        String::new(),
        format!("Waiting changes: {}", changes(waiting)),
        format!(
            "Old server: {}",
            crate::backups::confirm::shown_name(&pending.old_server)
        ),
        format!("New server: {}", pending.server),
        format!(
            "New account: {}",
            crate::backups::confirm::shown_name(&account)
        ),
    ];
    BackupConfirmRequest {
        title: "Replace the server account?".to_owned(),
        message: lines.join("\n"),
        approve: "Replace account".to_owned(),
        cancel: "Cancel".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_names_follow_the_server_rules() {
        assert_eq!(
            checked_device_name("  Gaming PC ").expect("ok"),
            "Gaming PC"
        );
        assert!(!checked_device_name("").expect("host name").is_empty());
        assert!(!checked_device_name("   ").expect("host name").is_empty());
        for bad in ["a\u{202e}b", "a\nb", "a\u{200b}b", &"x".repeat(65)] {
            assert_eq!(
                checked_device_name(bad).expect_err(bad).code(),
                "validation.invalid"
            );
        }
        assert!(checked_device_name(&"é".repeat(64)).is_ok());
    }

    #[test]
    fn the_dialog_names_the_origin_and_warns_about_plain_http() {
        let prepared = |url: &str| Prepared {
            server: normalize(url).expect("url"),
            device_name: "PC".to_owned(),
            existing: None,
            skip_dialog: false,
        };
        let https = connect_confirm_request(&prepared("GTT.example"));
        assert!(https.message.contains("Server: https://gtt.example\n"));
        assert!(!https.message.contains("plain HTTP"));
        assert_eq!(https.approve, "Connect");
        let http = connect_confirm_request(&prepared("http://bücher.example:8080"));
        assert!(
            http.message
                .contains("Server: http://xn--bcher-kva.example:8080")
        );
        assert!(http.message.contains("plain HTTP"));
    }
}
