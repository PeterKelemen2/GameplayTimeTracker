//! The hero image made from a game's icon (desktop.md § Assets, source 3: "Generated hero").
//!
//! [`generate`] is v2's "Hero Local" in Rust. It makes a [`HERO_WIDTH`]×[`HERO_HEIGHT`] banner:
//!
//! 1. The icon is cropped to the banner's aspect ratio (centred, so it fills the banner: "cover")
//!    and scaled to a small working size, [`WORK_WIDTH`]×[`WORK_HEIGHT`].
//! 2. It is blurred there. A blur at the full size costs many times more and looks the same once
//!    the result is scaled up.
//! 3. The result is scaled up to the banner size and darkened with a gradient: dimmer toward the
//!    bottom, where a card's text goes, and toward the left and right edges, so that light text on
//!    the banner stays readable.
//! 4. The sharp icon is drawn in the middle (it survives a centred crop of the banner, which is
//!    how the UI shows it on a narrow card). It is never scaled up past twice its own size, and it
//!    stays inside the banner with a margin.
//!
//! The function is bounded for every image the decoder can return, from 1×1 to the largest
//! decodable size, and for extreme aspect ratios such as 1×4096: it makes one pass over the icon's
//! pixels with no allocation of that size, and everything after that works at a fixed size. It
//! allocates no more than a few banners' worth of memory. It uses integer arithmetic for the
//! blur, the gradient and the compositing, so the same icon gives the same banner every time, and
//! so the same file name (the hash of the PNG): a second refresh writes no new file.
//!
//! Transparent icons are handled in premultiplied alpha, so that the colour of an invisible pixel
//! (often black) cannot darken the blurred background or leave a dark fringe on the sharp icon.
//! Whatever the icon does not cover shows a fixed dark backdrop, [`BACKDROP`].
//!
//! The pipeline around it (`assets_refresh(game_id, "hero_from_icon")`) reads the stored icon,
//! decodes it with the limits, calls [`generate`] on the blocking thread pool, encodes the result
//! as PNG, and stores it as the game's hero, with the same locking and events as every other
//! image.

use image::RgbaImage;
use image::imageops::{self, FilterType};

/// The size of a generated hero, as SGDB recommends for heroes.
pub const HERO_WIDTH: u32 = 1920;
/// See [`HERO_WIDTH`].
pub const HERO_HEIGHT: u32 = 620;

/// The size the background is blurred at: the banner divided by 8, rounded up.
const WORK_WIDTH: u32 = 240;
/// See [`WORK_WIDTH`].
const WORK_HEIGHT: u32 = 78;

/// The blur is three passes of a box blur of `2 * BLUR_RADIUS + 1` pixels at the working size,
/// which approximates a Gaussian with a sigma of about 6.5 working pixels (50 banner pixels).
const BLUR_RADIUS: usize = 6;
const BLUR_PASSES: usize = 3;

/// What shows where the icon is transparent: a dark slate. The core does not know the theme.
const BACKDROP: [u8; 3] = [34, 36, 44];

/// The icon is drawn inside this box, centred: half the banner's width and 60% of its height.
const ICON_BOX_WIDTH: u32 = HERO_WIDTH / 2;
const ICON_BOX_HEIGHT: u32 = HERO_HEIGHT * 3 / 5;
/// The most the icon is enlarged. A small icon enlarged further only looks blurry.
const MAX_ICON_ENLARGEMENT: f64 = 2.0;

/// The icon is first reduced to at most this size, twice the icon box, so that the icon that is
/// drawn is never enlarged from a reduced copy, and everything after the first pass is cheap.
const BASE_LIMIT: (u32, u32) = (ICON_BOX_WIDTH * 2, ICON_BOX_HEIGHT * 2);

/// The brightness the gradient leaves, in 1/1024: at the top of the banner, at the bottom, and at
/// the left and right edges (it comes back to full over the outer 30% on each side).
const SHADE_TOP: u32 = pct(60);
const SHADE_BOTTOM: u32 = pct(30);
const SHADE_SIDE: u32 = pct(70);
const SHADE_ONE: u32 = 1024;

const fn pct(percent: u32) -> u32 {
    SHADE_ONE * percent / 100
}

/// Makes a hero banner from an icon: the icon cropped to fill [`HERO_WIDTH`]×[`HERO_HEIGHT`],
/// blurred, darkened with a gradient, with the sharp icon drawn in the middle (v2's "Hero Local").
///
/// Every pixel of the result is opaque. The function cannot fail and never panics, for any icon:
/// an image with no pixels is treated as a fully transparent pixel. It blocks for the time of one
/// pass over the icon plus a fixed amount of work, so call it from `spawn_blocking`.
#[must_use]
pub fn generate(icon: &RgbaImage) -> RgbaImage {
    if icon.width() == 0 || icon.height() == 0 {
        return generate(&RgbaImage::new(1, 1));
    }
    // The only pass over the icon's own pixels. Everything below works on `base` (at most
    // 1920×744) or on smaller images.
    let base = reduce(icon, Rect::of(icon), BASE_LIMIT, true);
    let mut banner = background(&base);
    darken(&mut banner);
    draw_icon(&mut banner, &base, icon.dimensions());
    banner
}

// ---- the background ----------------------------------------------------------------------------

/// The blurred, enlarged background: an opaque image of [`HERO_WIDTH`]×[`HERO_HEIGHT`].
fn background(base: &RgbaImage) -> RgbaImage {
    let crop = cover_crop(base.width(), base.height());
    // `base` is already premultiplied, so the reduction only averages.
    let reduced = reduce(base, crop, (WORK_WIDTH, WORK_HEIGHT), false);
    let mut work = resize_bilinear(&reduced, WORK_WIDTH, WORK_HEIGHT);
    over_backdrop(&mut work);
    blur(&mut work);
    resize_bilinear(&work, HERO_WIDTH, HERO_HEIGHT)
}

/// The largest centred rectangle of a `width`×`height` image that has the banner's aspect ratio,
/// and at least one pixel.
fn cover_crop(width: u32, height: u32) -> Rect {
    let (w, h) = (u64::from(width), u64::from(height));
    let (banner_w, banner_h) = (u64::from(HERO_WIDTH), u64::from(HERO_HEIGHT));
    // Both results are at most the image's own side, and at least 1.
    let (crop_w, crop_h) = if w * banner_h >= h * banner_w {
        // Wider than the banner: all of the height.
        ((h * banner_w / banner_h).max(1), h)
    } else {
        (w, (w * banner_h / banner_w).max(1))
    };
    let (crop_w, crop_h) = (crop_w as u32, crop_h as u32);
    Rect {
        x: (width - crop_w) / 2,
        y: (height - crop_h) / 2,
        w: crop_w,
        h: crop_h,
    }
}

/// Lays premultiplied pixels over [`BACKDROP`], which makes the image opaque.
fn over_backdrop(image: &mut RgbaImage) {
    for pixel in image.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        pixel.0 = [
            over(r, a, BACKDROP[0]),
            over(g, a, BACKDROP[1]),
            over(b, a, BACKDROP[2]),
            255,
        ];
    }
}

/// One channel of a premultiplied `colour` with alpha `alpha`, over an opaque `below`.
fn over(colour: u8, alpha: u8, below: u8) -> u8 {
    let behind = (u32::from(255 - alpha) * u32::from(below) + 127) / 255;
    // A premultiplied colour is at most its alpha, so the sum is at most 255; the `min` is for the
    // resampled icon, where a filter can overshoot.
    (u32::from(colour) + behind).min(255) as u8
}

/// A box blur of the colour channels, [`BLUR_PASSES`] times in each direction, with the edge
/// pixels repeated. Integer arithmetic only.
fn blur(image: &mut RgbaImage) {
    let (width, height) = (image.width() as usize, image.height() as usize);
    let samples: &mut [u8] = image;
    let mut line = Vec::with_capacity(width.max(height));
    for _ in 0..BLUR_PASSES {
        for channel in 0..3 {
            for y in 0..height {
                blur_line(samples, (y * width) * 4 + channel, 4, width, &mut line);
            }
            for x in 0..width {
                blur_line(samples, x * 4 + channel, width * 4, height, &mut line);
            }
        }
    }
}

/// Blurs `len` samples that start at `start` and are `stride` apart. `line` is scratch space.
fn blur_line(samples: &mut [u8], start: usize, stride: usize, len: usize, line: &mut Vec<u32>) {
    line.clear();
    line.extend((0..len).map(|i| u32::from(samples[start + i * stride])));
    let last = len as isize - 1;
    let at = |i: isize| line[i.clamp(0, last) as usize];
    let radius = BLUR_RADIUS as isize;
    let window = 2 * BLUR_RADIUS as u32 + 1;
    let mut sum: u32 = (-radius..=radius).map(at).sum();
    for i in 0..len as isize {
        samples[start + i as usize * stride] = ((sum + window / 2) / window) as u8;
        // The sample that leaves is still in the sum, so the subtraction cannot go below zero.
        sum = sum + at(i + radius + 1) - at(i - radius);
    }
}

/// Multiplies every pixel by the gradient: one factor per row (dimmer toward the bottom) times
/// one per column (dimmer toward the edges). The banner is opaque, so the alpha stays 255.
fn darken(banner: &mut RgbaImage) {
    let (width, height) = (banner.width(), banner.height());
    let side = width * 3 / 10;
    let columns: Vec<u32> = (0..width)
        .map(|x| {
            let edge = x.min(width - 1 - x);
            if edge >= side {
                SHADE_ONE
            } else {
                SHADE_SIDE + (SHADE_ONE - SHADE_SIDE) * edge / side
            }
        })
        .collect();
    let rows: Vec<u32> = (0..height)
        .map(|y| SHADE_TOP - (SHADE_TOP - SHADE_BOTTOM) * y / (height - 1).max(1))
        .collect();
    let samples: &mut [u8] = banner;
    for (row, &shade_row) in samples.chunks_exact_mut(width as usize * 4).zip(&rows) {
        for (pixel, &shade_column) in row.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            let shade = (shade_row * shade_column + SHADE_ONE / 2) / SHADE_ONE;
            for channel in &mut pixel[..3] {
                *channel = ((u32::from(*channel) * shade + SHADE_ONE / 2) / SHADE_ONE) as u8;
            }
        }
    }
}

// ---- the sharp icon ----------------------------------------------------------------------------

/// Draws the icon in the middle of an opaque banner. `base` is the icon in premultiplied alpha,
/// possibly reduced; `source` is the icon's real size.
fn draw_icon(banner: &mut RgbaImage, base: &RgbaImage, source: (u32, u32)) {
    let (width, height) = icon_size(source.0, source.1);
    let sprite = if base.dimensions() == (width, height) {
        base.clone()
    } else {
        let mut scaled = imageops::resize(base, width, height, FilterType::Lanczos3);
        // A filter with negative lobes can push a colour above its alpha.
        for pixel in scaled.pixels_mut() {
            let alpha = pixel.0[3];
            for channel in &mut pixel.0[..3] {
                *channel = (*channel).min(alpha);
            }
        }
        scaled
    };
    let left = (HERO_WIDTH - width) / 2;
    let top = (HERO_HEIGHT - height) / 2;
    for (y, row) in sprite.rows().enumerate() {
        for (x, icon) in row.enumerate() {
            let below = banner.get_pixel_mut(left + x as u32, top + y as u32);
            let [r, g, b, a] = icon.0;
            below.0 = [
                over(r, a, below.0[0]),
                over(g, a, below.0[1]),
                over(b, a, below.0[2]),
                255,
            ];
        }
    }
}

/// The size to draw an icon of `width`×`height` at: as large as fits the icon box, at most
/// [`MAX_ICON_ENLARGEMENT`] times its own size, keeping the aspect ratio, at least 1×1.
fn icon_size(width: u32, height: u32) -> (u32, u32) {
    let (w, h) = (f64::from(width), f64::from(height));
    let scale = MAX_ICON_ENLARGEMENT
        .min(f64::from(ICON_BOX_WIDTH) / w)
        .min(f64::from(ICON_BOX_HEIGHT) / h);
    let fit = |side: f64, limit: u32| (side * scale).round().clamp(1.0, f64::from(limit)) as u32;
    (fit(w, ICON_BOX_WIDTH), fit(h, ICON_BOX_HEIGHT))
}

// ---- resampling --------------------------------------------------------------------------------

/// A rectangle inside an image. It is never empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

impl Rect {
    fn of(image: &RgbaImage) -> Self {
        Self {
            x: 0,
            y: 0,
            w: image.width(),
            h: image.height(),
        }
    }
}

/// The part `rect` of `source`, averaged down by a whole factor until it is at most `limit` in
/// each direction (a smaller part is copied as it is). It reads each source pixel once and keeps
/// one output row of sums, so its memory does not depend on the size of the source.
///
/// With `premultiply`, `source` holds straight alpha and the result is premultiplied: each pixel
/// counts in proportion to its alpha, so invisible pixels add no colour. Without it, `source` is
/// averaged as it is (it is premultiplied already).
fn reduce(source: &RgbaImage, rect: Rect, limit: (u32, u32), premultiply: bool) -> RgbaImage {
    debug_assert!(rect.x + rect.w <= source.width() && rect.y + rect.h <= source.height());
    let factor = rect
        .w
        .div_ceil(limit.0)
        .max(rect.h.div_ceil(limit.1))
        .max(1);
    let (out_w, out_h) = (rect.w.div_ceil(factor), rect.h.div_ceil(factor));
    let step = factor as usize;
    let stride = source.width() as usize * 4;
    let samples: &[u8] = source;
    let mut out = RgbaImage::new(out_w, out_h);
    // One output row of sums: the colour channels weighted by alpha (or by 255), and the alpha.
    let mut sums = vec![[0u64; 4]; out_w as usize];
    for out_y in 0..out_h {
        sums.fill([0; 4]);
        let first = rect.y + out_y * factor;
        let end = (first + factor).min(rect.y + rect.h);
        for y in first..end {
            let start = y as usize * stride + rect.x as usize * 4;
            let row = &samples[start..start + rect.w as usize * 4];
            for (cell, block) in sums.iter_mut().zip(row.chunks(step * 4)) {
                for pixel in block.as_chunks::<4>().0 {
                    let alpha = u64::from(pixel[3]);
                    let weight = if premultiply { alpha } else { 255 };
                    cell[0] += u64::from(pixel[0]) * weight;
                    cell[1] += u64::from(pixel[1]) * weight;
                    cell[2] += u64::from(pixel[2]) * weight;
                    cell[3] += alpha;
                }
            }
        }
        let rows = u64::from(end - first);
        for (out_x, cell) in (0..out_w).zip(&sums) {
            let columns = u64::from(factor.min(rect.w - out_x * factor));
            let count = rows * columns;
            let average =
                |sum: u64, scale: u64| ((sum + scale * count / 2) / (scale * count)) as u8;
            out.put_pixel(
                out_x,
                out_y,
                image::Rgba([
                    average(cell[0], 255),
                    average(cell[1], 255),
                    average(cell[2], 255),
                    average(cell[3], 1),
                ]),
            );
        }
    }
    out
}

/// One output sample of a bilinear resize: the two input samples it blends, and the weight of the
/// second in 1/65536.
#[derive(Debug, Clone, Copy)]
struct Tap {
    first: usize,
    second: usize,
    weight: u32,
}

/// The taps of one axis, with pixel centres aligned (the usual bilinear mapping).
fn taps(from: u32, to: u32) -> Vec<Tap> {
    let last = i64::from(from) - 1;
    (0..to)
        .map(|i| {
            // (i + 0.5) * from / to - 0.5, in 1/65536, clamped to the input.
            let position =
                ((2 * i64::from(i) + 1) * i64::from(from) * 65536) / (2 * i64::from(to)) - 32768;
            let position = position.clamp(0, last * 65536);
            let first = position >> 16;
            Tap {
                first: first as usize,
                second: (first + 1).min(last) as usize,
                weight: (position & 0xFFFF) as u32,
            }
        })
        .collect()
}

fn lerp(a: u8, b: u8, weight: u32) -> u8 {
    ((u32::from(a) * (65536 - weight) + u32::from(b) * weight + 32768) >> 16) as u8
}

/// `source` resized to `width`×`height` with bilinear interpolation, all four channels the same
/// way (so it is right for premultiplied alpha). In integer arithmetic, in two separable passes.
fn resize_bilinear(source: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    let columns = taps(source.width(), width);
    let rows = taps(source.height(), height);
    let source_stride = source.width() as usize * 4;
    let samples: &[u8] = source;

    // Pass 1: every source row to the output width.
    let wide_stride = width as usize * 4;
    let mut wide = vec![0u8; wide_stride * source.height() as usize];
    for (from, to) in samples
        .chunks_exact(source_stride)
        .zip(wide.chunks_exact_mut(wide_stride))
    {
        for (out, tap) in to.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            for channel in 0..4 {
                out[channel] = lerp(
                    from[tap.first * 4 + channel],
                    from[tap.second * 4 + channel],
                    tap.weight,
                );
            }
        }
    }

    // Pass 2: blend two wide rows for every output row.
    let mut out = vec![0u8; wide_stride * height as usize];
    for (to, tap) in out.chunks_exact_mut(wide_stride).zip(&rows) {
        let upper = &wide[tap.first * wide_stride..][..wide_stride];
        let lower = &wide[tap.second * wide_stride..][..wide_stride];
        for ((sample, &a), &b) in to.iter_mut().zip(upper).zip(lower) {
            *sample = lerp(a, b, tap.weight);
        }
    }
    RgbaImage::from_raw(width, height, out).expect("the buffer has width × height × 4 bytes")
}

#[cfg(test)]
mod tests {
    use image::Rgba;

    use super::*;

    const MAGENTA: Rgba<u8> = Rgba([255, 0, 255, 255]);

    fn solid(width: u32, height: u32, colour: Rgba<u8>) -> RgbaImage {
        RgbaImage::from_pixel(width, height, colour)
    }

    fn assert_banner(banner: &RgbaImage) {
        assert_eq!(banner.dimensions(), (HERO_WIDTH, HERO_HEIGHT));
        assert!(
            banner.pixels().all(|pixel| pixel.0[3] == 255),
            "a pixel is not opaque"
        );
    }

    fn near(a: Rgba<u8>, b: Rgba<u8>, tolerance: u8) -> bool {
        a.0.iter().zip(b.0).all(|(x, y)| x.abs_diff(y) <= tolerance)
    }

    /// How many pixels of the banner are (nearly) `colour`, and the box that holds them:
    /// `(count, left, top, right, bottom)` with the right and bottom edges exclusive.
    fn find(banner: &RgbaImage, colour: Rgba<u8>) -> (usize, u32, u32, u32, u32) {
        let (mut count, mut left, mut top, mut right, mut bottom) = (0, u32::MAX, u32::MAX, 0, 0);
        for (x, y, pixel) in banner.enumerate_pixels() {
            if near(*pixel, colour, 2) {
                count += 1;
                left = left.min(x);
                top = top.min(y);
                right = right.max(x + 1);
                bottom = bottom.max(y + 1);
            }
        }
        (count, left, top, right, bottom)
    }

    fn brightness(pixel: &Rgba<u8>) -> u32 {
        pixel.0[..3].iter().map(|&c| u32::from(c)).sum()
    }

    // ---- shapes the decoder can return ---------------------------------------------------------

    #[test]
    fn a_typical_icon_gives_an_opaque_banner_of_the_hero_size() {
        assert_banner(&generate(&solid(256, 256, MAGENTA)));
    }

    #[test]
    fn hostile_shapes_give_a_banner_and_do_not_panic() {
        let shapes: &[(u32, u32)] = &[
            (1, 1),
            (1, 2),
            (2, 1),
            (3, 7),
            (1, 4096),
            (4096, 1),
            (1, 8192),
            (8192, 1),
            (31, 620),
            (1920, 620),
            (1921, 619),
            (745, 745),
            (3840, 1240),
            (512, 512),
        ];
        for &(width, height) in shapes {
            assert_banner(&generate(&solid(width, height, Rgba([10, 200, 30, 90]))));
        }
        // The colours that matter at the edges, on the smallest shapes only: each banner takes a
        // fraction of a second in a debug build.
        for colour in [MAGENTA, Rgba([0, 0, 0, 0]), Rgba([255, 255, 255, 255])] {
            for &(width, height) in &shapes[..3] {
                assert_banner(&generate(&solid(width, height, colour)));
            }
        }
    }

    #[test]
    fn an_image_with_no_pixels_gives_a_banner() {
        assert_banner(&generate(&RgbaImage::new(0, 0)));
        assert_banner(&generate(&RgbaImage::new(0, 50)));
        assert_banner(&generate(&RgbaImage::new(50, 0)));
    }

    #[test]
    fn the_largest_decodable_image_is_handled() {
        // 8192×8192 is `decode::MAX_DIMENSION` on both sides: 256 MiB of pixels.
        let banner = generate(&solid(8192, 8192, Rgba([200, 120, 40, 255])));
        assert_banner(&banner);
        assert_eq!(find(&banner, Rgba([200, 120, 40, 255])).0, 372 * 372);
    }

    #[test]
    fn a_fully_transparent_icon_gives_the_dark_backdrop_with_no_icon() {
        let banner = generate(&RgbaImage::new(64, 64));
        assert_banner(&banner);
        for pixel in banner.pixels() {
            for (channel, backdrop) in pixel.0.iter().zip(BACKDROP) {
                assert!(
                    *channel <= backdrop,
                    "{pixel:?} is lighter than the backdrop"
                );
            }
        }
        // The icon would be drawn here, but it is invisible: the centre is as dark as the rest of
        // its row's background, not a flat colour of its own.
        assert!(near(
            *banner.get_pixel(960, 310),
            *banner.get_pixel(100, 310),
            20
        ));
    }

    #[test]
    fn the_colour_of_invisible_pixels_does_not_matter() {
        let red = generate(&solid(8, 8, Rgba([255, 0, 0, 0])));
        let green = generate(&solid(8, 8, Rgba([0, 255, 0, 0])));
        assert_eq!(red, green);
        assert_eq!(red, generate(&RgbaImage::new(8, 8)));
    }

    #[test]
    fn transparent_pixels_do_not_darken_the_background() {
        // Left half opaque white, right half transparent black. In the middle of the banner the
        // blur mixes the two sides: opaque white and the dark backdrop, about 145 per channel
        // before the gradient (60% at the top). Averaging the straight colours would count the
        // invisible black as colour and give about 80, a muddy grey.
        let mut icon = RgbaImage::new(64, 64);
        for (x, _, pixel) in icon.enumerate_pixels_mut() {
            if x < 32 {
                *pixel = Rgba([255, 255, 255, 255]);
            }
        }
        let banner = generate(&icon);
        let middle = banner.get_pixel(HERO_WIDTH / 2, 5);
        assert!(
            middle.0[..3].iter().all(|&channel| channel >= 70),
            "{middle:?}"
        );
        // Far from the middle each side keeps its own colour.
        assert!(brightness(banner.get_pixel(20, 5)) > 2 * brightness(banner.get_pixel(1900, 5)));
    }

    #[test]
    fn the_result_is_the_same_every_time() {
        let mut icon = RgbaImage::new(97, 61);
        for (x, y, pixel) in icon.enumerate_pixels_mut() {
            *pixel = Rgba([
                (x * 7) as u8,
                (y * 13) as u8,
                (x * y) as u8,
                255 - (x % 3) as u8,
            ]);
        }
        assert_eq!(generate(&icon), generate(&icon));
    }

    // ---- the sharp icon ------------------------------------------------------------------------

    #[test]
    fn an_icon_that_fits_the_box_is_drawn_unchanged_in_the_middle() {
        let banner = generate(&solid(372, 372, MAGENTA));
        let (count, left, top, right, bottom) = find(&banner, MAGENTA);
        assert_eq!(count, 372 * 372);
        assert_eq!((left, top, right, bottom), (774, 124, 1146, 496));
        // The banner around it is not the icon's colour.
        assert!(!near(*banner.get_pixel(100, 100), MAGENTA, 60));
    }

    #[test]
    fn a_small_icon_is_enlarged_at_most_twice() {
        let banner = generate(&solid(16, 16, MAGENTA));
        let (count, left, top, right, bottom) = find(&banner, MAGENTA);
        assert_eq!((right - left, bottom - top), (32, 32));
        assert_eq!(count, 32 * 32);
        assert_eq!((left, top), ((HERO_WIDTH - 32) / 2, (HERO_HEIGHT - 32) / 2));
    }

    #[test]
    fn a_large_icon_is_reduced_to_fit_the_box_with_a_margin() {
        for side in [512, 1000] {
            let banner = generate(&solid(side, side, MAGENTA));
            let (_, left, top, right, bottom) = find(&banner, MAGENTA);
            assert_eq!((right - left, bottom - top), (372, 372), "{side}");
            assert!(top >= 100 && bottom <= HERO_HEIGHT - 100, "{side}");
        }
    }

    #[test]
    fn an_extreme_aspect_ratio_keeps_its_shape_inside_the_box() {
        // 1×4096: as tall as the box, one pixel wide.
        let tall = generate(&solid(1, 4096, MAGENTA));
        let (count, left, top, right, bottom) = find(&tall, MAGENTA);
        assert_eq!((right - left, bottom - top), (1, 372));
        assert_eq!(count, 372);
        assert_eq!(left, (HERO_WIDTH - 1) / 2);
        // 4096×1: as wide as the box, one pixel high.
        let wide = generate(&solid(4096, 1, MAGENTA));
        let (_, left, top, right, bottom) = find(&wide, MAGENTA);
        assert_eq!((right - left, bottom - top), (960, 1));
        assert!(top > 0 && bottom < HERO_HEIGHT);
    }

    #[test]
    fn the_icon_keeps_its_own_pixels_and_its_transparency() {
        // A 372×372 icon (drawn at its own size) with a hole: the hole shows the background, which
        // is not the colour of the hole's invisible pixels.
        let mut icon = solid(372, 372, MAGENTA);
        for y in 100..200 {
            for x in 100..200 {
                icon.put_pixel(x, y, Rgba([0, 255, 0, 0]));
            }
        }
        let banner = generate(&icon);
        let hole = banner.get_pixel(774 + 150, 124 + 150);
        assert!(!near(*hole, Rgba([0, 255, 0, 255]), 100), "{hole:?}");
        assert!(!near(*hole, MAGENTA, 100), "{hole:?}");
        assert_eq!(*banner.get_pixel(774 + 50, 124 + 50), MAGENTA);
    }

    // ---- the background ------------------------------------------------------------------------

    #[test]
    fn the_background_is_darker_toward_the_bottom_and_the_edges() {
        let banner = generate(&solid(64, 64, Rgba([240, 240, 240, 255])));
        let at = |x, y| brightness(banner.get_pixel(x, y));
        // Down the middle, outside the icon box.
        assert!(at(960, 5) > at(960, HERO_HEIGHT - 6));
        // Along the top and the bottom.
        assert!(at(960, 5) > at(5, 5));
        assert!(at(960, HERO_HEIGHT - 6) > at(5, HERO_HEIGHT - 6));
        assert!(at(960, 5) > at(HERO_WIDTH - 6, 5));
        // The banner is dark enough for light text: no pixel of the background is brighter than
        // 60% of white (the icon box is skipped).
        for (x, y, pixel) in banner.enumerate_pixels() {
            let in_box = (700..1220).contains(&x) && (100..520).contains(&y);
            if !in_box {
                assert!(
                    brightness(pixel) <= 3 * 255 * 61 / 100,
                    "{x},{y}: {pixel:?}"
                );
            }
        }
    }

    #[test]
    fn the_background_takes_its_colour_from_the_icon() {
        let banner = generate(&solid(64, 64, Rgba([240, 20, 20, 255])));
        let pixel = banner.get_pixel(100, 150);
        assert!(
            pixel.0[0] > 3 * pixel.0[1] && pixel.0[0] > 3 * pixel.0[2],
            "{pixel:?}"
        );
    }

    // ---- the parts -----------------------------------------------------------------------------

    #[test]
    fn the_cover_crop_has_the_banners_shape_and_stays_inside_the_image() {
        for &(width, height) in &[
            (1, 1),
            (1, 4096),
            (4096, 1),
            (256, 256),
            (1920, 620),
            (7, 3),
        ] {
            let crop = cover_crop(width, height);
            assert!(crop.w >= 1 && crop.h >= 1);
            assert!(crop.x + crop.w <= width && crop.y + crop.h <= height);
        }
        assert_eq!(
            cover_crop(1920, 620),
            Rect {
                x: 0,
                y: 0,
                w: 1920,
                h: 620
            }
        );
        let square = cover_crop(512, 512);
        assert_eq!((square.w, square.h), (512, 165));
        assert_eq!(square.y, (512 - 165) / 2);
        let tall = cover_crop(1, 4096);
        assert_eq!((tall.w, tall.h), (1, 1));
    }

    #[test]
    fn icon_sizes_follow_the_rules() {
        assert_eq!(icon_size(16, 16), (32, 32));
        assert_eq!(icon_size(256, 256), (372, 372));
        assert_eq!(icon_size(512, 512), (372, 372));
        assert_eq!(icon_size(372, 372), (372, 372));
        assert_eq!(icon_size(1, 1), (2, 2));
        assert_eq!(icon_size(1, 4096), (1, 372));
        assert_eq!(icon_size(4096, 1), (960, 1));
        assert_eq!(icon_size(8192, 8192), (372, 372));
        assert_eq!(icon_size(2000, 100), (960, 48));
    }

    #[test]
    fn reduce_averages_blocks_and_copies_small_parts() {
        // A part that is already small is copied.
        let mut small = RgbaImage::new(3, 2);
        small.put_pixel(1, 1, Rgba([9, 8, 7, 255]));
        assert_eq!(reduce(&small, Rect::of(&small), (10, 10), false), small);

        // 5×1 reduced by a factor of 2 (limit 3): blocks of 2, 2 and 1.
        let mut row = RgbaImage::new(5, 1);
        for (x, pixel) in row.pixels_mut().enumerate() {
            *pixel = Rgba([x as u8 * 10, 0, 0, 255]);
        }
        let reduced = reduce(&row, Rect::of(&row), (3, 1), false);
        assert_eq!(reduced.dimensions(), (3, 1));
        let reds: Vec<u8> = reduced.pixels().map(|p| p.0[0]).collect();
        assert_eq!(reds, [5, 25, 40]);

        // A part inside the image reads only its own pixels.
        let part = Rect {
            x: 1,
            y: 0,
            w: 2,
            h: 1,
        };
        assert_eq!(reduce(&row, part, (10, 10), false).get_pixel(0, 0).0[0], 10);
    }

    #[test]
    fn reduce_weights_colour_by_alpha_when_it_premultiplies() {
        // An opaque white pixel and a transparent black one, averaged: half as visible, and its
        // colour is half of white (premultiplied), not a grey mean of the two.
        let mut pair = RgbaImage::new(2, 1);
        pair.put_pixel(0, 0, Rgba([255, 255, 255, 255]));
        pair.put_pixel(1, 0, Rgba([0, 0, 0, 0]));
        let reduced = reduce(&pair, Rect::of(&pair), (1, 1), true);
        assert_eq!(reduced.get_pixel(0, 0), &Rgba([128, 128, 128, 128]));
        // A half-visible red pixel becomes half-strong red, whatever its straight colour.
        let red = solid(1, 1, Rgba([255, 0, 0, 128]));
        assert_eq!(
            reduce(&red, Rect::of(&red), (4, 4), true).get_pixel(0, 0),
            &Rgba([128, 0, 0, 128])
        );
    }

    #[test]
    fn reduce_handles_a_huge_factor_without_overflow() {
        let image = solid(4096, 4096, Rgba([255, 255, 255, 255]));
        let reduced = reduce(&image, Rect::of(&image), (1, 1), true);
        assert_eq!(reduced.dimensions(), (1, 1));
        assert_eq!(reduced.get_pixel(0, 0), &Rgba([255, 255, 255, 255]));
    }

    #[test]
    fn bilinear_resizing_keeps_a_flat_image_flat_and_blends_between_samples() {
        let flat = solid(3, 2, Rgba([10, 20, 30, 255]));
        assert_eq!(
            resize_bilinear(&flat, 7, 9),
            solid(7, 9, Rgba([10, 20, 30, 255]))
        );
        assert_eq!(
            resize_bilinear(&flat, 1, 1),
            solid(1, 1, Rgba([10, 20, 30, 255]))
        );
        // From 1×1 to anything.
        let one = solid(1, 1, Rgba([1, 2, 3, 4]));
        assert_eq!(resize_bilinear(&one, 5, 3), solid(5, 3, Rgba([1, 2, 3, 4])));
        // A step from black to white rises without a jump of more than one step's share.
        let mut step = RgbaImage::new(2, 1);
        step.put_pixel(1, 0, Rgba([255, 255, 255, 255]));
        let wide = resize_bilinear(&step, 8, 1);
        let values: Vec<u8> = wide.pixels().map(|p| p.0[0]).collect();
        assert!(
            values.windows(2).all(|pair| pair[0] <= pair[1]),
            "{values:?}"
        );
        assert_eq!((values[0], values[7]), (0, 255));
    }

    #[test]
    fn the_blur_keeps_a_flat_image_and_spreads_a_point() {
        let mut flat = solid(40, 20, Rgba([100, 150, 200, 255]));
        blur(&mut flat);
        assert_eq!(flat, solid(40, 20, Rgba([100, 150, 200, 255])));

        let mut point = solid(40, 20, Rgba([0, 0, 0, 255]));
        point.put_pixel(20, 10, Rgba([255, 255, 255, 255]));
        blur(&mut point);
        assert!(point.get_pixel(20, 10).0[0] < 255);
        assert!(point.get_pixel(24, 10).0[0] > 0, "the point did not spread");
        assert!(point.pixels().all(|pixel| pixel.0[3] == 255));
    }
}
