//! Icons and hero images: where they come from, how they are checked, where they are kept
//! (docs/architecture/desktop.md § Assets, [ADR 0020]).
//!
//! - **Sources.** SteamGridDB through the [`SgdbSource`] trait ([`RefreshMode::SgdbFull`]), the
//!   game's executable or the icon hint of its shortcut ([`RefreshMode::IconFromExe`]), a hero made
//!   from the icon ([`RefreshMode::HeroFromIcon`], [`hero::generate`]), or a file the user picks in a
//!   native picker opened from Rust ([`Assets::set_custom_from_file`], [ADR 0014]).
//! - **Untrusted bytes.** Every image is decoded with limits and re-encoded as PNG ([`decode`]),
//!   on the blocking thread pool. PE files are read in parts ([`pe`]).
//! - **Storage.** [`ImageStore`]: versioned file names, atomic writes, old versions removed after
//!   the database points to the new one. `game.icon_path` and `game.hero_path` are relative to the
//!   images root.
//! - **One writer per game.** Every change to a game's images holds that game's lock from the first
//!   read to the event, so two refreshes of one game never interleave their writes. Other games
//!   and other commands are not blocked: network calls are async, and decoding runs on the
//!   blocking pool.
//! - **Events.** Each written or removed image emits `assets-changed { game_id }` after the
//!   database change. A change of `sgdb_id` emits `games-changed`.
//! - **Identity.** A refresh that finds the game on SteamGridDB by its name uses the top result's
//!   images but does not store `sgdb_id`. Only [`Assets::set_sgdb_id`], from an explicit pick by
//!   the user, sets it ([ADR 0005], [ADR 0020]).
//!
//! [ADR 0005]: ../../../docs/decisions/0005-sgdb-game-identity.md
//! [ADR 0014]: ../../../docs/decisions/0014-file-paths-from-native-pickers.md
//! [ADR 0020]: ../../../docs/decisions/0020-sgdb-images-and-game-identity.md

pub mod decode;
pub mod hero;
mod local;
mod pe;
mod store;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sgdb::{SgdbError, SgdbSource};
use sqlx::SqlitePool;
use tokio::sync::{Mutex, OwnedMutexGuard};

use self::decode::Format;
use self::local::IconSource;
pub use self::store::ImageStore;
use crate::cloud::{Cloud, CloudSgdb};
use crate::db;
use crate::error::{CoreError, CoreResult, Entity};
use crate::events::{AssetsChanged, EventBus, GamesChanged};
use crate::ids::GameId;
use crate::launcher::confirmation_hash;
use crate::model::LaunchKind;
use crate::secrets::Secrets;
use crate::settings::{self, Settings};
use crate::shortcuts::IconHint;

/// The fields of a default executable config that its confirmation covers.
#[derive(sqlx::FromRow)]
struct DefaultExecutable {
    target: String,
    launch_arguments: Option<String>,
    working_directory: Option<String>,
    confirmed_hash: Option<Vec<u8>>,
}

/// The most search results returned to the UI.
pub const MAX_SGDB_CANDIDATES: usize = 20;

/// An icon or a hero image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ImageKind {
    /// The square icon on the library card and the game header.
    Icon,
    /// The wide banner at the top of the game page.
    Hero,
}

impl ImageKind {
    /// The name in file names and in the API.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Icon => "icon",
            Self::Hero => "hero",
        }
    }

    const fn sgdb(self) -> sgdb::AssetKind {
        match self {
            Self::Icon => sgdb::AssetKind::Icon,
            Self::Hero => sgdb::AssetKind::Hero,
        }
    }
}

/// What `assets_refresh` fetches (v2's `Full SGDB`, `Hero Local` and `Icon Local`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum RefreshMode {
    /// Icon and hero from SteamGridDB: by `game.sgdb_id` if set, else the top search result for
    /// the game's name. Needs the user's API key.
    SgdbFull,
    /// A hero made from the game's current icon.
    HeroFromIcon,
    /// The icon of the game's shortcut icon hint, or of its default launch config's executable.
    IconFromExe,
}

/// Which images a refresh wrote.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct RefreshOutcome {
    pub icon_updated: bool,
    pub hero_updated: bool,
}

/// A SteamGridDB search result, for the user to pick the game's identity from. Never holds the
/// key or a URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct SgdbCandidate {
    /// The SGDB game ID: the value of `game.sgdb_id` if the user picks it.
    pub id: u64,
    /// SGDB's name for the game, without control characters.
    pub name: String,
    /// The release year (UTC), if SGDB has a release date.
    pub year: Option<i32>,
    /// True if SGDB's moderators verified the entry.
    pub verified: bool,
}

/// What the pipeline reads of a game.
#[derive(Debug, sqlx::FromRow)]
struct GameRow {
    name: String,
    sgdb_id: Option<i64>,
    icon_path: Option<String>,
    icon_source: Option<String>,
}

/// One lock per game that has an image change running.
#[derive(Debug, Default)]
struct GameLocks {
    map: std::sync::Mutex<HashMap<GameId, Arc<Mutex<()>>>>,
}

impl GameLocks {
    /// Waits for the game's lock. Locks that nobody holds or waits for are dropped from the map
    /// here, so the map holds only games with a change in flight.
    async fn lock(&self, game_id: GameId) -> OwnedMutexGuard<()> {
        let lock = {
            let mut map = self
                .map
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.retain(|_, lock| Arc::strong_count(lock) > 1);
            Arc::clone(map.entry(game_id).or_default())
        };
        lock.lock_owned().await
    }
}

/// The assets service (`assets_*`). Cheap to clone.
#[derive(Clone)]
pub struct Assets {
    inner: Arc<Inner>,
}

struct Inner {
    pool: SqlitePool,
    events: EventBus,
    settings: Settings,
    secrets: Secrets,
    store: Option<ImageStore>,
    locks: GameLocks,
    /// The cloud account: its server's SGDB proxy comes first for search and lookup ([ADR 0046]).
    ///
    /// [ADR 0046]: ../../../docs/decisions/0046-sgdb-proxy-search-and-game-lookup-in-m6.md
    cloud: Cloud,
    /// A fake SteamGridDB for tests, used instead of a client with the stored key.
    #[cfg(test)]
    fake_sgdb: std::sync::Mutex<Option<Arc<dyn SgdbSource>>>,
}

impl fmt::Debug for Assets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Assets")
            .field("store", &self.inner.store)
            .finish_non_exhaustive()
    }
}

/// Runs blocking work (file I/O, decoding) on the blocking thread pool.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> CoreResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| CoreError::Internal {
            detail: e.to_string(),
        })?
}

fn sgdb_not_found() -> CoreError {
    CoreError::Sgdb(SgdbError::NotFound)
}

impl Assets {
    pub(crate) fn new(
        pool: SqlitePool,
        events: EventBus,
        settings: Settings,
        secrets: Secrets,
        store: Option<ImageStore>,
        cloud: Cloud,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                pool,
                events,
                settings,
                secrets,
                store,
                locks: GameLocks::default(),
                cloud,
                #[cfg(test)]
                fake_sgdb: std::sync::Mutex::default(),
            }),
        }
    }

    /// The image store, or `None` for a core opened without an images root (most tests).
    #[must_use]
    pub fn store(&self) -> Option<&ImageStore> {
        self.inner.store.as_ref()
    }

    fn require_store(&self) -> CoreResult<ImageStore> {
        self.inner.store.clone().ok_or_else(|| CoreError::Internal {
            detail: "the core has no images folder".to_owned(),
        })
    }

    /// Uses `source` instead of SteamGridDB itself. The API key is still required, as in
    /// production.
    #[cfg(test)]
    pub(crate) fn use_fake_sgdb(&self, source: Arc<dyn SgdbSource>) {
        *self
            .inner
            .fake_sgdb
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(source);
    }

    /// A SteamGridDB client with the user's key. SGDB is never asked without a key.
    async fn sgdb_source(&self) -> CoreResult<Arc<dyn SgdbSource>> {
        let key = self
            .inner
            .secrets
            .sgdb_api_key()
            .await?
            .ok_or(CoreError::SgdbKeyMissing)?;
        #[cfg(test)]
        if let Some(fake) = self
            .inner
            .fake_sgdb
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Ok(fake);
        }
        let key = sgdb::ApiKey::new(key.expose())?;
        // Building the TLS client reads the platform's certificates.
        blocking(move || {
            let client = sgdb::SgdbClient::new(&key, sgdb::Limits::default())?;
            Ok(Arc::new(client) as Arc<dyn SgdbSource>)
        })
        .await
    }

    async fn game_row(&self, game_id: GameId) -> CoreResult<GameRow> {
        sqlx::query_as(
            "SELECT name, sgdb_id, icon_path, icon_source
             FROM game WHERE id = ?1 AND is_deleted = 0",
        )
        .bind(game_id)
        .fetch_optional(&self.inner.pool)
        .await?
        .ok_or_else(|| CoreError::not_found(Entity::Game, game_id))
    }

    /// The default launch config's executable, if the game has one, and whether its stored
    /// confirmation matches its current fields.
    ///
    /// The page can set a config's target to any path over IPC (`launch_configs_update`), and an
    /// icon read from it ends up as pixels the page can read. So the icon is read only from a
    /// target the user chose or approved natively: picked, located, or confirmed in the
    /// launcher's dialog ([ADR 0014], [ADR 0020]). Any change over IPC voids the confirmation.
    async fn default_executable(&self, game_id: GameId) -> CoreResult<Option<(String, bool)>> {
        let row: Option<DefaultExecutable> = sqlx::query_as(
            "SELECT target, launch_arguments, working_directory, confirmed_hash
                 FROM game_launch_config
                 WHERE game_id = ?1 AND is_default = 1 AND kind = ?2",
        )
        .bind(game_id)
        .bind(LaunchKind::Executable)
        .fetch_optional(&self.inner.pool)
        .await?;
        Ok(row.map(|row| {
            let current = confirmation_hash(
                LaunchKind::Executable,
                &row.target,
                row.launch_arguments.as_deref(),
                row.working_directory.as_deref(),
            );
            let confirmed = row.confirmed_hash.as_deref() == Some(current.as_slice());
            (row.target, confirmed)
        }))
    }

    /// Fetches or makes images of a game (`assets_refresh`).
    ///
    /// # Errors
    ///
    /// - `game.not_found` if the game does not exist or is deleted
    /// - [`SgdbFull`](RefreshMode::SgdbFull): `sgdb.no_key` without an API key; `sgdb.not_found`
    ///   if SGDB has no game, icon or hero for it; any other `sgdb.*` code of the client;
    ///   `assets.invalid_image` if neither download could be used
    /// - [`IconFromExe`](RefreshMode::IconFromExe): `assets.no_image` if the game has no
    ///   executable or icon hint, its executable is not confirmed (changed over IPC and not yet
    ///   approved in the launcher's dialog), or it holds no icon; `validation.invalid` (field
    ///   `icon`) if the file is missing; `assets.invalid_image` for a damaged icon
    /// - [`HeroFromIcon`](RefreshMode::HeroFromIcon): `assets.no_image` without an icon
    pub async fn refresh(&self, game_id: GameId, mode: RefreshMode) -> CoreResult<RefreshOutcome> {
        let _lock = self.inner.locks.lock(game_id).await;
        match mode {
            RefreshMode::SgdbFull => {
                self.sgdb_images(game_id, &[ImageKind::Icon, ImageKind::Hero])
                    .await
            }
            RefreshMode::IconFromExe => self.icon_from_exe(game_id).await,
            RefreshMode::HeroFromIcon => self.hero_from_icon(game_id).await,
        }
    }

    /// Picks images for a game that was just added: the automatic choice of desktop.md § Assets.
    /// The one entry point of the add-game flow, for executables and shortcuts alike.
    ///
    /// 1. `hint`, the icon hint of the shortcut the game was added from (ADR 0019), is checked
    ///    as text and stored in `game.icon_source`, so that a later
    ///    [`IconFromExe`](RefreshMode::IconFromExe) refresh uses it again (ADR 0020). A hint that
    ///    fails the checks is logged and dropped; the game is still populated.
    /// 2. With `assets.prefer_sgdb` on and an API key stored: SteamGridDB first, then the local
    ///    icon (the hint, then the default executable) and the generated hero for what SGDB did
    ///    not have. Otherwise the local icon and the generated hero first, then SGDB (with a key)
    ///    for what is still missing. So a game that starts through a URI or a wrapper, with no
    ///    hint, still gets SGDB images when a key is set. A source that fails is logged and
    ///    skipped; the game then shows the default image.
    ///
    /// # Errors
    ///
    /// `game.not_found` if the game does not exist or is deleted. Failures of a source are not
    /// errors.
    pub async fn populate_new_game(
        &self,
        game_id: GameId,
        hint: Option<&IconHint>,
    ) -> CoreResult<RefreshOutcome> {
        let _lock = self.inner.locks.lock(game_id).await;
        self.game_row(game_id).await?;
        if let Some(hint) = hint {
            match IconSource::from_hint(hint) {
                Ok(source) => self.store_icon_source(game_id, &source).await?,
                Err(error) => {
                    tracing::info!(code = %error.code(), "ignoring the icon hint of a shortcut");
                }
            }
        }
        let prefer_sgdb = self
            .inner
            .settings
            .get(settings::ASSETS_PREFER_SGDB)
            .await
            .unwrap_or(true);
        let has_key = matches!(self.inner.secrets.sgdb_api_key().await, Ok(Some(_)));
        let mut outcome = RefreshOutcome::default();
        if prefer_sgdb && has_key {
            self.try_sgdb(game_id, &mut outcome, true, true).await;
        }
        if !outcome.icon_updated
            && log_skip(
                "icon from the executable",
                self.icon_from_exe(game_id).await,
            )
            .is_some()
        {
            outcome.icon_updated = true;
        }
        if !outcome.hero_updated
            && outcome.icon_updated
            && log_skip("hero from the icon", self.hero_from_icon(game_id).await).is_some()
        {
            outcome.hero_updated = true;
        }
        if !prefer_sgdb && has_key && !(outcome.icon_updated && outcome.hero_updated) {
            let (icon, hero) = (!outcome.icon_updated, !outcome.hero_updated);
            self.try_sgdb(game_id, &mut outcome, icon, hero).await;
        }
        Ok(outcome)
    }

    /// [`populate_new_game`](Self::populate_new_game) as a background task, on the current tokio
    /// runtime. Its result and any failure are logged only: the add-game call has already
    /// returned the game.
    pub fn spawn_populate_new_game(&self, game_id: GameId, hint: Option<IconHint>) {
        let assets = self.clone();
        tokio::spawn(async move {
            match assets.populate_new_game(game_id, hint.as_ref()).await {
                Ok(outcome) => tracing::debug!(game_id = %game_id, ?outcome, "new game populated"),
                Err(error) => tracing::info!(code = %error.code(), "no images for the new game"),
            }
        });
    }

    async fn store_icon_source(&self, game_id: GameId, source: &IconSource) -> CoreResult<()> {
        let updated = sqlx::query(
            "UPDATE game SET icon_source = ?2, updated_at = ?3 WHERE id = ?1 AND is_deleted = 0",
        )
        .bind(game_id)
        .bind(source.to_stored())
        .bind(db::now())
        .execute(&self.inner.pool)
        .await?
        .rows_affected();
        if updated == 0 {
            return Err(CoreError::not_found(Entity::Game, game_id));
        }
        Ok(())
    }

    async fn try_sgdb(
        &self,
        game_id: GameId,
        outcome: &mut RefreshOutcome,
        icon: bool,
        hero: bool,
    ) {
        let kinds: Vec<ImageKind> = [(icon, ImageKind::Icon), (hero, ImageKind::Hero)]
            .into_iter()
            .filter_map(|(want, kind)| want.then_some(kind))
            .collect();
        if let Some(got) = log_skip(
            "images from SteamGridDB",
            self.sgdb_images(game_id, &kinds).await,
        ) {
            outcome.icon_updated |= got.icon_updated;
            outcome.hero_updated |= got.hero_updated;
        }
    }

    /// Decodes an image file the user picked and stores it as the game's `kind` image
    /// (`assets_set_custom_via_picker`; the shell opens the picker and passes its result).
    ///
    /// # Errors
    ///
    /// - `game.not_found` if the game does not exist or is deleted
    /// - `validation.invalid` (field `path`) if the path fails the text checks or the file cannot
    ///   be opened
    /// - `assets.invalid_image` for a file over 20 MiB, in another format, damaged, or larger than
    ///   the decoder limits
    pub async fn set_custom_from_file(
        &self,
        game_id: GameId,
        kind: ImageKind,
        path: &str,
    ) -> CoreResult<()> {
        let _lock = self.inner.locks.lock(game_id).await;
        self.game_row(game_id).await?;
        let path = path.to_owned();
        let png = blocking(move || {
            let bytes = local::read_image_file(&path)?;
            decode::prepare(&bytes, Format::ALL, kind)
        })
        .await?;
        self.save(game_id, kind, png).await
    }

    /// Removes the game's `kind` image (`assets_clear`). The UI then shows its default: the initial
    /// tile for an icon, the theme's card background for a hero.
    ///
    /// # Errors
    ///
    /// `game.not_found` if the game does not exist or is deleted.
    pub async fn clear(&self, game_id: GameId, kind: ImageKind) -> CoreResult<()> {
        let _lock = self.inner.locks.lock(game_id).await;
        let sql = match kind {
            ImageKind::Icon => {
                "UPDATE game SET icon_path = NULL, updated_at = ?2 WHERE id = ?1 AND is_deleted = 0"
            }
            ImageKind::Hero => {
                "UPDATE game SET hero_path = NULL, updated_at = ?2 WHERE id = ?1 AND is_deleted = 0"
            }
        };
        let updated = sqlx::query(sql)
            .bind(game_id)
            .bind(db::now())
            .execute(&self.inner.pool)
            .await?
            .rows_affected();
        if updated == 0 {
            return Err(CoreError::not_found(Entity::Game, game_id));
        }
        self.prune_to_database(game_id, kind).await;
        tracing::debug!(game_id = %game_id, kind = kind.as_str(), "image removed");
        self.inner.events.emit(AssetsChanged { game_id });
        Ok(())
    }

    /// The cloud proxy, when the account is `active` and its server has the proxy on.
    async fn proxy_source(&self) -> Option<CloudSgdb> {
        self.inner
            .cloud
            .sgdb_proxy_on()
            .await
            .then(|| CloudSgdb::new(self.inner.cloud.clone()))
    }

    /// What to do after the cloud proxy failed: `Ok` falls back to the user's own key, `Err` is
    /// the answer. A proxy that fails for a reason the key may not have (no answer, a server
    /// error, busy, off) falls back when there is a key ([ADR 0046]).
    ///
    /// [ADR 0046]: ../../../docs/decisions/0046-sgdb-proxy-search-and-game-lookup-in-m6.md
    async fn after_proxy_error(&self, error: SgdbError) -> CoreResult<()> {
        if matches!(error, SgdbError::NotFound | SgdbError::InvalidInput { .. })
            || !matches!(self.inner.secrets.sgdb_api_key().await, Ok(Some(_)))
        {
            return Err(error.into());
        }
        tracing::info!(
            code = error.code(),
            "the cloud SGDB proxy failed; using the own key"
        );
        Ok(())
    }

    /// Searches SteamGridDB by name (`assets_sgdb_search`), for the user to pick the game's
    /// identity. At most [`MAX_SGDB_CANDIDATES`] results, in SGDB's order. The search goes
    /// through the cloud proxy first, then the user's key ([ADR 0046]).
    ///
    /// # Errors
    ///
    /// `sgdb.no_key` without a proxy and without an API key; `sgdb.invalid_input` for an empty
    /// term, one over 100 characters or one with control characters; any other `sgdb.*` code.
    ///
    /// [ADR 0046]: ../../../docs/decisions/0046-sgdb-proxy-search-and-game-lookup-in-m6.md
    pub async fn sgdb_search(&self, query: &str) -> CoreResult<Vec<SgdbCandidate>> {
        let found = match self.proxy_source().await {
            Some(proxy) => match proxy.search(query).await {
                Ok(games) => Some(games),
                Err(error) => {
                    self.after_proxy_error(error).await?;
                    None
                }
            },
            None => None,
        };
        let games = match found {
            Some(games) => games,
            None => self.sgdb_source().await?.search(query).await?,
        };
        Ok(games
            .into_iter()
            .take(MAX_SGDB_CANDIDATES)
            .map(candidate)
            .collect())
    }

    /// Looks up a game by its SGDB ID, in the order of [`sgdb_search`](Self::sgdb_search): the
    /// cloud proxy, then the user's own key, then none.
    ///
    /// # Errors
    ///
    /// As [`sgdb_search`](Self::sgdb_search); `sgdb.not_found` for an ID that SGDB does not know.
    pub async fn sgdb_game(&self, id: u64) -> CoreResult<SgdbCandidate> {
        let found = match self.proxy_source().await {
            Some(proxy) => match proxy.game(id).await {
                Ok(game) => Some(game),
                Err(error) => {
                    self.after_proxy_error(error).await?;
                    None
                }
            },
            None => None,
        };
        let game = match found {
            Some(game) => game,
            None => self.sgdb_source().await?.game(id).await?,
        };
        Ok(candidate(game))
    }

    /// Sets or removes the game's SteamGridDB ID (`assets_set_sgdb_id`), from the user's explicit
    /// pick. It is the game's identity for shared stats later ([ADR 0005]): the UI warns that a
    /// wrong pick attaches the game to the wrong stats. Images are not fetched here; the UI calls
    /// `assets_refresh` afterwards if it wants them. Emits `games-changed`.
    ///
    /// When the ID changes and the game is mapped for a cloud account that takes changes, the
    /// same transaction writes `game.resolve` to the sync outbox, so the server remaps the game
    /// ([ADR 0045] § When the desktop resolves). An unmapped game gets no row.
    ///
    /// [ADR 0005]: ../../../docs/decisions/0005-sgdb-game-identity.md
    /// [ADR 0045]: ../../../docs/decisions/0045-game-identity-and-mapping.md
    ///
    /// # Errors
    ///
    /// - `validation.invalid` (field `sgdb_id`) for 0 or a value above 2^63 − 1
    /// - `game.not_found` if the game does not exist or is deleted
    /// - `game.conflict` if another game (also a deleted one) has this ID; `details.id` names it
    pub async fn set_sgdb_id(&self, game_id: GameId, sgdb_id: Option<u64>) -> CoreResult<()> {
        let value = sgdb_id
            .map(|id| {
                i64::try_from(id)
                    .ok()
                    .filter(|id| *id > 0)
                    .ok_or_else(|| CoreError::invalid_field("sgdb_id", "Not a SteamGridDB game ID"))
            })
            .transpose()?;
        crate::games::write_tx(&self.inner.pool, async |conn| {
            if let Some(value) = value {
                let other: Option<(GameId, String)> = sqlx::query_as(
                    "SELECT id, name FROM game WHERE sgdb_id = ?1 AND id != ?2 LIMIT 1",
                )
                .bind(value)
                .bind(game_id)
                .fetch_optional(&mut *conn)
                .await?;
                if let Some((other, name)) = other {
                    return Err(CoreError::conflict(
                        Entity::Game,
                        other,
                        format!("\"{name}\" is already this SteamGridDB game"),
                    ));
                }
            }
            let before: Option<Option<i64>> =
                sqlx::query_scalar("SELECT sgdb_id FROM game WHERE id = ?1 AND is_deleted = 0")
                    .bind(game_id)
                    .fetch_optional(&mut *conn)
                    .await?;
            let Some(before) = before else {
                return Err(CoreError::not_found(Entity::Game, game_id));
            };
            let now = db::now();
            sqlx::query("UPDATE game SET sgdb_id = ?2, updated_at = ?3 WHERE id = ?1")
                .bind(game_id)
                .bind(value)
                .bind(now)
                .execute(&mut *conn)
                .await?;
            // The game is resolved again, mapped or not, so the server (re)maps it (ADR 0045).
            if before != value {
                crate::cloud::outbox::game_sgdb_id_changed(conn, game_id, now).await?;
            }
            Ok(())
        })
        .await?;
        tracing::info!(game_id = %game_id, set = value.is_some(), "SteamGridDB ID changed");
        self.inner.events.outbox_written();
        self.inner.events.emit(GamesChanged {
            game_ids: vec![game_id],
        });
        Ok(())
    }

    /// The SGDB images of `kinds` for the game. The SGDB game is `game.sgdb_id`, or the top search
    /// result for the game's name, which is used but not stored (ADR 0020). Each kind is
    /// independent: one that fails leaves the other. Call it with the game's lock held.
    async fn sgdb_images(
        &self,
        game_id: GameId,
        kinds: &[ImageKind],
    ) -> CoreResult<RefreshOutcome> {
        let row = self.game_row(game_id).await?;
        let source = self.sgdb_source().await?;
        let sgdb_game = match row.sgdb_id.and_then(|id| u64::try_from(id).ok()) {
            Some(id) => id,
            None => {
                let term: String = row.name.chars().take(sgdb::MAX_TERM_CHARS).collect();
                source
                    .search(&term)
                    .await?
                    .first()
                    .map(|game| game.id)
                    .ok_or_else(sgdb_not_found)?
            }
        };
        let mut outcome = RefreshOutcome::default();
        let mut first_error = None;
        for &kind in kinds {
            match self.sgdb_image(&*source, sgdb_game, game_id, kind).await {
                Ok(()) => match kind {
                    ImageKind::Icon => outcome.icon_updated = true,
                    ImageKind::Hero => outcome.hero_updated = true,
                },
                Err(error) => {
                    tracing::info!(code = %error.code(), kind = kind.as_str(), "no image from SteamGridDB");
                    first_error.get_or_insert(error);
                }
            }
        }
        match first_error {
            Some(error) if outcome == RefreshOutcome::default() => Err(error),
            _ => Ok(outcome),
        }
    }

    async fn sgdb_image(
        &self,
        source: &dyn SgdbSource,
        sgdb_game: u64,
        game_id: GameId,
        kind: ImageKind,
    ) -> CoreResult<()> {
        let list = source.assets(sgdb_game, kind.sgdb()).await?;
        let best = match kind {
            ImageKind::Icon => sgdb::best_icon(&list),
            ImageKind::Hero => sgdb::best_hero(&list),
        }
        .ok_or_else(sgdb_not_found)?;
        let image = source.download(best).await?;
        let allowed: Vec<Format> = kind
            .sgdb()
            .allowed_formats()
            .iter()
            .map(|&format| Format::from(format))
            .collect();
        let png = blocking(move || decode::prepare(&image.bytes, &allowed, kind)).await?;
        self.save(game_id, kind, png).await
    }

    /// The icon of the game's stored icon hint, else of its default executable if that is
    /// confirmed ([`default_executable`](Self::default_executable)). Call it with the game's lock
    /// held. The hint comes only from a shortcut the user picked natively; no IPC command sets it.
    async fn icon_from_exe(&self, game_id: GameId) -> CoreResult<RefreshOutcome> {
        let row = self.game_row(game_id).await?;
        let mut sources: Vec<IconSource> = row
            .icon_source
            .as_deref()
            .and_then(IconSource::from_stored)
            .into_iter()
            .collect();
        match self.default_executable(game_id).await? {
            Some((target, true)) => sources.push(IconSource::File {
                path: target,
                index: 0,
            }),
            Some((_, false)) if sources.is_empty() => {
                tracing::debug!(%game_id, "not reading an unconfirmed launch target for an icon");
                return Err(CoreError::NoImage {
                    reason: "The game's program is not confirmed yet: start it once with Play, \
                             then try again",
                });
            }
            Some((_, false)) | None => {}
        }
        let png =
            blocking(move || decode::finish(local::first_icon(&sources)?, ImageKind::Icon)).await?;
        self.save(game_id, ImageKind::Icon, png).await?;
        Ok(RefreshOutcome {
            icon_updated: true,
            hero_updated: false,
        })
    }

    /// A hero made from the game's current icon. Call it with the game's lock held.
    async fn hero_from_icon(&self, game_id: GameId) -> CoreResult<RefreshOutcome> {
        let row = self.game_row(game_id).await?;
        let store = self.require_store()?;
        let path = row
            .icon_path
            .as_deref()
            .and_then(|relative| store.resolve(game_id, ImageKind::Icon, relative))
            .ok_or(CoreError::NoImage {
                reason: "The game has no icon to make a hero image from",
            })?;
        let png = blocking(move || {
            let bytes = store.read(&path)?;
            // The core wrote this file, but it is read back from disk: the same limits apply.
            let icon = decode::decode(&bytes, &[Format::Png])?;
            decode::finish(hero::generate(&icon), ImageKind::Hero)
        })
        .await?;
        self.save(game_id, ImageKind::Hero, png).await?;
        Ok(RefreshOutcome {
            icon_updated: false,
            hero_updated: true,
        })
    }

    /// Writes a PNG as the game's `kind` image, points the database at it, removes the old
    /// version and emits `assets-changed`. Call it with the game's lock held.
    async fn save(&self, game_id: GameId, kind: ImageKind, png: Vec<u8>) -> CoreResult<()> {
        let store = self.require_store()?;
        let relative = blocking(move || Ok(store.write(game_id, kind, &png)?)).await?;
        let sql = match kind {
            ImageKind::Icon => {
                "UPDATE game SET icon_path = ?2, updated_at = ?3 WHERE id = ?1 AND is_deleted = 0"
            }
            ImageKind::Hero => {
                "UPDATE game SET hero_path = ?2, updated_at = ?3 WHERE id = ?1 AND is_deleted = 0"
            }
        };
        let updated = sqlx::query(sql)
            .bind(game_id)
            .bind(&relative)
            .bind(db::now())
            .execute(&self.inner.pool)
            .await;
        // Whatever happened, the folder ends up with only the file the database names.
        self.prune_to_database(game_id, kind).await;
        if updated?.rows_affected() == 0 {
            return Err(CoreError::not_found(Entity::Game, game_id));
        }
        tracing::debug!(game_id = %game_id, kind = kind.as_str(), "image stored");
        self.inner.events.emit(AssetsChanged { game_id });
        Ok(())
    }

    /// Removes the game's `kind` files except the one the database names (deleted games too, so a
    /// restored game keeps its image). Failures are logged: an extra file costs disk space only.
    async fn prune_to_database(&self, game_id: GameId, kind: ImageKind) {
        let Some(store) = self.inner.store.clone() else {
            return;
        };
        let sql = match kind {
            ImageKind::Icon => "SELECT icon_path FROM game WHERE id = ?1",
            ImageKind::Hero => "SELECT hero_path FROM game WHERE id = ?1",
        };
        let current: Result<Option<Option<String>>, _> = sqlx::query_scalar(sql)
            .bind(game_id)
            .fetch_optional(&self.inner.pool)
            .await;
        let current = match current {
            Ok(current) => current.flatten(),
            Err(error) => {
                // Without the current name, removing could hit the file in use.
                tracing::warn!(%error, "cannot read the image path; old images stay");
                return;
            }
        };
        let keep = current
            .as_deref()
            .and_then(store::parse_relative)
            .filter(|(dir, file_kind, _)| *dir == game_id.to_string() && *file_kind == kind)
            .map(|(_, _, name)| name.to_owned());
        let result = blocking(move || Ok(store.prune(game_id, kind, keep.as_deref())?)).await;
        if let Err(error) = result {
            tracing::warn!(code = %error.code(), "cannot remove old images");
        }
    }
}

/// The value of a source that worked; a failure is logged with its code and gives `None`.
fn log_skip<T>(what: &str, result: CoreResult<T>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            tracing::info!(code = %error.code(), what, "skipped an image source");
            None
        }
    }
}

/// The UTC year of a Unix time in seconds (Howard Hinnant's `civil_from_days`).
fn candidate(game: sgdb::Game) -> SgdbCandidate {
    SgdbCandidate {
        id: game.id,
        name: game.name,
        year: game.release_date.map(year_of),
        verified: game.verified,
    }
}

fn year_of(seconds: i64) -> i32 {
    let days = seconds.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    i32::try_from(year).unwrap_or(if year < 0 { i32::MIN } else { i32::MAX })
}
