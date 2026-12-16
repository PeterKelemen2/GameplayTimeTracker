//! Decoding untrusted image bytes with limits, and re-encoding them as PNG (desktop.md § Assets).
//!
//! Every image the pipeline stores passes through [`prepare`]: SGDB downloads, files the user
//! picks, icons from executables and icon files named by shortcuts. All of them are untrusted:
//!
//! - The format comes from the file's first bytes, and must be one the caller allows. The file
//!   name and a server's `Content-Type` do not count. Only PNG, JPEG, WebP and ICO are decoded
//!   (the `image` crate is built with those decoders only; ICO brings the BMP decoder for its
//!   entries, but a standalone BMP file is refused here).
//! - The decoder runs with [`image::Limits`]: at most [`MAX_DIMENSION`] pixels on each side and
//!   [`MAX_ALLOC`] bytes of memory. A decompression bomb (a small file that declares a huge image)
//!   fails before the pixel buffer is allocated.
//! - The result is scaled down to the size the UI shows, and encoded as a new PNG. Nothing of the
//!   original file survives but its pixels: no metadata, no colour profile, no extra chunks.
//!
//! These functions block (they decode and resize). Call them from `spawn_blocking`, never on the
//! async runtime.

use std::io::Cursor;

use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::{ImageError, ImageReader, Limits, RgbaImage};

use crate::assets::ImageKind;
use crate::error::{CoreError, CoreResult};

/// The largest width and height the decoder accepts.
pub const MAX_DIMENSION: u32 = 8192;

/// The most memory one decode may allocate.
pub const MAX_ALLOC: u64 = 256 * 1024 * 1024;

/// The longest side of a stored icon. The library card shows it at 72 CSS pixels; 512 leaves room
/// for high-DPI screens and for the hero generator.
pub const MAX_ICON_SIDE: u32 = 512;

/// The longest side of a stored hero. SGDB recommends 1920×620; 3840 keeps a 4K banner sharp.
pub const MAX_HERO_SIDE: u32 = 3840;

/// An image format the pipeline decodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Png,
    Jpeg,
    Webp,
    Ico,
}

impl Format {
    /// Every format: what a user's own file may be.
    pub(crate) const ALL: &'static [Self] = &[Self::Png, Self::Jpeg, Self::Webp, Self::Ico];

    /// The format the first bytes show (the magic number), if it is one of ours.
    pub(crate) fn sniff(bytes: &[u8]) -> Option<Self> {
        sgdb::ImageFormat::sniff(bytes).map(Self::from)
    }

    const fn image_format(self) -> image::ImageFormat {
        match self {
            Self::Png => image::ImageFormat::Png,
            Self::Jpeg => image::ImageFormat::Jpeg,
            Self::Webp => image::ImageFormat::WebP,
            Self::Ico => image::ImageFormat::Ico,
        }
    }
}

impl From<sgdb::ImageFormat> for Format {
    fn from(format: sgdb::ImageFormat) -> Self {
        match format {
            sgdb::ImageFormat::Png => Self::Png,
            sgdb::ImageFormat::Jpeg => Self::Jpeg,
            sgdb::ImageFormat::Webp => Self::Webp,
            sgdb::ImageFormat::Ico => Self::Ico,
        }
    }
}

/// The decoder limits of desktop.md § Assets.
pub(crate) fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_ALLOC);
    limits
}

fn rejected(reason: &'static str) -> CoreError {
    CoreError::ImageRejected { reason }
}

/// Decodes untrusted bytes into RGBA pixels, with [`limits`]. The format is sniffed from the bytes
/// and must be in `allowed`.
///
/// # Errors
///
/// `assets.invalid_image` if the bytes are not an allowed format, are damaged or cut short, or
/// break a limit. The reason is fixed text; the decoder's own message goes to the `debug` log.
pub(crate) fn decode(bytes: &[u8], allowed: &[Format]) -> CoreResult<RgbaImage> {
    let format = Format::sniff(bytes)
        .filter(|format| allowed.contains(format))
        .ok_or_else(|| rejected("it is not a PNG, JPEG, WebP or ICO image"))?;
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format.image_format());
    reader.limits(limits());
    let image = reader.decode().map_err(|error| {
        tracing::debug!(%error, ?format, "an image could not be decoded");
        match error {
            ImageError::Limits(_) => rejected("it is larger than 8192×8192 pixels"),
            ImageError::Unsupported(_) => rejected("it uses a feature that is not supported"),
            _ => rejected("it is damaged or incomplete"),
        }
    })?;
    if image.width() == 0 || image.height() == 0 {
        return Err(rejected("it has no pixels"));
    }
    Ok(image.into_rgba8())
}

/// `image` scaled down so that its longer side is at most `max_side`, keeping the aspect ratio. A
/// smaller image is returned as it is: it is never scaled up.
pub(crate) fn fit(image: RgbaImage, max_side: u32) -> RgbaImage {
    let (width, height) = image.dimensions();
    if width <= max_side && height <= max_side {
        return image;
    }
    let scale = f64::from(max_side) / f64::from(width.max(height));
    // Both results are at most `max_side` and at least 1, so the cast cannot truncate.
    let scaled = |side: u32| ((f64::from(side) * scale).round() as u32).clamp(1, max_side);
    image::imageops::resize(&image, scaled(width), scaled(height), FilterType::Lanczos3)
}

/// Encodes RGBA pixels as a PNG, with nothing but the pixels in it.
///
/// # Errors
///
/// `internal.unexpected` if the encoder fails, which it does not for an in-memory image.
pub(crate) fn encode_png(image: &RgbaImage) -> CoreResult<Vec<u8>> {
    let mut png = Vec::new();
    image
        .write_with_encoder(PngEncoder::new(&mut png))
        .map_err(|error| CoreError::Internal {
            detail: format!("cannot encode a PNG: {error}"),
        })?;
    Ok(png)
}

/// The longest side kept for `kind`.
pub(crate) const fn max_side(kind: ImageKind) -> u32 {
    match kind {
        ImageKind::Icon => MAX_ICON_SIDE,
        ImageKind::Hero => MAX_HERO_SIDE,
    }
}

/// Pixels made ready to store as `kind`: scaled down, then encoded as PNG.
///
/// # Errors
///
/// As [`encode_png`].
pub(crate) fn finish(image: RgbaImage, kind: ImageKind) -> CoreResult<Vec<u8>> {
    encode_png(&fit(image, max_side(kind)))
}

/// [`decode`] then [`finish`]: untrusted bytes in, a clean PNG for `kind` out.
///
/// # Errors
///
/// As [`decode`].
pub(crate) fn prepare(bytes: &[u8], allowed: &[Format], kind: ImageKind) -> CoreResult<Vec<u8>> {
    finish(decode(bytes, allowed)?, kind)
}
