//! The pure rules: the format check, the ids, dates, colors and file names.

use super::*;
use crate::legacy::data::{exe_name, parse, parse_date, seconds_of};
use crate::legacy::settings_file::imported_theme_name;

#[test]
fn the_legacy_key_is_uuid5_of_the_joined_raw_values() {
    // Computed independently (Python's uuid.uuid5) from the namespace and the text.
    let key = legacy_key(
        "Starfall Odyssey",
        148_629,
        3930,
        "2025-02-20T21:14:05.1234567+01:00",
    );
    assert_eq!(key.to_string(), "f19dfac2-0006-5d55-b976-a4122490307f");
    assert_eq!(key.get_version_num(), 5);
    assert_eq!(
        session_id(key).to_string(),
        "43302c2a-cf3e-5d1d-a49b-1320c1cb647e"
    );
}

#[test]
fn the_legacy_key_of_a_fixture_entry_comes_from_the_decoded_date() {
    // The fixture writes `+` as `\u002B`, as System.Text.Json does; the key uses the decoded text.
    let entries = parse(&fixture("ordinary/data.json")).expect("parse");
    let first = &entries[0];
    assert_eq!(
        first.last_play_date.as_deref(),
        Some("2025-02-20T21:14:05.1234567+01:00")
    );
    let key = legacy_key(
        first.game_name.trim(),
        seconds_of(first.total_play),
        seconds_of(first.last_play.expect("lastPlay")),
        first.last_play_date.as_deref().expect("date"),
    );
    assert_eq!(key.to_string(), "f19dfac2-0006-5d55-b976-a4122490307f");
}

#[test]
fn minutes_and_seconds_of_sixty_or_more_count_as_what_they_say() {
    assert_eq!(seconds_of([1, 90, 75]), 3600 + 90 * 60 + 75);
    // No overflow, whatever v2's file holds.
    assert_eq!(
        seconds_of([u64::MAX, u64::MAX, u64::MAX]),
        u128::from(u64::MAX) * 3661
    );
}

#[test]
fn the_format_check_refuses_everything_v2_did_not_write() {
    let cases = [
        ("hostile/truncated.json", LegacyFailure::Damaged),
        (
            "hostile/deep-nesting-used.json",
            LegacyFailure::UnsupportedVersion,
        ),
        (
            "hostile/deep-nesting-top.json",
            LegacyFailure::UnsupportedVersion,
        ),
        (
            "hostile/top-level-object.json",
            LegacyFailure::UnsupportedVersion,
        ),
        ("hostile/null.json", LegacyFailure::UnsupportedVersion),
        (
            "hostile/entry-not-object.json",
            LegacyFailure::UnsupportedVersion,
        ),
        (
            "hostile/name-is-number.json",
            LegacyFailure::UnsupportedVersion,
        ),
        (
            "hostile/exe-path-null.json",
            LegacyFailure::UnsupportedVersion,
        ),
        (
            "hostile/exe-path-missing.json",
            LegacyFailure::UnsupportedVersion,
        ),
        (
            "hostile/negative-total.json",
            LegacyFailure::UnsupportedVersion,
        ),
        (
            "hostile/negative-last.json",
            LegacyFailure::UnsupportedVersion,
        ),
        (
            "hostile/float-total.json",
            LegacyFailure::UnsupportedVersion,
        ),
        ("hostile/beyond-u64.json", LegacyFailure::UnsupportedVersion),
        (
            "hostile/two-components.json",
            LegacyFailure::UnsupportedVersion,
        ),
        (
            "hostile/four-components.json",
            LegacyFailure::UnsupportedVersion,
        ),
        (
            "hostile/last-play-string.json",
            LegacyFailure::UnsupportedVersion,
        ),
        (
            "hostile/date-number.json",
            LegacyFailure::UnsupportedVersion,
        ),
        (
            "hostile/arguments-array.json",
            LegacyFailure::UnsupportedVersion,
        ),
        (
            "hostile/duplicate-key.json",
            LegacyFailure::UnsupportedVersion,
        ),
        ("v1/data.json", LegacyFailure::UnsupportedVersion),
    ];
    for (path, expected) in cases {
        assert_eq!(parse(&fixture(path)).err(), Some(expected), "{path}");
    }
}

#[test]
fn deep_nesting_in_a_field_the_importer_ignores_is_skipped_without_recursion() {
    let entries = parse(&fixture("hostile/deep-nesting-ignored.json")).expect("parse");
    assert_eq!(entries.len(), 1);
}

#[test]
fn an_empty_file_and_an_empty_array_have_no_entries() {
    assert!(
        parse(&fixture("empty/data.json"))
            .expect("empty")
            .is_empty()
    );
    assert!(
        parse(&fixture("empty-array/data.json"))
            .expect("[]")
            .is_empty()
    );
    assert!(parse(b" \r\n\t").expect("white space").is_empty());
    assert!(parse(b"\xEF\xBB\xBF[]").expect("BOM").is_empty());
}

#[test]
fn more_entries_than_the_limit_are_refused() {
    let entry = r#"{"gameName":"A","exePath":"","TotalPlay":[0,0,1]}"#;
    let text = format!("[{}]", vec![entry; MAX_ENTRIES + 1].join(","));
    assert_eq!(parse(text.as_bytes()).err(), Some(LegacyFailure::TooLarge));
    let text = format!("[{}]", vec![entry; MAX_ENTRIES].join(","));
    assert_eq!(
        parse(text.as_bytes()).expect("at the limit").len(),
        MAX_ENTRIES
    );
}

#[test]
fn a_file_of_tiny_entries_is_counted_before_any_entry_is_built() {
    // 16 MiB of `{},` would be millions of entries: the count stops at the limit + 1.
    let text = format!("[{}{{}}]", "{},".repeat(MAX_ENTRIES));
    assert_eq!(parse(text.as_bytes()).err(), Some(LegacyFailure::TooLarge));
    // Over the limit but damaged later: still damaged (the syntax is checked first).
    let text = format!("[{}", "{},".repeat(MAX_ENTRIES + 1));
    assert_eq!(parse(text.as_bytes()).err(), Some(LegacyFailure::Damaged));
    // An object is another version, whatever its size.
    let text = format!(
        "{{{}\"z\":0}}",
        (0..=MAX_ENTRIES)
            .map(|n| format!("\"k{n}\":0,"))
            .collect::<String>()
    );
    assert_eq!(
        parse(text.as_bytes()).err(),
        Some(LegacyFailure::UnsupportedVersion)
    );
}

#[test]
fn dates_with_an_offset_are_that_instant() {
    let zone = TimeZone::fixed(jiff::tz::offset(9));
    let ms = |text: &str| parse_date(text, &zone);
    // 21:14:05.123 at +01:00 is 20:14:05.123 UTC; the 7-digit fraction is cut to milliseconds.
    assert_eq!(
        ms("2025-02-20T21:14:05.1234567+01:00"),
        Some(1_740_082_445_123)
    );
    assert_eq!(ms("2025-02-20T20:14:05.1234567Z"), Some(1_740_082_445_123));
    assert_eq!(ms("2025-02-20T15:14:05-05:00"), Some(1_740_082_445_000));
}

#[test]
fn dates_without_an_offset_are_local_time_of_the_importing_pc() {
    let at = |hours: i8| {
        parse_date(
            "2025-02-20T23:30:00",
            &TimeZone::fixed(jiff::tz::offset(hours)),
        )
    };
    let utc = at(0).expect("utc");
    assert_eq!(at(2), Some(utc - 2 * 3_600_000));
    assert_eq!(at(-5), Some(utc + 5 * 3_600_000));
}

#[test]
fn a_local_time_in_a_dst_gap_or_fold_is_taken_as_jiff_compatible() {
    let zone = TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").expect("posix zone");
    // 02:30 does not exist on 2025-03-30: the later reading, 03:30 CEST = 01:30 UTC.
    assert_eq!(
        parse_date("2025-03-30T02:30:00", &zone),
        parse_date("2025-03-30T01:30:00Z", &zone)
    );
    // 02:30 happens twice on 2025-10-26: the earlier one, at +02:00 = 00:30 UTC.
    assert_eq!(
        parse_date("2025-10-26T02:30:00", &zone),
        parse_date("2025-10-26T00:30:00Z", &zone)
    );
}

#[test]
fn values_that_are_not_dotnet_dates_are_refused() {
    let zone = TimeZone::UTC;
    for text in [
        "yesterday",
        "",
        "2025-02-20",
        "2025-02-20 10:00:00",
        "2025-02-20T10:00",
        "2025-02-20T10:00:00.",
        "2025-02-20T10:00:00.1234567890",
        "2025-02-20T10:00:00+0100",
        "2025-02-20T10:00:00+01",
        "2025-02-20T10:00:00z",
        "2025-02-20T10:00:00[Europe/Budapest]",
        "2025-02-20T10:00:00+01:00[Europe/Budapest]",
        "2025-02-30T10:00:00Z",
        "2025-02-20T25:00:00Z",
        "+2025-02-20T10:00:00Z",
        "2025-02-20T10:00:00Z\u{202e}",
        "２０２５-02-20T10:00:00Z",
    ] {
        assert_eq!(parse_date(text, &zone), None, "{text:?}");
    }
}

#[test]
fn wpf_colors_move_their_alpha_to_the_end() {
    assert_eq!(wpf_to_css("#FF3377A6").as_deref(), Some("#3377A6FF"));
    assert_eq!(wpf_to_css("#8000ff00").as_deref(), Some("#00FF0080"));
    assert_eq!(wpf_to_css("#1E2030").as_deref(), Some("#1E2030"));
    assert_eq!(wpf_to_css("#f0c").as_deref(), Some("#FF00CC"));
    assert_eq!(wpf_to_css("#ABCD").as_deref(), Some("#BBCCDDAA"));
    assert_eq!(wpf_to_css(" #123456 ").as_deref(), Some("#123456"));
    for bad in [
        "",
        "#",
        "red",
        "#12345",
        "#1234567",
        "#123456789",
        "#GGGGGG",
        "123456",
        "#12 456",
        "url(https://example.com/x)",
        "#123456; background: red",
        "#１２３４５６",
    ] {
        assert_eq!(wpf_to_css(bad), None, "{bad:?}");
    }
}

#[test]
fn the_exe_name_matcher_comes_from_the_windows_file_name() {
    let cases = [
        (r"C:\Games\Starfall\starfall.exe", Some("starfall.exe")),
        ("C:/Games/Forward/Forward.EXE", Some("Forward.EXE")),
        (r"\\fileserver\games\share.exe", Some("share.exe")),
        (r"\\?\C:\Games\device.exe", Some("device.exe")),
        (r"games\relative.exe", Some("relative.exe")),
        ("plain.exe", Some("plain.exe")),
        (r"C:\Games\stream.exe:evil", None),
        (r"C:\Games\stream:evil.exe", None),
        ("C:\\Games\\safe\u{202e}exe.gnp", None),
        ("C:\\Games\\a\u{200b}.exe", None),
        (r"C:\Games\launcher.bat", None),
        (r"C:\Games\.exe", None),
        (r"C:\Games\ spaced.exe", None),
        (r"C:\Games\what?.exe", None),
        (r"C:\Games\", None),
        ("", None),
    ];
    for (path, expected) in cases {
        assert_eq!(exe_name(path).as_deref(), expected, "{path:?}");
    }
}

#[test]
fn theme_names_dark_and_light_get_a_v2_suffix() {
    assert_eq!(imported_theme_name("Dark").as_deref(), Ok("Dark (v2)"));
    assert_eq!(imported_theme_name(" light ").as_deref(), Ok("light (v2)"));
    assert_eq!(imported_theme_name("Pink").as_deref(), Ok("Pink"));
    assert_eq!(imported_theme_name("Darker").as_deref(), Ok("Darker"));
    for bad in ["", "   ", "Ev\u{202e}il", "a\nb", &"x".repeat(101)] {
        assert_eq!(
            imported_theme_name(bad),
            Err(ThemeSkipReason::InvalidName),
            "{bad:?}"
        );
    }
}

#[test]
fn the_unsupported_message_is_exact_and_links_the_release() {
    let error = CoreError::from(LegacyFailure::UnsupportedVersion);
    let payload = crate::error::ErrorPayload::from(&error);
    assert_eq!(payload.code, "legacy.unsupported_version");
    assert_eq!(
        payload.message,
        "This data was not created by Gameplay Time Tracker 2.0.0. Download v2.0.0 from the \
         releases page, open it once so it converts your data, then run the import again."
    );
    assert_eq!(
        payload.details,
        Some(serde_json::json!({ "release_url": V2_RELEASE_URL }))
    );
}
