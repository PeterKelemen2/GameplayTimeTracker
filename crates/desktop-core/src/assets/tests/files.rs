//! Hostile and ordinary inputs for the decoder, the PE reader, the icon theme lookup and the
//! image store. No database.

use std::io::Cursor;

use super::fixtures::*;
use crate::assets::decode::{self, Format};
use crate::assets::local::{self, IconSource};
use crate::assets::store::{self, ImageStore};
use crate::assets::{ImageKind, pe};
use crate::ids::GameId;
use crate::shortcuts::IconHint;

fn code<T>(result: crate::error::CoreResult<T>) -> String {
    match result {
        Ok(_) => "ok".to_owned(),
        Err(error) => error.code(),
    }
}

// ---- decoding ----------------------------------------------------------------------------------

#[test]
fn every_enabled_format_decodes_and_is_reencoded_as_png() {
    for (bytes, format) in [
        (png(40, 30), Format::Png),
        (jpeg(40, 30), Format::Jpeg),
        (ico(&[IcoEntry::png(32)], None), Format::Ico),
    ] {
        let out = decode::prepare(&bytes, Format::ALL, ImageKind::Hero).expect("prepare");
        assert_eq!(Format::sniff(&out), Some(Format::Png), "{format:?}");
        let back = decode::decode(&out, &[Format::Png]).expect("decode the output");
        assert!(back.width() > 0 && back.height() > 0);
    }
}

#[test]
fn metadata_does_not_survive_reencoding() {
    let input = png_with_text(8, 8, "secret-location-/home/someone");
    assert!(input.windows(4).any(|w| w == b"tEXt"));
    decode::decode(&input, &[Format::Png]).expect("a PNG with text still decodes");
    let out = decode::prepare(&input, &[Format::Png], ImageKind::Icon).expect("prepare");
    assert!(!out.windows(4).any(|w| w == b"tEXt"));
    assert!(!out.windows(6).any(|w| w == b"secret"));
}

#[test]
fn a_decompression_bomb_is_refused_before_allocating() {
    for (width, height) in [
        (100_000, 100_000),
        (8193, 1),
        (1, 8193),
        (u32::MAX, u32::MAX),
    ] {
        let error = decode::decode(&bomb_png(width, height), &[Format::Png]).expect_err("bomb");
        assert_eq!(error.code(), "assets.invalid_image", "{width}x{height}");
        assert!(error.to_string().contains("8192"), "{error}");
    }
    // Within the side limit, but 8192×8192 at 16 bits per channel needs 512 MiB.
    let mut deep = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = 8192_u32.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&8192_u32.to_be_bytes());
    ihdr.extend_from_slice(&[16, 6, 0, 0, 0]);
    deep.extend(chunk(b"IHDR", &ihdr));
    deep.extend(chunk(b"IEND", &[]));
    assert_eq!(
        code(decode::decode(&deep, &[Format::Png])),
        "assets.invalid_image"
    );
}

#[test]
fn truncated_files_are_refused() {
    for bytes in [png(64, 64), jpeg(64, 64), ico(&[IcoEntry::png(32)], None)] {
        // Cuts into the header or the pixel data. (A file that lacks only its end marker may still
        // decode: all of its pixels are there.)
        for cut in [0, 4, 8, 20, 40, bytes.len() / 3, bytes.len() / 2] {
            let result = decode::decode(&bytes[..cut], Format::ALL);
            assert_eq!(code(result), "assets.invalid_image", "cut at {cut}");
        }
    }
}

#[test]
fn wrong_magic_and_disallowed_formats_are_refused() {
    let gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00;".to_vec();
    let svg = b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec();
    let bmp = b"BM\x00\x00\x00\x00".to_vec();
    let elf = b"\x7fELF\x02\x01\x01".to_vec();
    for bytes in [gif, svg, bmp, elf, Vec::new()] {
        assert_eq!(
            code(decode::decode(&bytes, Format::ALL)),
            "assets.invalid_image"
        );
    }
    // A JPEG is not an icon format on SGDB: the caller's list decides.
    assert_eq!(
        code(decode::decode(&jpeg(8, 8), &[Format::Png, Format::Ico])),
        "assets.invalid_image"
    );
}

#[test]
fn a_one_pixel_image_is_kept_as_it_is() {
    let out = decode::prepare(&png(1, 1), &[Format::Png], ImageKind::Icon).expect("1x1");
    let back = decode::decode(&out, &[Format::Png]).expect("decode");
    assert_eq!(back.dimensions(), (1, 1));
}

#[test]
fn large_images_are_scaled_down_and_small_ones_are_not_scaled_up() {
    assert_eq!(
        decode::fit(pixels(2000, 1000), 512).dimensions(),
        (512, 256)
    );
    assert_eq!(decode::fit(pixels(10, 4000), 512).dimensions(), (1, 512));
    assert_eq!(decode::fit(pixels(300, 200), 512).dimensions(), (300, 200));
}

#[test]
fn an_ico_with_a_lying_directory_is_refused() {
    let lies = [
        // Says 50 entries; has one.
        ico(&[IcoEntry::png(16)], Some(50)),
        // Points past the end of the file.
        ico(
            &[IcoEntry {
                offset: Some(1_000_000),
                ..IcoEntry::png(16)
            }],
            None,
        ),
        // Says 16×16, holds a decompression bomb.
        ico(
            &[IcoEntry {
                data: bomb_png(100_000, 100_000),
                ..IcoEntry::png(16)
            }],
            None,
        ),
        // Says 16×16, holds garbage.
        ico(
            &[IcoEntry {
                data: vec![0xAB; 300],
                ..IcoEntry::png(16)
            }],
            None,
        ),
    ];
    for (i, bytes) in lies.iter().enumerate() {
        assert_eq!(
            code(decode::decode(bytes, &[Format::Ico])),
            "assets.invalid_image",
            "{i}"
        );
    }
    // A size that claims 4 GiB is not trusted: the decoder reads the PNG inside, which is 16×16,
    // and allocates nothing for the claim.
    let claims_4_gib = ico(
        &[IcoEntry {
            size: Some(u32::MAX),
            ..IcoEntry::png(16)
        }],
        None,
    );
    let image = decode::decode(&claims_4_gib, &[Format::Ico]).expect("the PNG inside");
    assert_eq!(image.dimensions(), (16, 16));
}

// ---- PE icons ----------------------------------------------------------------------------------

fn pe_icon(bytes: &[u8], index: i32) -> crate::error::CoreResult<image::RgbaImage> {
    pe::extract_icon(&mut Cursor::new(bytes), index)
}

#[test]
fn the_largest_entry_of_the_first_group_is_taken() {
    let file = pe(&[
        PeGroup {
            id: 1,
            icons: vec![PeIcon::png(1, 16), PeIcon::png(2, 64), PeIcon::png(3, 32)],
        },
        PeGroup {
            id: 2,
            icons: vec![PeIcon::png(4, 48)],
        },
    ]);
    assert_eq!(pe_icon(&file, 0).expect("icon").dimensions(), (64, 64));
    // Index 1: the second group. Index -2: the group with resource ID 2.
    assert_eq!(pe_icon(&file, 1).expect("icon").dimensions(), (48, 48));
    assert_eq!(pe_icon(&file, -2).expect("icon").dimensions(), (48, 48));
    assert_eq!(code(pe_icon(&file, 2)), "assets.no_image");
    assert_eq!(code(pe_icon(&file, -9)), "assets.no_image");
}

#[test]
fn a_256_pixel_entry_has_zero_in_its_size_bytes() {
    let file = pe(&[PeGroup {
        id: 1,
        icons: vec![PeIcon::png(1, 128), PeIcon::png(2, 256)],
    }]);
    assert_eq!(pe_icon(&file, 0).expect("icon").dimensions(), (256, 256));
}

#[test]
fn a_bmp_entry_decodes_through_an_ico_header() {
    let file = pe(&[PeGroup {
        id: 1,
        icons: vec![PeIcon {
            id: 1,
            width: 16,
            height: 16,
            bits: 32,
            data: bmp_icon(16),
        }],
    }]);
    let icon = pe_icon(&file, 0).expect("bmp icon");
    assert_eq!(icon.dimensions(), (16, 16));
}

#[test]
fn a_broken_best_entry_falls_back_to_the_next() {
    let file = pe(&[PeGroup {
        id: 1,
        icons: vec![
            PeIcon {
                id: 1,
                width: 0,
                height: 0,
                bits: 32,
                data: bomb_png(100_000, 100_000),
            },
            PeIcon::png(2, 32),
        ],
    }]);
    assert_eq!(pe_icon(&file, 0).expect("fallback").dimensions(), (32, 32));
}

#[test]
fn a_pe_without_icons_or_with_broken_headers_gives_no_image() {
    let good = pe(&[PeGroup {
        id: 1,
        icons: vec![PeIcon::png(1, 32)],
    }]);
    // No group icon at all.
    assert_eq!(code(pe_icon(&pe(&[]), 0)), "assets.no_image");
    // Not a PE: the DOS stub only, an ELF, nothing.
    assert_eq!(code(pe_icon(b"MZ", 0)), "assets.no_image");
    assert_eq!(
        code(pe_icon(b"\x7fELF\x02\x01\x01\0", 0)),
        "assets.no_image"
    );
    assert_eq!(code(pe_icon(b"", 0)), "assets.no_image");

    // e_lfanew far away, and misaligned.
    for lfanew in [0x7FFF_FFF0_u32, 0x41] {
        let mut bad = good.clone();
        bad[0x3C..0x40].copy_from_slice(&lfanew.to_le_bytes());
        assert_eq!(code(pe_icon(&bad, 0)), "assets.no_image");
    }
    // The resource directory points outside every section, or has no size.
    for (rva, size) in [(0x9000_0000_u32, 64_u32), (0x1000, 0), (0, 64)] {
        let mut bad = good.clone();
        bad[RESOURCE_DIR_OFFSET..RESOURCE_DIR_OFFSET + 4].copy_from_slice(&rva.to_le_bytes());
        bad[RESOURCE_DIR_OFFSET + 4..RESOURCE_DIR_OFFSET + 8].copy_from_slice(&size.to_le_bytes());
        assert_eq!(code(pe_icon(&bad, 0)), "assets.no_image");
    }
    // The section's file offset points past the end of the file.
    let mut bad = good.clone();
    let section = 0x44 + 20 + 240;
    bad[section + 20..section + 24].copy_from_slice(&0x7000_0000_u32.to_le_bytes());
    assert_eq!(code(pe_icon(&bad, 0)), "assets.no_image");
}

#[test]
fn nt_headers_on_a_four_byte_boundary_are_read_without_a_misaligned_reference() {
    // Windows needs only 4-byte alignment for `e_lfanew`; many real files have one that is not a
    // multiple of 8. Move the NT headers and the section table 4 bytes up.
    let mut file = pe(&[PeGroup {
        id: 1,
        icons: vec![PeIcon::png(1, 32)],
    }]);
    file.copy_within(0x40..0x1F0, 0x44);
    file[0x40..0x44].fill(0);
    file[0x3C..0x40].copy_from_slice(&0x44_u32.to_le_bytes());
    assert_eq!(pe::header_phase(&file), Some(4));
    assert_eq!(pe_icon(&file, 0).expect("icon").dimensions(), (32, 32));
    // An `e_lfanew` or `SizeOfOptionalHeader` that is not a multiple of 4 is refused up front.
    let mut odd = file.clone();
    odd[0x3C] = 0x42;
    assert_eq!(pe::header_phase(&odd), None);
    let mut odd = file;
    odd[0x44 + 20] = 241;
    assert_eq!(pe::header_phase(&odd), None);
    assert_eq!(code(pe_icon(&odd, 0)), "assets.no_image");
}

#[test]
fn a_group_that_names_a_missing_icon_gives_no_image() {
    let mut file = pe(&[PeGroup {
        id: 1,
        icons: vec![PeIcon::png(7, 32)],
    }]);
    // Change the nId in the group (the last two bytes of its one entry) to an ID with no icon.
    let group_end = file
        .windows(4)
        .rposition(|w| w == [7, 0, 0, 0])
        .expect("the nId of the entry");
    file[group_end] = 9;
    assert_eq!(code(pe_icon(&file, 0)), "assets.no_image");
}

#[test]
fn truncated_and_garbled_pe_files_never_panic() {
    let good = pe(&[PeGroup {
        id: 1,
        icons: vec![PeIcon::png(1, 32), PeIcon::png(2, 16)],
    }]);
    for cut in (0..good.len()).step_by(7) {
        let _ = pe_icon(&good[..cut], 0);
    }
    // Flip bytes across the headers and the resource directory.
    for at in (0..good.len().min(0x400)).step_by(3) {
        let mut bad = good.clone();
        bad[at] ^= 0xFF;
        let _ = pe_icon(&bad, 0);
        let _ = pe_icon(&bad, -1);
    }
}

// ---- local files and icon themes ---------------------------------------------------------------

#[test]
fn icon_files_are_read_by_their_content() {
    let dir = tempfile::tempdir().expect("tempdir");
    let write = |name: &str, bytes: &[u8]| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).expect("write");
        path.to_str().expect("utf-8").to_owned()
    };
    let exe = write(
        "game.exe",
        &pe(&[PeGroup {
            id: 1,
            icons: vec![PeIcon::png(1, 48)],
        }]),
    );
    assert_eq!(
        local::icon_from_file(&exe, 0).expect("pe").dimensions(),
        (48, 48)
    );
    // A PNG named `.ico` is still a PNG.
    let png_file = write("icon.ico", &png(20, 20));
    assert_eq!(
        local::icon_from_file(&png_file, 0)
            .expect("png")
            .dimensions(),
        (20, 20)
    );
    let elf = write("game", b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
    assert_eq!(code(local::icon_from_file(&elf, 0)), "assets.no_image");
    let svg = write("icon.svg", b"<svg/>");
    assert_eq!(code(local::icon_from_file(&svg, 0)), "assets.no_image");
    let bomb = write("bomb.png", &bomb_png(100_000, 100_000));
    assert_eq!(
        code(local::icon_from_file(&bomb, 0)),
        "assets.invalid_image"
    );
    let missing = dir.path().join("missing.exe");
    assert_eq!(
        code(local::icon_from_file(missing.to_str().expect("utf-8"), 0)),
        "validation.invalid"
    );
    assert_eq!(
        code(local::icon_from_file("relative/game.exe", 0)),
        "validation.invalid"
    );
    assert_eq!(
        code(local::icon_from_file(
            dir.path().to_str().expect("utf-8"),
            0
        )),
        "validation.invalid"
    );
}

#[test]
fn an_image_file_over_the_cap_is_refused_from_its_size() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("huge.png");
    let file = std::fs::File::create(&path).expect("create");
    let mut head = png(1, 1);
    head.truncate(16);
    std::io::Write::write_all(&mut &file, &head).expect("write");
    file.set_len(local::MAX_IMAGE_FILE_BYTES + 1).expect("grow");
    let path = path.to_str().expect("utf-8");
    assert_eq!(code(local::icon_from_file(path, 0)), "assets.invalid_image");
    assert_eq!(code(local::read_image_file(path)), "assets.invalid_image");
}

#[cfg(unix)]
#[test]
fn a_fifo_is_refused_without_blocking() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("fifo.png");
    let c_path = std::ffi::CString::new(path.to_str().expect("utf-8")).expect("c string");
    #[allow(unsafe_code)]
    // SAFETY: `mkfifo` with a valid NUL-terminated path.
    let made = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
    assert_eq!(made, 0, "mkfifo");
    let path = path.to_str().expect("utf-8");
    assert_eq!(code(local::icon_from_file(path, 0)), "validation.invalid");
    assert_eq!(code(local::read_image_file(path)), "validation.invalid");
}

#[cfg(unix)]
#[test]
fn device_nodes_and_folders_are_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    for path in [
        "/dev/null",
        "/dev/zero",
        dir.path().to_str().expect("utf-8"),
    ] {
        assert_eq!(
            code(local::icon_from_file(path, 0)),
            "validation.invalid",
            "{path}"
        );
        assert_eq!(
            code(local::read_image_file(path)),
            "validation.invalid",
            "{path}"
        );
    }
}

#[test]
fn icon_hints_are_checked_as_text() {
    let absolute = if cfg!(windows) {
        r"C:\Games\game.exe"
    } else {
        "/games/game.exe"
    };
    let ok = IconSource::from_hint(&IconHint::File {
        path: absolute.into(),
        index: 3,
    })
    .expect("absolute path");
    assert_eq!(IconSource::from_stored(&ok.to_stored()), Some(ok));
    let theme = IconSource::from_hint(&IconHint::Theme {
        name: "steam_icon_570".into(),
    })
    .expect("theme name");
    assert_eq!(IconSource::from_stored(&theme.to_stored()), Some(theme));

    for hint in [
        IconHint::File {
            path: "game.exe".into(),
            index: 0,
        },
        IconHint::File {
            path: format!("{absolute}\u{202e}"),
            index: 0,
        },
        IconHint::File {
            path: r"\\attacker\share\a.ico".into(),
            index: 0,
        },
        IconHint::Theme {
            name: "../../etc/passwd".into(),
        },
        IconHint::Theme { name: "..".into() },
        IconHint::Theme {
            name: "a\nb".into(),
        },
        IconHint::Theme {
            name: String::new(),
        },
        IconHint::Theme {
            name: "x".repeat(300),
        },
    ] {
        assert_eq!(
            code(IconSource::from_hint(&hint)),
            "validation.invalid",
            "{hint:?}"
        );
    }
    // A stored value that was tampered with is ignored.
    for stored in [
        r#"{"file":{"path":"relative.exe","index":0}}"#,
        r#"{"theme":{"name":"a/b"}}"#,
        r#"{"file":{"path":"/x","index":0,"extra":1}}"#,
        r#"{"url":{"href":"https://example.com"}}"#,
        "not json",
    ] {
        assert_eq!(IconSource::from_stored(stored), None, "{stored}");
    }
}

#[test]
fn theme_folders_are_bounded_and_absolute() {
    let dirs = local::theme_dirs(
        Some("/home/u/.local/share".into()),
        "relative/share:/usr/share::/opt/share",
    );
    let expected: Vec<std::path::PathBuf> = ["/home/u/.local/share", "/usr/share", "/opt/share"]
        .iter()
        .map(|d| std::path::Path::new(d).join("icons"))
        .collect();
    if cfg!(unix) {
        assert_eq!(dirs, expected);
    }
    let many = (0..40)
        .map(|i| format!("/d{i}"))
        .collect::<Vec<_>>()
        .join(":");
    assert!(local::theme_dirs(None, &many).len() <= 16);
}

#[test]
fn theme_icons_are_found_largest_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let icons = dir.path().join("icons");
    for size in ["32x32", "256x256", "48x48"] {
        let apps = icons.join("hicolor").join(size).join("apps");
        std::fs::create_dir_all(&apps).expect("mkdir");
        std::fs::write(apps.join("gtt_test_icon_570.png"), png(4, 4)).expect("write");
    }
    let found =
        local::find_theme_icon("gtt_test_icon_570", std::slice::from_ref(&icons)).expect("found");
    assert!(
        found.ends_with("hicolor/256x256/apps/gtt_test_icon_570.png"),
        "{found:?}"
    );
    assert_eq!(
        local::find_theme_icon("gtt_test_icon_570.png", std::slice::from_ref(&icons)),
        Some(found)
    );
    assert_eq!(
        local::find_theme_icon("gtt_test_missing_icon", std::slice::from_ref(&icons)),
        None
    );
    assert_eq!(
        local::find_theme_icon("../hicolor", std::slice::from_ref(&icons)),
        None
    );
    assert_eq!(local::find_theme_icon("..", &[icons]), None);
}

// ---- the store ---------------------------------------------------------------------------------

#[test]
fn files_get_versioned_names_and_old_versions_are_pruned() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = ImageStore::new(dir.path());
    let game = GameId::generate();
    let first = store
        .write(game, ImageKind::Icon, &png(4, 4))
        .expect("write");
    let again = store
        .write(game, ImageKind::Icon, &png(4, 4))
        .expect("write again");
    assert_eq!(first, again, "same bytes, same name");
    let second = store
        .write(game, ImageKind::Icon, &png(5, 5))
        .expect("write");
    assert_ne!(first, second);
    let hero = store
        .write(game, ImageKind::Hero, &png(6, 2))
        .expect("write hero");
    let folder = dir.path().join(game.to_string());
    std::fs::write(folder.join(".tmp-leftover"), b"x").expect("temp");
    std::fs::write(folder.join("notes.txt"), b"x").expect("other");

    let (_, kind, keep) = store::parse_relative(&second).expect("shape");
    assert_eq!(kind, ImageKind::Icon);
    store
        .prune(game, ImageKind::Icon, Some(keep))
        .expect("prune");
    let mut names: Vec<String> = std::fs::read_dir(&folder)
        .expect("read dir")
        .map(|e| e.expect("entry").file_name().into_string().expect("utf-8"))
        .collect();
    names.sort();
    let mut expected = vec![
        keep.to_owned(),
        hero.split('/').nth(1).expect("name").to_owned(),
        "notes.txt".to_owned(),
    ];
    expected.sort();
    assert_eq!(names, expected);
}

#[cfg(unix)]
#[test]
fn pruning_removes_a_link_and_never_its_target() {
    let dir = tempfile::tempdir().expect("tempdir");
    let outside = tempfile::tempdir().expect("outside");
    let target = outside.path().join("precious.db");
    std::fs::write(&target, b"data").expect("write");
    let store = ImageStore::new(dir.path());
    let game = GameId::generate();
    store
        .write(game, ImageKind::Icon, &png(2, 2))
        .expect("write");
    let link = dir.path().join(game.to_string()).join("icon.deadbeef.png");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");
    store.prune(game, ImageKind::Icon, None).expect("prune");
    assert!(!link.exists() && std::fs::symlink_metadata(&link).is_err());
    assert_eq!(std::fs::read(&target).expect("target stays"), b"data");
}

#[test]
fn only_the_exact_stored_shape_resolves() {
    let store = ImageStore::new("/images");
    let game = GameId::generate();
    let good = format!("{game}/icon.0123abcd.png");
    assert!(store.resolve(game, ImageKind::Icon, &good).is_some());
    assert!(
        store.resolve(game, ImageKind::Hero, &good).is_none(),
        "wrong kind"
    );
    let other = GameId::generate();
    assert!(
        store.resolve(other, ImageKind::Icon, &good).is_none(),
        "another game's folder"
    );
    for bad in [
        "../gtt.db".to_owned(),
        format!("{game}/../../gtt.db"),
        format!("{game}/icon.0123ABCD.png"),
        format!("{game}/icon.0123abc.png"),
        format!("{game}/icon.0123abcd.png/x"),
        format!("{game}\\icon.0123abcd.png"),
        format!("/{game}/icon.0123abcd.png"),
        format!("{game}/logo.0123abcd.png"),
        format!("{game}/icon.0123abcd.svg"),
        "C:/x/icon.0123abcd.png".to_owned(),
        String::new(),
    ] {
        assert!(
            store.resolve(game, ImageKind::Icon, &bad).is_none(),
            "{bad}"
        );
    }
}
