//! Where the web UI files come from.
//!
//! The server reads files through [`AssetSource`]. Production uses [`Embedded`]. Tests pass an in-memory fake.

use std::borrow::Cow;

use rust_embed::RustEmbed;

/// One file of the web UI.
#[derive(Debug, Clone)]
pub struct Asset {
    pub data: Cow<'static, [u8]>,
    /// The value of the `Content-Type` header.
    pub mime: String,
}

/// A read-only set of files, looked up by their path relative to the web root, such as `assets/index-abc.js`.
pub trait AssetSource: Send + Sync + 'static {
    fn get(&self, path: &str) -> Option<Asset>;
}

/// The built web app (`apps/cloud-web/dist`).
///
/// A release build embeds the files in the binary. A debug build reads them from disk on each request, so a UI rebuild
/// needs no Rust rebuild. The folder can be missing, for example in CI jobs that do not build the web app. Every lookup
/// then finds nothing.
///
/// Path safety: a debug build canonicalises the requested path and refuses one outside the folder, but it follows a
/// symlink that points out (a known gap in rust-embed 8.14). A release build looks the path up in a static table. The
/// request handler rejects `..` and similar segments before it calls `get`, so neither case depends on rust-embed.
#[derive(RustEmbed)]
#[folder = "../../apps/cloud-web/dist"]
#[allow_missing = true]
struct WebDist;

/// The [`AssetSource`] backed by [`WebDist`].
#[derive(Debug, Clone, Copy, Default)]
pub struct Embedded;

impl AssetSource for Embedded {
    fn get(&self, path: &str) -> Option<Asset> {
        let file = WebDist::get(path)?;
        Some(Asset {
            data: file.data,
            mime: file.metadata.mimetype().to_owned(),
        })
    }
}
