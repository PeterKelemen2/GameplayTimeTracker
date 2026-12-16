//! Picking the best icon and hero from a list.
//!
//! v2 took the first item of each list. SGDB sorts by score, but the first icon can be a 32×32
//! ICO and the first hero can have an odd aspect ratio. The rules here pick by shape and size
//! first and use the score only to break ties.

use std::cmp::Reverse;

use crate::model::{Asset, AssetKind, ImageFormat};

/// The hero size the desktop renders (desktop.md § Assets) and SGDB recommends.
const HERO_WIDTH: f64 = 1920.0;
const HERO_HEIGHT: f64 = 620.0;

/// Aspect ratios closer than this (about 2 %) count as equal, so that a 1920×620 hero does not
/// lose to a 3840×1240 one by a rounding error, or the other way round.
const ASPECT_STEP: f64 = 0.02;

/// The best icon: square before non-square, then the largest (by the shorter side), then PNG
/// before ICO (one image, no frame to choose), then the higher score, then the lower ID so the
/// choice is stable.
#[must_use]
pub fn best_icon(assets: &[Asset]) -> Option<&Asset> {
    assets
        .iter()
        .filter(|a| a.kind == AssetKind::Icon)
        .max_by_key(|a| {
            (
                a.width == a.height,
                a.width.min(a.height),
                a.format == ImageFormat::Png,
                a.score,
                Reverse(a.id),
            )
        })
}

/// The best hero: the aspect ratio closest to 1920×620 (in steps of about 2 %), then a width of
/// at least 1920 (the smallest such, as it is downscaled least), else the widest, then the higher
/// score, then the lower ID.
#[must_use]
pub fn best_hero(assets: &[Asset]) -> Option<&Asset> {
    assets
        .iter()
        .filter(|a| a.kind == AssetKind::Hero)
        .min_by_key(|a| hero_key(a))
}

/// The sort key of a hero; smaller is better.
fn hero_key(asset: &Asset) -> (u64, bool, u32, Reverse<i64>, u64) {
    let aspect = f64::from(asset.width) / f64::from(asset.height);
    let error = (aspect / (HERO_WIDTH / HERO_HEIGHT)).ln().abs();
    // A finite, non-negative number; the cast saturates.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let aspect_bucket = (error / ASPECT_STEP).round() as u64;
    // `HERO_WIDTH` is a whole number.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let target = HERO_WIDTH as u32;
    let too_small = asset.width < target;
    // Wide enough: prefer the smallest. Too small: prefer the widest.
    let size_distance = if too_small {
        target - asset.width
    } else {
        asset.width - target
    };
    (
        aspect_bucket,
        too_small,
        size_distance,
        Reverse(asset.score),
        asset.id,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(id: u64, kind: AssetKind, width: u32, height: u32) -> Asset {
        Asset {
            id,
            game_id: 1,
            kind,
            width,
            height,
            format: ImageFormat::Png,
            score: 0,
            url: String::new(),
        }
    }

    #[test]
    fn empty_lists_have_no_best() {
        assert!(best_icon(&[]).is_none());
        assert!(best_hero(&[]).is_none());
    }

    #[test]
    fn icon_prefers_large_square_png() {
        let mut ico = asset(4, AssetKind::Icon, 256, 256);
        ico.format = ImageFormat::Ico;
        let list = [
            asset(1, AssetKind::Icon, 32, 32),
            asset(2, AssetKind::Icon, 1024, 512),
            ico,
            asset(5, AssetKind::Icon, 256, 256),
            asset(6, AssetKind::Hero, 4096, 4096),
        ];
        assert_eq!(best_icon(&list).unwrap().id, 5);
    }

    #[test]
    fn icon_ties_break_on_score_then_id() {
        let mut high = asset(9, AssetKind::Icon, 512, 512);
        high.score = 5;
        let list = [asset(3, AssetKind::Icon, 512, 512), high.clone()];
        assert_eq!(best_icon(&list).unwrap().id, 9);
        let list = [
            asset(8, AssetKind::Icon, 512, 512),
            asset(3, AssetKind::Icon, 512, 512),
        ];
        assert_eq!(best_icon(&list).unwrap().id, 3);
    }

    #[test]
    fn hero_prefers_the_target_shape_and_size() {
        let list = [
            asset(1, AssetKind::Hero, 3840, 1240),
            asset(2, AssetKind::Hero, 1920, 620),
            asset(3, AssetKind::Hero, 1920, 1080),
            asset(4, AssetKind::Hero, 1600, 650),
            asset(5, AssetKind::Icon, 1920, 620),
        ];
        assert_eq!(best_hero(&list).unwrap().id, 2);
    }

    #[test]
    fn hero_shape_beats_size() {
        // 1600×650 is far off the shape; 960×310 has it.
        let list = [
            asset(1, AssetKind::Hero, 1600, 650),
            asset(2, AssetKind::Hero, 960, 310),
        ];
        assert_eq!(best_hero(&list).unwrap().id, 2);
    }

    #[test]
    fn hero_too_small_prefers_the_widest() {
        let list = [
            asset(1, AssetKind::Hero, 960, 310),
            asset(2, AssetKind::Hero, 1440, 465),
        ];
        assert_eq!(best_hero(&list).unwrap().id, 2);
    }
}
