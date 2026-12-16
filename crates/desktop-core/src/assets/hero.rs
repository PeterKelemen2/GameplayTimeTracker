//! The hero image made from a game's icon (desktop.md § Assets, source 3: "Generated hero").
//!
//! [`generate`] is the one function the hero generator fills in. The pipeline around it is done:
//! `assets_refresh(game_id, "hero_from_icon")` reads the stored icon, decodes it with the limits,
//! calls [`generate`] on the blocking thread pool, scales and encodes the result as PNG, and stores
//! it as the game's hero, with the same locking and events as every other image.

use image::RgbaImage;

use crate::error::{CoreError, CoreResult};

/// The size of a generated hero, as SGDB recommends for heroes.
pub const HERO_WIDTH: u32 = 1920;
/// See [`HERO_WIDTH`].
pub const HERO_HEIGHT: u32 = 620;

/// Makes a hero banner from an icon: the icon scaled up, blurred and darkened with a gradient to
/// fill [`HERO_WIDTH`]×[`HERO_HEIGHT`], with the sharp icon drawn on top (v2's "Hero Local").
///
/// Not built yet: it fails with `assets.unsupported`, and the game keeps its current hero.
///
/// # Errors
///
/// `assets.unsupported`, until the generator exists.
pub fn generate(icon: &RgbaImage) -> CoreResult<RgbaImage> {
    let _ = icon;
    Err(CoreError::AssetsUnsupported {
        reason: "Making a hero image from the icon is not available yet",
    })
}
