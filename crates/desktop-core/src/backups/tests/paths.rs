//! The path rules of a snapshot's relative paths (cloud.md § Snapshots).

use crate::backups::paths::{MAX_RELATIVE_PATH_BYTES, PathRule, check_relative_path};

#[track_caller]
fn refused(path: &str, rule: PathRule) {
    assert_eq!(check_relative_path(path), Err(rule), "{path:?}");
}

#[test]
fn plain_paths_pass() {
    for path in [
        "save.dat",
        "slot 1/save.dat",
        "a/b/c/d.sav",
        ".hidden",
        "a/.config",
        "con-fig.txt",
        "CONSOLE",
        "COM10",
        "LPT00.txt",
        "comma.txt",
        "nul_file",
        "auxiliary",
        "Ünïcödé/セーブ.dat",
        "😀 save",
        "a..b",
        "x .y",
    ] {
        assert_eq!(check_relative_path(path), Ok(()), "{path:?}");
    }
}

#[test]
fn empty_and_absolute_paths_are_refused() {
    refused("", PathRule::Empty);
    refused("/save.dat", PathRule::Absolute);
    refused("/", PathRule::Absolute);
}

#[test]
fn empty_segments_are_refused() {
    refused("a//b", PathRule::EmptySegment);
    refused("a/", PathRule::EmptySegment);
    refused("a/b/", PathRule::EmptySegment);
}

#[test]
fn dot_segments_are_refused() {
    refused("..", PathRule::TrailingDotOrSpace);
    refused("../x", PathRule::TrailingDotOrSpace);
    refused("a/../b", PathRule::TrailingDotOrSpace);
    refused("a/..", PathRule::TrailingDotOrSpace);
    refused(".", PathRule::TrailingDotOrSpace);
    refused("a/./b", PathRule::TrailingDotOrSpace);
}

#[test]
fn a_trailing_dot_or_space_is_refused_in_every_segment() {
    refused("x.", PathRule::TrailingDotOrSpace);
    refused("x ", PathRule::TrailingDotOrSpace);
    refused("folder./x", PathRule::TrailingDotOrSpace);
    refused("folder /x", PathRule::TrailingDotOrSpace);
    refused("a/b...", PathRule::TrailingDotOrSpace);
}

#[test]
fn backslashes_and_colons_are_refused() {
    refused(r"a\b", PathRule::Backslash);
    refused(r"\\server\share", PathRule::Backslash);
    refused("a:b", PathRule::Colon);
    refused("C:/x", PathRule::Colon);
    refused("save.dat:stream", PathRule::Colon);
    refused("c:", PathRule::Colon);
}

#[test]
fn nul_and_control_characters_are_refused() {
    refused("a\0b", PathRule::Control);
    refused("a\nb", PathRule::Control);
    refused("a\rb", PathRule::Control);
    refused("a\tb", PathRule::Control);
    refused("a\u{1b}[31m", PathRule::Control);
    refused("a\u{7f}", PathRule::Control);
    refused("a\u{85}", PathRule::Control);
}

#[test]
fn device_names_are_refused_with_or_without_an_extension_in_any_case() {
    for name in [
        "CON",
        "con",
        "Con",
        "PRN",
        "AUX",
        "NUL",
        "COM1",
        "com9",
        "LPT1",
        "lpt9",
        "CON.txt",
        "con.tar.gz",
        "aux.",
        "NUL.sav",
        "COM1.log",
        "LPT3.dat",
        "CON .txt",
        "CONIN$",
        "conout$",
        "COM\u{b9}",
        "lpt\u{b2}.x",
        "COM\u{b3}",
    ] {
        // `aux.` also ends in a dot; whichever rule comes first, it is refused.
        assert!(check_relative_path(name).is_err(), "{name:?}");
        assert!(
            check_relative_path(&format!("saves/{name}")).is_err(),
            "{name:?}"
        );
        assert!(
            check_relative_path(&format!("{name}/save.dat")).is_err(),
            "{name:?}"
        );
    }
    refused("CON.txt", PathRule::DeviceName);
    refused("saves/nul", PathRule::DeviceName);
}

/// Microsoft lists COM0 and LPT0 as reserved; cloud.md does not. The desktop refuses them.
#[test]
fn com0_and_lpt0_are_device_names_on_the_desktop() {
    for name in ["COM0", "com0.sav", "LPT0", "lpt0.txt", "saves/LPT0/x"] {
        refused(name, PathRule::DeviceName);
    }
}

/// Windows cannot store `< > " | ? *` in a name: a snapshot made on Linux could not restore.
#[test]
fn characters_that_windows_cannot_store_are_refused() {
    for name in [
        "a<b",
        "a>b",
        "say \"hi\"",
        "a|b",
        "what?",
        "*.sav",
        "saves/x?/y",
    ] {
        refused(name, PathRule::ReservedCharacter);
    }
    assert_eq!(check_relative_path("a&b (1)[2]{3}#'!%.sav"), Ok(()));
}

#[test]
fn the_length_limit_is_1024_bytes() {
    let longest = "a".repeat(MAX_RELATIVE_PATH_BYTES);
    assert_eq!(check_relative_path(&longest), Ok(()));
    refused(&format!("{longest}b"), PathRule::TooLong);
    // Bytes, not characters: 512 two-byte characters fit, one more does not.
    let wide = "é".repeat(MAX_RELATIVE_PATH_BYTES / 2);
    assert_eq!(check_relative_path(&wide), Ok(()));
    refused(&format!("{wide}é"), PathRule::TooLong);
}
