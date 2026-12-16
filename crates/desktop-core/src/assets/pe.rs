//! The icon of a Windows executable (`.exe` or `.dll`), read with `pelite` (desktop.md § Assets).
//!
//! The file is untrusted: the user picked it, or a launch config or a shortcut names it. Its
//! headers and its resource directory are offsets and sizes that can point anywhere. So:
//!
//! - **Only what is needed is read.** The first [`MAX_HEADER_BYTES`] bytes for the headers, then
//!   the resource data of the section that holds the resource directory, at most
//!   [`MAX_RESOURCE_BYTES`]. A 300 MiB game executable costs a few MiB of memory, and the file is
//!   never mapped, so a file that shrinks while it is read cannot crash the process.
//! - **`pelite` parses**, with its bounds checks. Every offset it follows that falls outside the
//!   bytes read is an error, not a read of other memory.
//! - **Choice.** The group icon at the shortcut's index (Windows' rules: an index from 0 counts
//!   the groups in resource order, a negative index is a resource ID), or the first group. In the
//!   group, the largest entry wins, then the higher bit depth. The sizes in the group are only
//!   claims: if the best entry does not decode, the next is tried, up to [`MAX_ATTEMPTS`].
//! - **Decoding.** An entry is a PNG, or a BMP without its file header. A PNG is decoded as it is.
//!   A BMP is wrapped in a one-entry ICO file (the format the `image` crate reads it from). Both go
//!   through [`decode::decode`] with its limits. An entry larger than [`MAX_ICON_BYTES`] is
//!   skipped.
//!
//! Everything here blocks. Call it from `spawn_blocking`.

use std::io::{Read, Seek, SeekFrom};

use image::RgbaImage;
use pelite::image::IMAGE_DIRECTORY_ENTRY_RESOURCE;
use pelite::resources::Resources;
use pelite::resources::group::GroupResource;
use pelite::resources::group::image::GRPICONDIRENTRY;

use super::decode::{self, Format};
use crate::error::{CoreError, CoreResult};

/// The bytes read for the DOS, NT and section headers. Real headers take 1 to 4 KiB.
pub(crate) const MAX_HEADER_BYTES: u64 = 64 * 1024;

/// The most bytes of resource data read. Icons, version information and manifests of large games
/// take a few MiB at most.
pub(crate) const MAX_RESOURCE_BYTES: u64 = 32 * 1024 * 1024;

/// The largest single icon image. A 256×256 32-bit BMP entry is about 260 KiB.
pub(crate) const MAX_ICON_BYTES: usize = 4 * 1024 * 1024;

/// The most group icons looked at.
const MAX_GROUPS: usize = 4096;

/// The most entries of one group tried before giving up.
const MAX_ATTEMPTS: usize = 4;

/// Whether the bytes start like a PE file (`MZ`, the DOS header).
pub(crate) fn is_pe(head: &[u8]) -> bool {
    head.starts_with(b"MZ")
}

fn no_icon() -> CoreError {
    CoreError::NoImage {
        reason: "The program file has no icon that can be read",
    }
}

/// Reads the icon of a PE file. `index` is the icon index of a shortcut (0 for the first icon).
///
/// # Errors
///
/// - `assets.no_image` if the file is no PE file, has no resources or no group icon, the index
///   matches no group, or no entry of the group decodes
/// - `internal.io` if reading fails
pub(crate) fn extract_icon<R: Read + Seek>(file: &mut R, index: i32) -> CoreResult<RgbaImage> {
    file.seek(SeekFrom::Start(0))?;
    let mut raw = Vec::new();
    file.by_ref().take(MAX_HEADER_BYTES).read_to_end(&mut raw)?;
    let phase = header_phase(&raw).ok_or_else(no_icon)?;
    let (head_buf, at) = aligned_copy(&raw, phase);
    let head = &head_buf[at..at + raw.len()];
    let pe = pelite::PeFile::from_bytes(head).map_err(|error| {
        tracing::debug!(%error, "not a readable PE file");
        no_icon()
    })?;
    let dir = *pe
        .data_directory()
        .get(IMAGE_DIRECTORY_ENTRY_RESOURCE)
        .ok_or_else(no_icon)?;
    if dir.VirtualAddress == 0 || dir.Size == 0 {
        return Err(no_icon());
    }
    // The section that holds the resource directory, and where the directory is in the file.
    let (offset, available) = pe
        .section_headers()
        .iter()
        .find_map(|section| {
            let start = section.VirtualAddress;
            let len = section.VirtualSize.max(section.SizeOfRawData);
            let inside = dir.VirtualAddress.checked_sub(start)?;
            if inside >= len || inside >= section.SizeOfRawData {
                return None;
            }
            let offset = u64::from(section.PointerToRawData) + u64::from(inside);
            Some((offset, u64::from(section.SizeOfRawData - inside)))
        })
        .ok_or_else(no_icon)?;
    let len = available.min(MAX_RESOURCE_BYTES);
    file.seek(SeekFrom::Start(offset))?;
    let mut raw = Vec::with_capacity(usize::try_from(len.min(1024 * 1024)).unwrap_or(0));
    file.by_ref().take(len).read_to_end(&mut raw)?;
    let (section_buf, at) = aligned_copy(&raw, 0);
    let section = &section_buf[at..at + raw.len()];
    drop(raw);

    let resources = Resources::new(section, &dir);
    let group = select_group(resources, index).ok_or_else(no_icon)?;
    let mut entries: Vec<&GRPICONDIRENTRY> = group.entries().iter().collect();
    entries.sort_by_key(|entry| std::cmp::Reverse(entry_rank(entry)));
    for entry in entries.into_iter().take(MAX_ATTEMPTS) {
        let Ok(data) = group.image(entry.nId) else {
            continue;
        };
        if data.len() > MAX_ICON_BYTES {
            continue;
        }
        match decode_entry(entry, data) {
            Ok(image) => return Ok(image),
            Err(error) => tracing::debug!(code = %error.code(), "an icon entry did not decode"),
        }
    }
    Err(no_icon())
}

/// The alignment for `pelite`'s buffers: the largest alignment of its header structures.
const ALIGN: usize = 8;

/// Where the header buffer must start, as its address modulo [`ALIGN`], so that `pelite` never
/// makes a misaligned reference. `None` for headers that cannot be made safe, which are no valid
/// PE file anyway.
///
/// `pelite` 0.10 casts pointers into the buffer to header structures. It checks that the buffer
/// and `e_lfanew` are 4-aligned, but the 64-bit NT headers need 8 (they hold `u64` fields), and
/// it builds the section table at `e_lfanew + 24 + SizeOfOptionalHeader` without any check. A
/// misaligned reference is undefined behaviour (and a debug build aborts on it). So the core
/// places the headers in its buffer such that the NT headers land on an 8-byte boundary, and
/// refuses an `e_lfanew` or `SizeOfOptionalHeader` that is not a multiple of 4.
pub(crate) fn header_phase(head: &[u8]) -> Option<usize> {
    let lfanew = head
        .get(0x3C..0x40)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .and_then(|v| usize::try_from(v).ok())?;
    // `IMAGE_FILE_HEADER.SizeOfOptionalHeader` is at offset 20 of the NT headers.
    let at = lfanew.checked_add(20)?;
    let optional_size = head
        .get(at..at.checked_add(2)?)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))?;
    (lfanew % 4 == 0 && optional_size % 4 == 0).then_some((ALIGN - lfanew % ALIGN) % ALIGN)
}

/// A copy of `data` at an address that is `phase` modulo [`ALIGN`]: the buffer and the offset of
/// the copy in it. The buffer has [`ALIGN`] spare bytes, so the copy always fits.
fn aligned_copy(data: &[u8], phase: usize) -> (Vec<u8>, usize) {
    let mut buf = vec![0_u8; data.len() + ALIGN];
    let offset = (phase + ALIGN - buf.as_ptr().addr() % ALIGN) % ALIGN;
    buf[offset..offset + data.len()].copy_from_slice(data);
    (buf, offset)
}

/// The group icon for a shortcut's icon index: the `index`-th group from 0, a negative index is
/// the resource ID `-index`. Unreadable groups are skipped when counting, as Windows does.
fn select_group(resources: Resources<'_>, index: i32) -> Option<GroupResource<'_>> {
    let mut groups = resources.icons().take(MAX_GROUPS).filter_map(Result::ok);
    match usize::try_from(index) {
        Ok(nth) => groups.nth(nth).map(|(_, group)| group),
        Err(_) => {
            let id = index.unsigned_abs();
            groups
                .find(|(name, _)| matches!(name, pelite::resources::Name::Id(n) if *n == id))
                .map(|(_, group)| group)
        }
    }
}

/// How good an entry claims to be: its area (0 in the byte means 256), then its bit depth.
fn entry_rank(entry: &GRPICONDIRENTRY) -> (u32, u16) {
    let side = |b: u8| if b == 0 { 256 } else { u32::from(b) };
    (side(entry.bWidth) * side(entry.bHeight), entry.wBitCount)
}

/// Decodes one `RT_ICON` resource: a PNG, or a BMP that gets the ICO header it lacks.
fn decode_entry(entry: &GRPICONDIRENTRY, data: &[u8]) -> CoreResult<RgbaImage> {
    if Format::sniff(data) == Some(Format::Png) {
        return decode::decode(data, &[Format::Png]);
    }
    decode::decode(&single_icon_file(entry, data), &[Format::Ico])
}

/// An ICO file with one entry, `data`. An ICO file is the group directory with a file offset
/// instead of the resource ID: `ICONDIR` (6 bytes), one `ICONDIRENTRY` (16 bytes), then the data.
pub(crate) fn single_icon_file(entry: &GRPICONDIRENTRY, data: &[u8]) -> Vec<u8> {
    const HEADER: u32 = 6 + 16;
    let mut ico = Vec::with_capacity(HEADER as usize + data.len());
    ico.extend_from_slice(&[0, 0, 1, 0, 1, 0]);
    ico.extend_from_slice(&[entry.bWidth, entry.bHeight, entry.bColorCount, 0]);
    ico.extend_from_slice(&entry.wPlanes.to_le_bytes());
    ico.extend_from_slice(&entry.wBitCount.to_le_bytes());
    // `data` is at most MAX_ICON_BYTES, so its length fits.
    ico.extend_from_slice(&u32::try_from(data.len()).unwrap_or(u32::MAX).to_le_bytes());
    ico.extend_from_slice(&HEADER.to_le_bytes());
    ico.extend_from_slice(data);
    ico
}
