//! Image, ICO and PE files built in test code, and a fake SteamGridDB.

use std::collections::HashMap;
use std::sync::Mutex;

use image::{ImageEncoder, Rgba, RgbaImage};
use sgdb::{
    Asset, AssetKind, DownloadedImage, Game, ImageFormat, SgdbError, SgdbFuture, SgdbSource,
};

/// A `width`×`height` gradient.
pub(crate) fn pixels(width: u32, height: u32) -> RgbaImage {
    RgbaImage::from_fn(width, height, |x, y| {
        Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
    })
}

pub(crate) fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(
            pixels(width, height).as_raw(),
            width,
            height,
            image::ExtendedColorType::Rgba8,
        )
        .expect("encode png");
    out
}

pub(crate) fn jpeg(width: u32, height: u32) -> Vec<u8> {
    let rgb = image::DynamicImage::ImageRgba8(pixels(width, height)).into_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut out)
        .write_image(rgb.as_raw(), width, height, image::ExtendedColorType::Rgb8)
        .expect("encode jpeg");
    out
}

/// The CRC-32 of PNG chunks.
fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 0 {
                crc >> 1
            } else {
                0xEDB8_8320 ^ (crc >> 1)
            };
        }
    }
    !crc
}

pub(crate) fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32(&body).to_be_bytes());
    out
}

/// A tiny PNG that declares `width`×`height` RGBA pixels: a decompression bomb. Its data is a few
/// bytes, so a decoder that trusted the header would allocate the whole image first.
pub(crate) fn bomb_png(width: u32, height: u32) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = width.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    out.extend(chunk(b"IHDR", &ihdr));
    // An empty zlib stream: no pixel data at all.
    out.extend(chunk(
        b"IDAT",
        &[0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01],
    ));
    out.extend(chunk(b"IEND", &[]));
    out
}

/// A PNG with a `tEXt` chunk after its header.
pub(crate) fn png_with_text(width: u32, height: u32, text: &str) -> Vec<u8> {
    let plain = png(width, height);
    // Signature (8) + IHDR chunk (4 + 4 + 13 + 4).
    let split = 8 + 25;
    let mut out = plain[..split].to_vec();
    let mut data = b"Comment\0".to_vec();
    data.extend_from_slice(text.as_bytes());
    out.extend(chunk(b"tEXt", &data));
    out.extend_from_slice(&plain[split..]);
    out
}

/// One entry of an ICO file. `size` and `offset` override the true values, to make a directory
/// that lies.
pub(crate) struct IcoEntry {
    pub width: u8,
    pub height: u8,
    pub bits: u16,
    pub data: Vec<u8>,
    pub size: Option<u32>,
    pub offset: Option<u32>,
}

impl IcoEntry {
    pub(crate) fn png(side: u32) -> Self {
        Self {
            width: side as u8,
            height: side as u8,
            bits: 32,
            data: png(side, side),
            size: None,
            offset: None,
        }
    }
}

/// An ICO file. `count` overrides the number of entries in the header.
pub(crate) fn ico(entries: &[IcoEntry], count: Option<u16>) -> Vec<u8> {
    let header = 6 + 16 * entries.len();
    let mut out = vec![0, 0, 1, 0];
    out.extend_from_slice(&count.unwrap_or(entries.len() as u16).to_le_bytes());
    let mut offset = header as u32;
    for entry in entries {
        out.extend_from_slice(&[entry.width, entry.height, 0, 0]);
        out.extend_from_slice(&1_u16.to_le_bytes());
        out.extend_from_slice(&entry.bits.to_le_bytes());
        out.extend_from_slice(&entry.size.unwrap_or(entry.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&entry.offset.unwrap_or(offset).to_le_bytes());
        offset += entry.data.len() as u32;
    }
    for entry in entries {
        out.extend_from_slice(&entry.data);
    }
    out
}

/// A 32-bit BMP icon entry without its file header, as an `RT_ICON` resource holds it: a
/// `BITMAPINFOHEADER` with the height doubled, the pixels, then the AND mask.
pub(crate) fn bmp_icon(side: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&40_u32.to_le_bytes());
    out.extend_from_slice(&(side as i32).to_le_bytes());
    out.extend_from_slice(&(2 * side as i32).to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&32_u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for y in 0..side {
        for x in 0..side {
            out.extend_from_slice(&[x as u8, y as u8, 200, 255]);
        }
    }
    let mask_row = (side.div_ceil(32) * 4) as usize;
    out.extend(std::iter::repeat_n(0, mask_row * side as usize));
    out
}

/// An `RT_ICON` entry of a group icon.
pub(crate) struct PeIcon {
    pub id: u16,
    pub width: u8,
    pub height: u8,
    pub bits: u16,
    pub data: Vec<u8>,
}

impl PeIcon {
    pub(crate) fn png(id: u16, side: u32) -> Self {
        Self {
            id,
            width: if side >= 256 { 0 } else { side as u8 },
            height: if side >= 256 { 0 } else { side as u8 },
            bits: 32,
            data: png(side, side),
        }
    }
}

/// A group icon: its resource ID and its entries.
pub(crate) struct PeGroup {
    pub id: u16,
    pub icons: Vec<PeIcon>,
}

fn put16(buf: &mut [u8], at: usize, value: u16) {
    buf[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(buf: &mut [u8], at: usize, value: u32) {
    buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

const RSRC_RVA: u32 = 0x1000;
const FILE_ALIGN: usize = 0x200;

/// The resource section (`.rsrc`) for these groups, at [`RSRC_RVA`].
fn resource_section(groups: &[PeGroup]) -> Vec<u8> {
    let mut icons: Vec<&PeIcon> = groups.iter().flat_map(|g| &g.icons).collect();
    icons.sort_by_key(|icon| icon.id);
    let mut groups: Vec<&PeGroup> = groups.iter().collect();
    groups.sort_by_key(|group| group.id);

    let dir = |entries: usize| 16 + 8 * entries;
    let root = 0;
    let icon_type = root + dir(2);
    let group_type = icon_type + dir(icons.len());
    let icon_names = group_type + dir(groups.len());
    let group_names = icon_names + dir(1) * icons.len();
    let data_entries = group_names + dir(1) * groups.len();
    let mut blobs = data_entries + 16 * (icons.len() + groups.len());

    let group_blobs: Vec<Vec<u8>> = groups
        .iter()
        .map(|group| {
            let mut out = vec![0, 0, 1, 0];
            out.extend_from_slice(&(group.icons.len() as u16).to_le_bytes());
            for icon in &group.icons {
                out.extend_from_slice(&[icon.width, icon.height, 0, 0]);
                out.extend_from_slice(&1_u16.to_le_bytes());
                out.extend_from_slice(&icon.bits.to_le_bytes());
                out.extend_from_slice(&(icon.data.len() as u32).to_le_bytes());
                out.extend_from_slice(&icon.id.to_le_bytes());
            }
            out
        })
        .collect();
    let all_blobs: Vec<&[u8]> = icons
        .iter()
        .map(|icon| icon.data.as_slice())
        .chain(group_blobs.iter().map(Vec::as_slice))
        .collect();
    let blob_offsets: Vec<usize> = all_blobs
        .iter()
        .map(|blob| {
            let at = blobs;
            blobs = (blobs + blob.len()).next_multiple_of(4);
            at
        })
        .collect();
    let mut buf = vec![0_u8; blobs];

    let write_dir = |buf: &mut [u8], at: usize, entries: &[(u32, u32)]| {
        put16(buf, at + 14, entries.len() as u16);
        for (i, (name, target)) in entries.iter().enumerate() {
            put32(buf, at + 16 + 8 * i, *name);
            put32(buf, at + 20 + 8 * i, *target);
        }
    };
    const SUBDIR: u32 = 0x8000_0000;
    write_dir(
        &mut buf,
        root,
        &[
            (3, SUBDIR | icon_type as u32),
            (14, SUBDIR | group_type as u32),
        ],
    );
    let icon_entries: Vec<(u32, u32)> = icons
        .iter()
        .enumerate()
        .map(|(i, icon)| {
            (
                u32::from(icon.id),
                SUBDIR | (icon_names + dir(1) * i) as u32,
            )
        })
        .collect();
    write_dir(&mut buf, icon_type, &icon_entries);
    let group_entries: Vec<(u32, u32)> = groups
        .iter()
        .enumerate()
        .map(|(i, group)| {
            (
                u32::from(group.id),
                SUBDIR | (group_names + dir(1) * i) as u32,
            )
        })
        .collect();
    write_dir(&mut buf, group_type, &group_entries);
    for i in 0..icons.len() + groups.len() {
        let name_dir = if i < icons.len() {
            icon_names + dir(1) * i
        } else {
            group_names + dir(1) * (i - icons.len())
        };
        let data_entry = data_entries + 16 * i;
        write_dir(&mut buf, name_dir, &[(1033, data_entry as u32)]);
        put32(&mut buf, data_entry, RSRC_RVA + blob_offsets[i] as u32);
        put32(&mut buf, data_entry + 4, all_blobs[i].len() as u32);
        buf[blob_offsets[i]..blob_offsets[i] + all_blobs[i].len()].copy_from_slice(all_blobs[i]);
    }
    buf
}

/// A minimal 64-bit PE file whose only section is `.rsrc` with these group icons.
pub(crate) fn pe(groups: &[PeGroup]) -> Vec<u8> {
    pe_with_section(&resource_section(groups))
}

/// A minimal 64-bit PE file with `rsrc` as its resource section.
pub(crate) fn pe_with_section(rsrc: &[u8]) -> Vec<u8> {
    let raw_size = rsrc.len().next_multiple_of(FILE_ALIGN);
    let mut buf = vec![0_u8; FILE_ALIGN + raw_size];
    buf[0..2].copy_from_slice(b"MZ");
    put32(&mut buf, 0x3C, 0x40);
    buf[0x40..0x44].copy_from_slice(b"PE\0\0");
    let coff = 0x44;
    put16(&mut buf, coff, 0x8664);
    put16(&mut buf, coff + 2, 1);
    put16(&mut buf, coff + 16, 240);
    put16(&mut buf, coff + 18, 0x0022);
    let opt = coff + 20;
    put16(&mut buf, opt, 0x20b);
    put32(&mut buf, opt + 32, 0x1000);
    put32(&mut buf, opt + 36, FILE_ALIGN as u32);
    put32(
        &mut buf,
        opt + 56,
        RSRC_RVA + (rsrc.len().next_multiple_of(0x1000) as u32),
    );
    put32(&mut buf, opt + 60, FILE_ALIGN as u32);
    put16(&mut buf, opt + 68, 2);
    put32(&mut buf, opt + 108, 16);
    put32(&mut buf, opt + 112 + 16, RSRC_RVA);
    put32(&mut buf, opt + 112 + 20, rsrc.len() as u32);
    let section = opt + 240;
    buf[section..section + 8].copy_from_slice(b".rsrc\0\0\0");
    put32(&mut buf, section + 8, rsrc.len() as u32);
    put32(&mut buf, section + 12, RSRC_RVA);
    put32(&mut buf, section + 16, raw_size as u32);
    put32(&mut buf, section + 20, FILE_ALIGN as u32);
    put32(&mut buf, section + 36, 0x4000_0040);
    buf[FILE_ALIGN..FILE_ALIGN + rsrc.len()].copy_from_slice(rsrc);
    buf
}

/// The offset of the data directory entry of the resources in [`pe`] files, for tests that
/// corrupt it.
pub(crate) const RESOURCE_DIR_OFFSET: usize = 0x44 + 20 + 112 + 16;

/// A fake SteamGridDB: canned answers, and a log of the calls.
#[derive(Default)]
pub(crate) struct FakeSgdb {
    pub calls: Mutex<Vec<String>>,
    pub search: Vec<Game>,
    pub icons: Vec<Asset>,
    pub heroes: Vec<Asset>,
    /// By asset ID; a missing ID is `NotFound`.
    pub downloads: HashMap<u64, Result<DownloadedImage, SgdbError>>,
    /// Every call fails with this error.
    pub fail: Option<SgdbError>,
}

impl FakeSgdb {
    fn log(&self, call: String) {
        self.calls.lock().expect("calls").push(call);
    }

    pub(crate) fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("calls").clone()
    }

    fn result<T>(&self, value: T) -> Result<T, SgdbError> {
        match &self.fail {
            Some(error) => Err(error.clone()),
            None => Ok(value),
        }
    }
}

pub(crate) fn sgdb_game(id: u64, name: &str) -> Game {
    Game {
        id,
        name: name.to_owned(),
        verified: true,
        release_date: Some(1_352_937_600), // 2012-11-15
    }
}

pub(crate) fn sgdb_asset(id: u64, game_id: u64, kind: AssetKind, width: u32, height: u32) -> Asset {
    Asset {
        id,
        game_id,
        kind,
        width,
        height,
        format: ImageFormat::Png,
        score: 0,
        url: format!("https://cdn2.steamgriddb.com/{id}.png"),
    }
}

pub(crate) fn download(bytes: Vec<u8>) -> Result<DownloadedImage, SgdbError> {
    Ok(DownloadedImage {
        format: ImageFormat::sniff(&bytes).unwrap_or(ImageFormat::Png),
        bytes,
    })
}

impl SgdbSource for FakeSgdb {
    fn search<'a>(&'a self, term: &'a str) -> SgdbFuture<'a, Vec<Game>> {
        self.log(format!("search {term}"));
        let result = self.result(self.search.clone());
        Box::pin(async move { result })
    }

    fn game(&self, id: u64) -> SgdbFuture<'_, Game> {
        self.log(format!("game {id}"));
        let result = self.result(sgdb_game(id, "x"));
        Box::pin(async move { result })
    }

    fn assets(&self, game_id: u64, kind: AssetKind) -> SgdbFuture<'_, Vec<Asset>> {
        self.log(format!("assets {game_id} {kind:?}"));
        let list = match kind {
            AssetKind::Icon => self.icons.clone(),
            AssetKind::Hero => self.heroes.clone(),
        };
        let result = self.result(list);
        Box::pin(async move { result })
    }

    fn download<'a>(&'a self, asset: &'a Asset) -> SgdbFuture<'a, DownloadedImage> {
        self.log(format!("download {}", asset.id));
        let result = self.result(()).and_then(|()| {
            self.downloads
                .get(&asset.id)
                .cloned()
                .unwrap_or(Err(SgdbError::NotFound))
        });
        Box::pin(async move { result })
    }
}
