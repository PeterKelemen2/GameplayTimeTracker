//! Theme profiles, the built-in themes, the active theme and System mode (docs/architecture/
//! desktop.md § Themes, [ADR 0017]).
//!
//! - **Validation.** Every document is validated and normalised by [`validate`] before it is
//!   stored, and again when it is read, so a row edited by hand cannot reach the UI unchecked.
//!   Theme values become CSS in the webview: see the `validate` module for the rules.
//! - **Built-in themes.** `Dark` and `Light` are embedded from `packages/ui/src/theme/builtin/` and
//!   seeded on every start ([`Themes::seed_builtins`]) under fixed ids ([`DARK_ID`], [`LIGHT_ID`]),
//!   so an upgrade rewrites them. They are read-only: an update or delete fails with
//!   `theme.read_only`. To change one, the user duplicates it.
//! - **Active theme.** `local_users.active_theme_profile_id` pins a theme. `NULL` is System mode:
//!   the built-in theme that matches the OS color scheme, which the shell reports with
//!   [`Themes::set_os_scheme`]. While the OS scheme is unknown, System shows `Dark`.
//! - **Names** are trimmed, 1 to 100 characters, with no control characters, bidi controls or line
//!   separators, and unique per user regardless of case (`theme.conflict`, with the clashing
//!   theme's id).
//! - **Caps.** At most [`MAX_CUSTOM_THEMES`] themes besides the built-in ones, so a script in the
//!   page cannot fill the database. Each document is at most 256 KiB, and normalised documents are
//!   about 1 KiB.
//! - **One transaction per change**, started with `BEGIN IMMEDIATE`, as in the games service.
//! - **Events.** [`ThemeChanged`] (`theme-changed`) is emitted after a commit that changes the
//!   active theme or the document it resolves to: a new pin or System, an edit or delete of the
//!   pinned theme, and a new OS scheme in System mode. The UI then calls `themes_active`. Other
//!   changes to the list emit nothing: only the editor shows the list, and it reloads after its own
//!   calls.
//!
//! [ADR 0017]: ../../../docs/decisions/0017-built-in-dark-and-light-themes.md

mod tokens;
mod validate;

#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{SqliteConnection, SqlitePool};
use uuid::Uuid;

pub use self::tokens::{MAX_THEME_BYTES, THEME_VERSION};
pub use self::validate::{
    ColorScheme, DocumentError, LIGHT_LUMINANCE_THRESHOLD, ThemeIssue, ThemeIssueCode, Validated,
    background_rgb, parse_hex_color, relative_luminance, scheme_of_background, validate_text,
    validate_value,
};
use crate::db;
use crate::error::{CoreError, CoreResult, Entity};
use crate::events::{EventBus, ThemeChanged};
use crate::ids::{LocalUserId, ThemeProfileId};
use crate::model::Timestamp;

/// The fixed id of the built-in `Dark` theme.
pub const DARK_ID: ThemeProfileId =
    ThemeProfileId::from_uuid(Uuid::from_u128(0x5b7b_cba4_f908_43cd_8d70_ce26_8829_76ea));
/// The fixed id of the built-in `Light` theme.
pub const LIGHT_ID: ThemeProfileId =
    ThemeProfileId::from_uuid(Uuid::from_u128(0x9f7e_c9f2_19fc_49cb_b2f2_73ca_dd70_eea3));

/// The longest theme name, in characters.
pub const MAX_THEME_NAME_CHARS: usize = 100;
/// The most themes a user can have besides the built-in ones.
pub const MAX_CUSTOM_THEMES: i64 = 500;
/// The name of an imported theme whose file gives none that can be used.
const IMPORTED_NAME: &str = "Imported theme";
/// The extension of an exported theme file, after the name: `<name>.gtt-theme.json`.
const FILE_SUFFIX: &str = ".gtt-theme";

/// One built-in theme: its fixed id, its name and its color scheme.
struct BuiltinDef {
    id: ThemeProfileId,
    name: &'static str,
    scheme: ColorScheme,
}

/// In list order.
const BUILTINS: [BuiltinDef; 2] = [
    BuiltinDef {
        id: DARK_ID,
        name: "Dark",
        scheme: ColorScheme::Dark,
    },
    BuiltinDef {
        id: LIGHT_ID,
        name: "Light",
        scheme: ColorScheme::Light,
    },
];

fn builtin_def(scheme: ColorScheme) -> &'static BuiltinDef {
    match scheme {
        ColorScheme::Dark => &BUILTINS[0],
        ColorScheme::Light => &BUILTINS[1],
    }
}

/// Whether the active theme is pinned or follows the OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    /// `active_theme_profile_id` is `NULL`: `Dark` or `Light`, following the OS.
    System,
    /// The user picked a theme.
    Pinned,
}

/// A theme in the list, without its document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ThemeSummary {
    pub id: ThemeProfileId,
    pub name: String,
    /// Built-in themes are read-only.
    pub is_builtin: bool,
    pub color_scheme: ColorScheme,
    pub created_at: Timestamp,
    pub updated_at: Option<Timestamp>,
}

/// A theme with its validated document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ThemeProfile {
    pub id: ThemeProfileId,
    pub name: String,
    pub is_builtin: bool,
    pub color_scheme: ColorScheme,
    /// A complete, valid document (desktop.md § Themes): `{ version, colors, shape, effects,
    /// motion }` with every token and nothing else.
    pub document: Value,
    pub created_at: Timestamp,
    pub updated_at: Option<Timestamp>,
}

/// The theme the app shows now (`themes_active`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ActiveTheme {
    pub mode: ThemeMode,
    /// The pinned theme, or `None` in System mode.
    pub selected_id: Option<ThemeProfileId>,
    /// The theme that is shown: the pinned one, or in System mode `Dark` or `Light`.
    pub resolved_id: ThemeProfileId,
    pub name: String,
    pub color_scheme: ColorScheme,
    /// The resolved theme's validated document.
    pub document: Value,
}

impl ActiveTheme {
    /// The document's background as `[r, g, b]`, for the native window.
    #[must_use]
    pub fn background_rgb(&self) -> [u8; 3] {
        background_rgb(&self.document)
    }
}

/// What `themes_update` may change. `None` leaves a field as it is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ThemePatch {
    #[serde(default)]
    pub name: Option<String>,
    /// A new document; validated like one for `themes_create`.
    #[serde(default)]
    pub document: Option<Value>,
}

/// The result of [`Themes::import_file`]: the new theme, and what the validator had to repair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ImportedTheme {
    pub profile: ThemeProfile,
    pub issues: Vec<ThemeIssue>,
}

/// A row of `theme_profile`.
#[derive(Debug, sqlx::FromRow)]
struct Row {
    id: ThemeProfileId,
    name: String,
    is_builtin: bool,
    settings: String,
    created_at: Timestamp,
    updated_at: Option<Timestamp>,
}

/// The select of a [`Row`]. A macro, so that `concat!` can add the `WHERE` terms of each query.
macro_rules! select_row {
    () => {
        "SELECT id, name, is_builtin, settings, created_at, updated_at FROM theme_profile"
    };
}

/// A stored document, validated again. A row that does not validate any more (edited by hand, or
/// written by a newer version) reads as `Dark`, and the problem goes to the log.
pub(crate) fn stored_document(id: ThemeProfileId, settings: &str) -> Validated {
    match validate_text(settings.as_bytes()) {
        Ok(validated) => {
            if !validated.issues.is_empty() {
                tracing::warn!(%id, issues = validated.issues.len(), "a stored theme needed repairs");
            }
            validated
        }
        Err(error) => {
            tracing::warn!(%id, ?error, "a stored theme cannot be read; showing Dark");
            Validated {
                document: validate::builtin(ColorScheme::Dark).clone(),
                color_scheme: ColorScheme::Dark,
                issues: Vec::new(),
                name: None,
            }
        }
    }
}

impl Row {
    fn into_profile(self) -> ThemeProfile {
        let validated = stored_document(self.id, &self.settings);
        ThemeProfile {
            id: self.id,
            name: self.name,
            is_builtin: self.is_builtin,
            color_scheme: validated.color_scheme,
            document: validated.document,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

/// The text to store for a validated document: compact JSON.
pub(crate) fn document_text(document: &Value) -> CoreResult<String> {
    serde_json::to_string(document).map_err(|e| CoreError::Internal {
        detail: e.to_string(),
    })
}

/// The bidi controls: marks, embeddings, overrides and isolates. They reorder the text around
/// them, so a name could look like another one.
const fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// A theme name, checked like a game name: 1 to [`MAX_THEME_NAME_CHARS`] characters after
/// trimming, and no control characters, bidi controls or line separators. Other format
/// characters (the zero-width joiner of emoji sequences) are allowed. Returns the trimmed name.
pub(crate) fn checked_name(value: &str) -> CoreResult<String> {
    let name = value.trim();
    let chars = name.chars().count();
    if chars == 0 || chars > MAX_THEME_NAME_CHARS {
        return Err(CoreError::invalid_field(
            "name",
            format!("The name must have 1 to {MAX_THEME_NAME_CHARS} characters"),
        ));
    }
    if name
        .chars()
        .any(|c| c.is_control() || is_bidi_control(c) || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(CoreError::invalid_field(
            "name",
            "Control characters, text-direction characters and line separators are not allowed",
        ));
    }
    Ok(name.to_owned())
}

/// The key two names clash on.
pub(crate) fn name_key(name: &str) -> String {
    name.to_lowercase()
}

/// Every theme name of the user, by [`name_key`], with its id.
async fn names_in(
    conn: &mut SqliteConnection,
    user: LocalUserId,
) -> CoreResult<Vec<(ThemeProfileId, String)>> {
    let rows: Vec<(ThemeProfileId, String)> =
        sqlx::query_as("SELECT id, name FROM theme_profile WHERE local_user_id = ?1")
            .bind(user)
            .fetch_all(conn)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name)| (id, name_key(&name)))
        .collect())
}

/// Fails with `theme.conflict` if another theme of the user (not `except`) has the name.
async fn reject_taken_name(
    conn: &mut SqliteConnection,
    user: LocalUserId,
    name: &str,
    except: Option<ThemeProfileId>,
) -> CoreResult<()> {
    let key = name_key(name);
    let clash = names_in(conn, user)
        .await?
        .into_iter()
        .find(|(id, other)| Some(*id) != except && *other == key);
    match clash {
        Some((id, _)) => Err(CoreError::conflict(
            Entity::Theme,
            id,
            format!("A theme named \"{name}\" already exists"),
        )),
        None => Ok(()),
    }
}

/// `<stem><tag>`, or `<stem><tag> (2)`, `<stem><tag> (3)`, … : the first that no theme of the user
/// has. The stem is cut so that the result fits [`MAX_THEME_NAME_CHARS`]; the tag (such as
/// " (copy)") is kept.
async fn free_name(
    conn: &mut SqliteConnection,
    user: LocalUserId,
    stem: &str,
    tag: &str,
) -> CoreResult<String> {
    let taken: HashSet<String> = names_in(conn, user)
        .await?
        .into_iter()
        .map(|(_, key)| key)
        .collect();
    let fit = |number: &str| {
        let suffix = format!("{tag}{number}");
        let room = MAX_THEME_NAME_CHARS.saturating_sub(suffix.chars().count());
        let cut: String = stem.chars().take(room).collect();
        format!("{}{suffix}", cut.trim_end())
    };
    let first = fit("");
    if !taken.contains(&name_key(&first)) {
        return Ok(first);
    }
    // There are at most MAX_CUSTOM_THEMES + 2 names, so one of these is free.
    for n in 2..=MAX_CUSTOM_THEMES + 3 {
        let candidate = fit(&format!(" ({n})"));
        if !taken.contains(&name_key(&candidate)) {
            return Ok(candidate);
        }
    }
    Err(CoreError::Internal {
        detail: "no free theme name".to_owned(),
    })
}

/// Fails with `validation.invalid` when the user has [`MAX_CUSTOM_THEMES`] custom themes.
async fn reject_over_cap(conn: &mut SqliteConnection, user: LocalUserId) -> CoreResult<()> {
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM theme_profile WHERE local_user_id = ?1 AND is_builtin = 0",
    )
    .bind(user)
    .fetch_one(conn)
    .await?;
    if count >= MAX_CUSTOM_THEMES {
        return Err(CoreError::invalid(format!(
            "There can be at most {MAX_CUSTOM_THEMES} themes. Delete one first."
        )));
    }
    Ok(())
}

async fn load_row(
    conn: &mut SqliteConnection,
    user: LocalUserId,
    id: ThemeProfileId,
) -> CoreResult<Row> {
    sqlx::query_as(concat!(
        select_row!(),
        " WHERE id = ?1 AND local_user_id = ?2"
    ))
    .bind(id)
    .bind(user)
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| CoreError::not_found(Entity::Theme, id))
}

fn read_only(id: ThemeProfileId) -> CoreError {
    CoreError::ReadOnly {
        entity: Entity::Theme,
        id: id.to_string(),
        message: "Built-in themes cannot be changed or deleted. Duplicate the theme to change it."
            .to_owned(),
    }
}

async fn pinned_in(
    conn: &mut SqliteConnection,
    user: LocalUserId,
) -> CoreResult<Option<ThemeProfileId>> {
    let pinned: Option<Option<ThemeProfileId>> =
        sqlx::query_scalar("SELECT active_theme_profile_id FROM local_users WHERE id = ?1")
            .bind(user)
            .fetch_optional(conn)
            .await?;
    Ok(pinned.flatten())
}

async fn insert(
    conn: &mut SqliteConnection,
    user: LocalUserId,
    name: &str,
    document: &Value,
) -> CoreResult<ThemeProfileId> {
    let id = ThemeProfileId::generate();
    let now = db::now();
    sqlx::query(
        "INSERT INTO theme_profile (id, local_user_id, name, is_builtin, settings, created_at, updated_at)
         VALUES (?1, ?2, ?3, 0, ?4, ?5, ?5)",
    )
    .bind(id)
    .bind(user)
    .bind(name)
    .bind(document_text(document)?)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(id)
}

/// Runs `body` in a `BEGIN IMMEDIATE` transaction, and finishes the rollback before an error
/// returns (see `games::in_transaction` for why).
async fn write_tx<T>(
    pool: &SqlitePool,
    body: impl AsyncFnOnce(&mut SqliteConnection) -> CoreResult<T>,
) -> CoreResult<T> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    match body(&mut tx).await {
        Ok(value) => {
            tx.commit().await?;
            Ok(value)
        }
        Err(error) => {
            if let Err(rollback_error) = tx.rollback().await {
                tracing::warn!(error = %rollback_error, "rollback failed");
            }
            Err(error)
        }
    }
}

/// Seeds or rewrites the built-in themes for `user`, in one transaction. Runs on every start
/// ([`crate::Core`]), so an upgrade that changes a built-in document or name takes effect.
///
/// - A custom theme that has a built-in theme's name (possible only if a later version adds a
///   built-in theme) is renamed to a free name first.
/// - A row that is marked built-in but is no built-in theme any more becomes a custom theme, so the
///   user can change or delete it.
/// - A row that is already current is not written.
pub(crate) async fn seed_builtins(pool: &SqlitePool, user: LocalUserId) -> CoreResult<()> {
    let now = db::now();
    write_tx(pool, async |conn| {
        sqlx::query(
            "UPDATE theme_profile SET is_builtin = 0 WHERE is_builtin = 1 AND id NOT IN (?1, ?2)",
        )
        .bind(DARK_ID)
        .bind(LIGHT_ID)
        .execute(&mut *conn)
        .await?;
        for def in &BUILTINS {
            let key = name_key(def.name);
            let clashes: Vec<ThemeProfileId> = names_in(conn, user)
                .await?
                .into_iter()
                .filter(|(id, name)| *id != def.id && *name == key)
                .map(|(id, _)| id)
                .collect();
            for id in clashes {
                let name = free_name(conn, user, def.name, " (custom)").await?;
                tracing::info!(%id, "renamed a custom theme that has a built-in theme's name");
                sqlx::query("UPDATE theme_profile SET name = ?1, updated_at = ?2 WHERE id = ?3")
                    .bind(name)
                    .bind(now)
                    .bind(id)
                    .execute(&mut *conn)
                    .await?;
            }
            let settings = document_text(validate::builtin(def.scheme))?;
            sqlx::query(
                "INSERT INTO theme_profile
                     (id, local_user_id, name, is_builtin, settings, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 1, ?4, ?5, ?5)
                 ON CONFLICT (id) DO UPDATE SET
                     local_user_id = excluded.local_user_id,
                     name = excluded.name,
                     is_builtin = 1,
                     settings = excluded.settings,
                     updated_at = excluded.updated_at
                 WHERE theme_profile.local_user_id IS NOT excluded.local_user_id
                    OR theme_profile.name IS NOT excluded.name
                    OR theme_profile.is_builtin = 0
                    OR theme_profile.settings IS NOT excluded.settings",
            )
            .bind(def.id)
            .bind(user)
            .bind(def.name)
            .bind(settings)
            .bind(now)
            .execute(&mut *conn)
            .await?;
        }
        Ok(())
    })
    .await
}

/// The themes service. Cheap to clone; clones share the OS color scheme.
#[derive(Debug, Clone)]
pub struct Themes {
    pool: SqlitePool,
    local_user_id: LocalUserId,
    events: EventBus,
    /// The OS color scheme, as the shell last reported it. Not stored: the shell reports it on
    /// every start.
    os_scheme: Arc<Mutex<Option<ColorScheme>>>,
}

impl Themes {
    pub(crate) fn new(pool: SqlitePool, local_user_id: LocalUserId, events: EventBus) -> Self {
        Self {
            pool,
            local_user_id,
            events,
            os_scheme: Arc::default(),
        }
    }

    /// Every theme of the user: the built-in ones first (`Dark`, `Light`), then the others by name
    /// without regard to case (`themes_list`).
    pub async fn list(&self) -> CoreResult<Vec<ThemeSummary>> {
        let rows: Vec<Row> = sqlx::query_as(concat!(select_row!(), " WHERE local_user_id = ?1"))
            .bind(self.local_user_id)
            .fetch_all(&self.pool)
            .await?;
        let mut themes: Vec<ThemeSummary> = rows
            .into_iter()
            .map(|row| {
                let color_scheme = stored_document(row.id, &row.settings).color_scheme;
                ThemeSummary {
                    id: row.id,
                    name: row.name,
                    is_builtin: row.is_builtin,
                    color_scheme,
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                }
            })
            .collect();
        themes.sort_by_cached_key(|theme| {
            let builtin_rank = BUILTINS
                .iter()
                .position(|def| def.id == theme.id)
                .unwrap_or(BUILTINS.len());
            (builtin_rank, theme.name.to_lowercase(), theme.id)
        });
        Ok(themes)
    }

    /// One theme with its validated document (`themes_get`).
    ///
    /// # Errors
    ///
    /// `theme.not_found` if the user has no such theme.
    pub async fn get(&self, id: ThemeProfileId) -> CoreResult<ThemeProfile> {
        let mut conn = self.pool.acquire().await?;
        Ok(load_row(&mut conn, self.local_user_id, id)
            .await?
            .into_profile())
    }

    /// The OS color scheme as last reported, or `None` while unknown.
    #[must_use]
    pub fn os_scheme(&self) -> Option<ColorScheme> {
        *self
            .os_scheme
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The built-in theme that System mode shows now.
    fn system_theme(&self) -> ActiveTheme {
        let def = builtin_def(self.os_scheme().unwrap_or(ColorScheme::Dark));
        ActiveTheme {
            mode: ThemeMode::System,
            selected_id: None,
            resolved_id: def.id,
            name: def.name.to_owned(),
            color_scheme: def.scheme,
            document: validate::builtin(def.scheme).clone(),
        }
    }

    /// The theme the app shows now (`themes_active`). A pinned theme that no longer exists counts
    /// as System mode (the foreign key sets it to `NULL` on delete, so this is only a safeguard).
    pub async fn active(&self) -> CoreResult<ActiveTheme> {
        let mut conn = self.pool.acquire().await?;
        let Some(pinned) = pinned_in(&mut conn, self.local_user_id).await? else {
            return Ok(self.system_theme());
        };
        match load_row(&mut conn, self.local_user_id, pinned).await {
            Ok(row) => {
                let profile = row.into_profile();
                Ok(ActiveTheme {
                    mode: ThemeMode::Pinned,
                    selected_id: Some(profile.id),
                    resolved_id: profile.id,
                    name: profile.name,
                    color_scheme: profile.color_scheme,
                    document: profile.document,
                })
            }
            Err(CoreError::NotFound { .. }) => {
                tracing::warn!(%pinned, "the pinned theme is missing; using System mode");
                Ok(self.system_theme())
            }
            Err(error) => Err(error),
        }
    }

    /// Emits `theme-changed` with the active theme as it is now. Call it after the commit.
    pub(crate) async fn emit_changed(&self) {
        match self.active().await {
            Ok(active) => self.events.emit(ThemeChanged {
                mode: active.mode,
                resolved_id: active.resolved_id,
                color_scheme: active.color_scheme,
            }),
            Err(error) => {
                tracing::warn!(code = %error.code(), %error, "cannot read the active theme");
            }
        }
    }

    /// Pins a theme, or with `None` returns to System mode (`themes_set_active`). Emits
    /// `theme-changed` when the selection changes.
    ///
    /// # Errors
    ///
    /// `theme.not_found` if the user has no such theme.
    pub async fn set_active(&self, id: Option<ThemeProfileId>) -> CoreResult<()> {
        let user = self.local_user_id;
        let changed = write_tx(&self.pool, async |conn| {
            if let Some(id) = id {
                load_row(conn, user, id).await?;
            }
            let before = pinned_in(conn, user).await?;
            sqlx::query("UPDATE local_users SET active_theme_profile_id = ?1 WHERE id = ?2")
                .bind(id)
                .bind(user)
                .execute(&mut *conn)
                .await?;
            Ok(before != id)
        })
        .await?;
        if changed {
            self.emit_changed().await;
        }
        Ok(())
    }

    /// Records the OS color scheme (`None` when the OS does not say). The shell calls it on start
    /// and whenever the OS setting changes. In System mode a change emits `theme-changed`.
    pub async fn set_os_scheme(&self, scheme: Option<ColorScheme>) -> CoreResult<()> {
        let before = {
            let mut current = self
                .os_scheme
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            std::mem::replace(&mut *current, scheme)
        };
        // System shows Dark for an unknown scheme, so None and Dark look the same.
        let shown = |s: Option<ColorScheme>| s.unwrap_or(ColorScheme::Dark);
        if shown(before) == shown(scheme) {
            return Ok(());
        }
        let mut conn = self.pool.acquire().await?;
        let pinned = pinned_in(&mut conn, self.local_user_id).await?;
        drop(conn);
        if pinned.is_none() {
            self.emit_changed().await;
        }
        Ok(())
    }

    /// Creates a theme from a document (`themes_create`). The document is validated and
    /// normalised; missing or invalid values come from the built-in theme with its color scheme.
    ///
    /// # Errors
    ///
    /// - `validation.invalid` (field `name` or `document`) for a bad name, or a document that
    ///   cannot be used (too large, not an object, an unsupported version); also when the user has
    ///   [`MAX_CUSTOM_THEMES`] themes
    /// - `theme.conflict` if the name is taken
    pub async fn create(&self, name: &str, document: &Value) -> CoreResult<ThemeProfile> {
        let name = checked_name(name)?;
        let validated = validate_value(document)?;
        let user = self.local_user_id;
        let id = write_tx(&self.pool, async |conn| {
            reject_over_cap(conn, user).await?;
            reject_taken_name(conn, user, &name, None).await?;
            insert(conn, user, &name, &validated.document).await
        })
        .await?;
        self.get(id).await
    }

    /// Changes a custom theme's name, document or both (`themes_update`). Emits `theme-changed`
    /// when the theme is the pinned one.
    ///
    /// # Errors
    ///
    /// - `theme.not_found`, `theme.read_only` for a built-in theme
    /// - as [`create`](Self::create) for the name and the document
    pub async fn update(&self, id: ThemeProfileId, patch: ThemePatch) -> CoreResult<ThemeProfile> {
        let name = patch.name.as_deref().map(checked_name).transpose()?;
        let document = patch
            .document
            .as_ref()
            .map(validate_value)
            .transpose()?
            .map(|validated| document_text(&validated.document))
            .transpose()?;
        let user = self.local_user_id;
        let (profile, pinned) = write_tx(&self.pool, async |conn| {
            let row = load_row(conn, user, id).await?;
            if row.is_builtin {
                return Err(read_only(id));
            }
            if let Some(name) = &name {
                reject_taken_name(conn, user, name, Some(id)).await?;
            }
            sqlx::query(
                "UPDATE theme_profile
                 SET name = coalesce(?1, name), settings = coalesce(?2, settings), updated_at = ?3
                 WHERE id = ?4",
            )
            .bind(name.as_deref())
            .bind(document.as_deref())
            .bind(db::now())
            .bind(id)
            .execute(&mut *conn)
            .await?;
            let profile = load_row(conn, user, id).await?.into_profile();
            Ok((profile, pinned_in(conn, user).await?))
        })
        .await?;
        if pinned == Some(id) {
            self.emit_changed().await;
        }
        Ok(profile)
    }

    /// Copies a theme, built-in or not, as a new custom theme (`themes_duplicate`). Without a name,
    /// the copy is called "`<name>` (copy)", or "`<name>` (copy) (2)" and so on when that is taken.
    ///
    /// # Errors
    ///
    /// `theme.not_found`; as [`create`](Self::create) for the name and the cap.
    pub async fn duplicate(
        &self,
        id: ThemeProfileId,
        name: Option<&str>,
    ) -> CoreResult<ThemeProfile> {
        let name = name.map(checked_name).transpose()?;
        let user = self.local_user_id;
        let id = write_tx(&self.pool, async |conn| {
            let source = load_row(conn, user, id).await?;
            reject_over_cap(conn, user).await?;
            let name = match name {
                Some(name) => {
                    reject_taken_name(conn, user, &name, None).await?;
                    name
                }
                None => free_name(conn, user, &source.name, " (copy)").await?,
            };
            let document = stored_document(source.id, &source.settings).document;
            insert(conn, user, &name, &document).await
        })
        .await?;
        self.get(id).await
    }

    /// Deletes a custom theme (`themes_delete`). Deleting the pinned theme returns to System mode
    /// and emits `theme-changed`.
    ///
    /// # Errors
    ///
    /// `theme.not_found`, or `theme.read_only` for a built-in theme.
    pub async fn delete(&self, id: ThemeProfileId) -> CoreResult<()> {
        let user = self.local_user_id;
        let was_pinned = write_tx(&self.pool, async |conn| {
            let row = load_row(conn, user, id).await?;
            if row.is_builtin {
                return Err(read_only(id));
            }
            let was_pinned = pinned_in(conn, user).await? == Some(id);
            if was_pinned {
                sqlx::query("UPDATE local_users SET active_theme_profile_id = NULL WHERE id = ?1")
                    .bind(user)
                    .execute(&mut *conn)
                    .await?;
            }
            sqlx::query("DELETE FROM theme_profile WHERE id = ?1")
                .bind(id)
                .execute(&mut *conn)
                .await?;
            Ok(was_pinned)
        })
        .await?;
        if was_pinned {
            self.emit_changed().await;
        }
        Ok(())
    }

    /// Imports a theme file as a new custom theme. For the shell, with a path from a native picker
    /// ([ADR 0014]); never with a path from the webview.
    ///
    /// Reads at most [`MAX_THEME_BYTES`] + 1 bytes, so a huge file costs no more than that, and
    /// refuses anything that is not a regular file (a FIFO would block the read). The name comes
    /// from the file's `name`, or from the file name without `.gtt-theme.json`, or is
    /// "Imported theme"; a number is added when it is taken.
    ///
    /// [ADR 0014]: ../../../docs/decisions/0014-file-paths-from-native-pickers.md
    ///
    /// # Errors
    ///
    /// - `validation.invalid` (field `file`) if the file is not a regular file or is larger than
    ///   256 KiB; (field `document`) if it is not a usable theme; also at the cap
    /// - `internal.io` if it cannot be read
    pub async fn import_file(&self, path: &Path) -> CoreResult<ImportedTheme> {
        tracing::debug!(path = %path.display(), "importing a theme");
        let owned = path.to_owned();
        let bytes = tokio::task::spawn_blocking(move || read_theme_file(&owned))
            .await
            .map_err(|e| CoreError::Internal {
                detail: e.to_string(),
            })??;
        let validated = validate_text(&bytes)?;
        let from_file = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.strip_suffix(".json").unwrap_or(n))
            .map(|n| n.strip_suffix(FILE_SUFFIX).unwrap_or(n));
        let base = [validated.name.as_deref(), from_file]
            .into_iter()
            .flatten()
            .find_map(|candidate| checked_name(candidate).ok())
            .unwrap_or_else(|| IMPORTED_NAME.to_owned());
        let user = self.local_user_id;
        let id = write_tx(&self.pool, async |conn| {
            reject_over_cap(conn, user).await?;
            let name = free_name(conn, user, &base, "").await?;
            insert(conn, user, &name, &validated.document).await
        })
        .await?;
        Ok(ImportedTheme {
            profile: self.get(id).await?,
            issues: validated.issues,
        })
    }

    /// A theme as the text of a `.gtt-theme.json` file: pretty JSON with its name and its
    /// validated document. Theme documents hold only token values, so the file has no paths and
    /// no secrets.
    ///
    /// # Errors
    ///
    /// `theme.not_found`.
    pub async fn export_document(&self, id: ThemeProfileId) -> CoreResult<String> {
        #[derive(Serialize)]
        struct File<'a> {
            name: &'a str,
            #[serde(flatten)]
            document: &'a Value,
        }
        let profile = self.get(id).await?;
        let mut text = serde_json::to_string_pretty(&File {
            name: &profile.name,
            document: &profile.document,
        })
        .map_err(|e| CoreError::Internal {
            detail: e.to_string(),
        })?;
        text.push('\n');
        Ok(text)
    }
}

/// Reads a theme file for [`Themes::import_file`]. Blocking.
fn read_theme_file(path: &Path) -> CoreResult<Vec<u8>> {
    let not_a_file = || CoreError::invalid_field("file", "The theme file is not a regular file");
    // Checked before `open`, so a device node or a FIFO is never opened.
    if !std::fs::metadata(path)?.is_file() {
        return Err(not_a_file());
    }
    // Opened without blocking and checked again on the handle: a path swapped for a FIFO after
    // the check above opens at once and is refused here, instead of hanging the import.
    let file = crate::shortcuts::open_for_reading(path)?;
    if !file.metadata()?.is_file() {
        return Err(not_a_file());
    }
    let mut bytes = Vec::new();
    // One byte past the limit is enough to know the file is too large.
    file.take(MAX_THEME_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_THEME_BYTES {
        return Err(CoreError::invalid_field(
            "file",
            format!("Theme files can be at most {} KiB", MAX_THEME_BYTES / 1024),
        ));
    }
    Ok(bytes)
}

/// Why [`insert_imported_in`] did not add a theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotInserted {
    /// A theme of the user already has the name, without regard to case.
    NameTaken,
    /// The user has [`MAX_CUSTOM_THEMES`] custom themes.
    Cap,
}

/// For the v2.0.0 importer ([`crate::legacy`]): adds a custom theme in the caller's transaction.
/// `name` must have passed [`checked_name`], and `document` must be a validated document. A name
/// that is taken or the cap is not an error here: the importer lists the theme as skipped.
pub(crate) async fn insert_imported_in(
    conn: &mut SqliteConnection,
    user: LocalUserId,
    name: &str,
    document: &Value,
) -> CoreResult<Result<ThemeProfileId, NotInserted>> {
    let key = name_key(name);
    if names_in(conn, user)
        .await?
        .iter()
        .any(|(_, other)| *other == key)
    {
        return Ok(Err(NotInserted::NameTaken));
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM theme_profile WHERE local_user_id = ?1 AND is_builtin = 0",
    )
    .bind(user)
    .fetch_one(&mut *conn)
    .await?;
    if count >= MAX_CUSTOM_THEMES {
        return Ok(Err(NotInserted::Cap));
    }
    Ok(Ok(insert(conn, user, name, document).await?))
}

/// For the v2.0.0 importer: pins the theme `id` of `user` in the caller's transaction. Returns
/// whether the pin changed. The caller emits `theme-changed` after the commit
/// ([`Themes::emit_changed`]).
pub(crate) async fn pin_in(
    conn: &mut SqliteConnection,
    user: LocalUserId,
    id: ThemeProfileId,
) -> CoreResult<bool> {
    let before = pinned_in(conn, user).await?;
    sqlx::query("UPDATE local_users SET active_theme_profile_id = ?1 WHERE id = ?2")
        .bind(id)
        .bind(user)
        .execute(&mut *conn)
        .await?;
    Ok(before != Some(id))
}
