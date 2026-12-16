//! SteamGridDB client, used directly by the desktop app and later by the cloud proxy.
//!
//! The crate has no Tauri dependency. It searches games, reads a game by its SGDB ID, lists icons
//! and heroes, picks the best of each ([`best_icon`], [`best_hero`]) and downloads an image. It
//! does not decode images: the caller does, with its own decoder limits.
//!
//! Callers use the [`SgdbSource`] trait, so that the desktop asset pipeline can use a fake in
//! tests, and the desktop can use the cloud proxy or the user's own key through one interface.
//! [`SgdbClient`] is the implementation that talks to SGDB itself.
//!
//! Every response is untrusted network input; [`client`] lists the rules. See
//! docs/architecture/desktop.md § Assets for the limits and the host allowlist.

pub mod client;
pub mod error;
pub mod key;
pub mod model;
pub mod select;

#[cfg(test)]
mod client_tests;
#[cfg(test)]
mod test_server;

use std::future::Future;
use std::pin::Pin;

pub use crate::client::{CDN_HOSTS, Limits, MAX_TERM_CHARS, SgdbClient};
pub use crate::error::SgdbError;
pub use crate::key::ApiKey;
pub use crate::model::{Asset, AssetKind, DownloadedImage, Game, ImageFormat};
pub use crate::select::{best_hero, best_icon};

/// The future of an [`SgdbSource`] operation. Boxed, so that the trait works as
/// `Arc<dyn SgdbSource>`.
pub type SgdbFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, SgdbError>> + Send + 'a>>;

/// The SteamGridDB operations the app needs.
///
/// An implementation must apply the same rules as [`SgdbClient`]: lists hold only unflagged
/// items of allowed types, and a download returns at most the image cap, of an allowed format.
pub trait SgdbSource: Send + Sync {
    /// Searches games by name. See [`SgdbClient::search`].
    fn search<'a>(&'a self, term: &'a str) -> SgdbFuture<'a, Vec<Game>>;

    /// Gets a game by its SGDB ID. See [`SgdbClient::game`].
    fn game(&self, id: u64) -> SgdbFuture<'_, Game>;

    /// Lists the icons or heroes of a game. See [`SgdbClient::assets`].
    fn assets(&self, game_id: u64, kind: AssetKind) -> SgdbFuture<'_, Vec<Asset>>;

    /// Downloads the image of an asset from a list. See [`SgdbClient::download`]. The cloud proxy
    /// fetches by `asset.game_id` and `asset.id` and ignores `asset.url`.
    fn download<'a>(&'a self, asset: &'a Asset) -> SgdbFuture<'a, DownloadedImage>;
}
