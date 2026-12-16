//! The validator against the built-in themes and hostile input.

use serde_json::json;

use super::*;

fn dark() -> Value {
    DARK.clone()
}

fn light() -> Value {
    LIGHT.clone()
}

/// The Dark document with one value replaced.
fn with(path: &str, value: Value) -> Value {
    let mut doc = dark();
    let (section, key) = path.split_once('.').expect("dotted");
    doc[section][key] = value;
    doc
}

fn ok(value: &Value) -> Validated {
    validate_value(value).expect("valid document")
}

fn issue_at<'a>(validated: &'a Validated, path: &str) -> Option<&'a ThemeIssue> {
    validated.issues.iter().find(|i| i.path == path)
}

#[test]
fn the_built_in_themes_are_complete_and_valid() {
    for (text, builtin, scheme) in [
        (DARK_JSON, &*DARK, ColorScheme::Dark),
        (LIGHT_JSON, &*LIGHT, ColorScheme::Light),
    ] {
        let root: Value = serde_json::from_str(text).expect("json");
        let root = root.as_object().expect("object");
        // Built with no fallback at all: every value comes from the file.
        assert_eq!(
            normalise(root, &Value::Null, scheme).issues,
            [],
            "{scheme:?}"
        );
        let validated = validate_text(text.as_bytes()).expect("valid");
        assert_eq!(validated.issues, []);
        assert_eq!(validated.color_scheme, scheme);
        assert_eq!(&validated.document, builtin);
        // Nothing was added or dropped: the file is exactly the normalised document.
        let file: Value = serde_json::from_str(text).expect("json");
        assert_eq!(&file, builtin);
    }
}

#[test]
fn the_built_in_themes_have_the_adr_0017_values() {
    assert_eq!(DARK["colors"]["footer"], "#2C6893");
    assert_eq!(DARK["colors"]["textMuted"], "#B0B8D9");
    assert_eq!(LIGHT["colors"]["background"], "#F3F5FA");
    assert_eq!(LIGHT["effects"]["shadowStrength"], 0.15);
    assert_eq!(LIGHT["shape"], DARK["shape"]);
    assert_eq!(LIGHT["motion"], DARK["motion"]);
}

#[test]
fn a_valid_document_passes_unchanged() {
    let doc = with("colors.text", json!("#abc"));
    let validated = ok(&doc);
    assert_eq!(validated.issues, []);
    assert_eq!(validated.document, doc);
    assert_eq!(validated.color_scheme, ColorScheme::Dark);
}

#[test]
fn colors_accept_the_three_forms_only() {
    for good in [
        "#abc",
        "#ABC",
        "#a1b2c3",
        "#A1B2C3",
        "#a1b2c3d4",
        "#00000000",
    ] {
        let validated = ok(&with("colors.text", json!(good)));
        assert_eq!(validated.issues, [], "{good}");
        assert_eq!(validated.document["colors"]["text"], good);
    }
    for bad in [
        "red",
        "transparent",
        "#ff",
        "#abcd",
        "#fffff",
        "#fffffff",
        "#fffffffff",
        "#ggg",
        " #fff",
        "#fff ",
        "#fff;",
        "#fff\n",
        "\n#fff",
        "fff",
        "#fff) ; background:url(x)",
        "red; background: url(https://attacker.example/x)",
        "var(--x)",
        "rgb(0,0,0)",
        "#\u{FF10}\u{FF10}\u{FF10}", // full-width digits
        "#é1é",
        "",
        "#",
    ] {
        let validated = ok(&with("colors.text", json!(bad)));
        assert_eq!(
            issue_at(&validated, "colors.text").map(|i| i.code),
            Some(ThemeIssueCode::Invalid),
            "{bad:?}"
        );
        assert_eq!(
            validated.document["colors"]["text"], DARK["colors"]["text"],
            "{bad:?}"
        );
    }
}

#[test]
fn values_of_the_wrong_type_are_replaced() {
    for (path, value) in [
        ("colors.text", json!(0xff_ff_ff)),
        ("colors.text", json!(null)),
        ("colors.text", json!(["#fff"])),
        ("colors.text", json!({ "value": "#fff" })),
        ("colors.text", json!(true)),
        ("shape.radiusSmall", json!("4")),
        ("shape.radiusSmall", json!("4px")),
        ("shape.radiusSmall", json!(null)),
        ("shape.radiusSmall", json!([4])),
        ("shape.radiusSmall", json!(true)),
        ("effects.shadows", json!(1)),
        ("effects.shadows", json!("true")),
        ("effects.shadows", json!(null)),
        ("motion.durationScale", json!("NaN")),
        ("motion.durationScale", json!("Infinity")),
        ("motion.durationScale", json!("-Infinity")),
        ("motion.durationScale", json!("1e999")),
    ] {
        let validated = ok(&with(path, value.clone()));
        assert_eq!(
            issue_at(&validated, path).map(|i| i.code),
            Some(ThemeIssueCode::Invalid),
            "{path} = {value}"
        );
        let (section, key) = path.split_once('.').expect("dotted");
        assert_eq!(validated.document[section][key], DARK[section][key]);
    }
}

#[test]
fn numbers_must_be_inside_their_range() {
    for (path, value, valid) in [
        ("shape.radiusSmall", json!(0), true),
        ("shape.radiusSmall", json!(32), true),
        ("shape.radiusSmall", json!(2.5), true),
        ("shape.radiusSmall", json!(-1), false),
        ("shape.radiusSmall", json!(32.0001), false),
        ("shape.radiusSmall", json!(1e300), false),
        ("shape.radiusSmall", json!(u64::MAX), false),
        ("shape.radiusSmall", json!(i64::MIN), false),
        ("effects.shadowStrength", json!(1), true),
        ("effects.shadowStrength", json!(1.01), false),
        ("motion.durationScale", json!(0.25), true),
        ("motion.durationScale", json!(0.2), false),
        ("motion.durationScale", json!(3), true),
        ("motion.durationScale", json!(3.5), false),
    ] {
        let validated = ok(&with(path, value.clone()));
        let (section, key) = path.split_once('.').expect("dotted");
        if valid {
            assert_eq!(validated.issues, [], "{path} = {value}");
            assert_eq!(validated.document[section][key], value);
        } else {
            assert!(issue_at(&validated, path).is_some(), "{path} = {value}");
            assert_eq!(validated.document[section][key], DARK[section][key]);
        }
    }
}

#[test]
fn json_without_nan_or_infinity_refuses_them_while_parsing() {
    for text in [
        r#"{"version":1,"motion":{"durationScale":NaN}}"#,
        r#"{"version":1,"motion":{"durationScale":Infinity}}"#,
        r#"{"version":1,"motion":{"durationScale":-Infinity}}"#,
        r#"{"version":1,"motion":{"durationScale":1e999}}"#,
    ] {
        assert_eq!(
            validate_text(text.as_bytes()),
            Err(DocumentError::InvalidJson),
            "{text}"
        );
    }
}

#[test]
fn unknown_keys_are_dropped_and_reported() {
    let mut doc = dark();
    doc["author"] = json!("someone");
    doc["colors"]["sidebar"] = json!("#fff");
    doc["colors"]["text; background:url(x)"] = json!("#fff");
    doc["extra"] = json!({ "nested": { "deep": [1, 2, 3] } });
    let validated = ok(&doc);
    assert_eq!(validated.document, dark());
    let mut paths: Vec<&str> = validated.issues.iter().map(|i| i.path.as_str()).collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [
            "author",
            "colors.sidebar",
            "colors.text; background:url(x)",
            "extra"
        ]
    );
    assert!(
        validated
            .issues
            .iter()
            .all(|i| i.code == ThemeIssueCode::UnknownKey)
    );
}

#[test]
fn the_name_of_an_exported_file_is_metadata() {
    let mut doc = dark();
    doc["name"] = json!("My theme");
    let validated = ok(&doc);
    assert_eq!(validated.issues, []);
    assert_eq!(validated.document, dark());
    assert_eq!(validated.name.as_deref(), Some("My theme"));

    doc["name"] = json!(42);
    assert_eq!(ok(&doc).name, None);
    doc["name"] = json!("x".repeat(100_000));
    assert_eq!(ok(&doc).name.map(|n| n.chars().count()), Some(1024));
}

#[test]
fn reported_keys_are_cleaned_and_capped() {
    let mut doc = dark();
    doc["a\u{202E}b\u{0000}c\u{200B}d"] = json!(1);
    let validated = ok(&doc);
    assert_eq!(validated.issues[0].path, "a?b?c?d");

    let mut doc = dark();
    doc[format!("{}😀tail", "x".repeat(63))] = json!(1);
    let validated = ok(&doc);
    assert_eq!(validated.issues[0].path, format!("{}😀…", "x".repeat(63)));

    let mut doc = dark();
    for i in 0..10_000 {
        doc[format!("k{i}")] = json!(i);
    }
    let validated = ok(&doc);
    assert_eq!(validated.issues.len(), MAX_ISSUES);
    assert!(
        validated.issues[MAX_ISSUES - 1]
            .message
            .contains("further unknown keys")
    );
}

#[test]
fn missing_sections_and_values_are_reported_and_filled() {
    let mut doc = dark();
    doc.as_object_mut().expect("object").remove("motion");
    doc["shape"] = json!([1, 2, 3]);
    doc["colors"]
        .as_object_mut()
        .expect("object")
        .remove("text");
    let validated = ok(&doc);
    assert_eq!(validated.document, dark());
    let issues: Vec<(&str, ThemeIssueCode)> = validated
        .issues
        .iter()
        .map(|i| (i.path.as_str(), i.code))
        .collect();
    assert_eq!(
        issues,
        [
            ("colors.text", ThemeIssueCode::Missing),
            ("shape", ThemeIssueCode::Invalid),
            ("motion", ThemeIssueCode::Missing),
        ]
    );
}

#[test]
fn gaps_are_filled_from_the_built_in_theme_with_the_same_color_scheme() {
    // A light background: Light's values.
    let validated = ok(&json!({ "version": 1, "colors": { "background": "#FAFAFA" } }));
    assert_eq!(validated.color_scheme, ColorScheme::Light);
    assert_eq!(validated.document["colors"]["background"], "#FAFAFA");
    for key in ["text", "surface", "buttonText", "footer"] {
        assert_eq!(
            validated.document["colors"][key],
            light()["colors"][key],
            "{key}"
        );
    }
    assert_eq!(validated.document["effects"], light()["effects"]);

    // A dark background: Dark's.
    let validated = ok(&json!({ "version": 1, "colors": { "background": "#101010" } }));
    assert_eq!(validated.color_scheme, ColorScheme::Dark);
    assert_eq!(
        validated.document["colors"]["surface"],
        dark()["colors"]["surface"]
    );

    // No usable background: dark, with Dark's background.
    for background in [json!(null), json!("white"), json!(16_777_215), json!({})] {
        let validated = ok(&json!({
            "version": 1,
            "colors": { "background": background, "text": "#000000" }
        }));
        assert_eq!(validated.color_scheme, ColorScheme::Dark, "{background}");
        assert_eq!(
            validated.document["colors"]["background"],
            dark()["colors"]["background"]
        );
        assert_eq!(validated.document["colors"]["text"], "#000000");
    }
    let validated = ok(&json!({ "version": 1 }));
    assert_eq!(validated.document, dark());
}

#[test]
fn the_luminance_threshold_is_0_179() {
    assert_eq!(scheme_of_background(Some("#757575")), ColorScheme::Dark);
    assert_eq!(scheme_of_background(Some("#767676")), ColorScheme::Light);
    assert_eq!(scheme_of_background(Some("#000")), ColorScheme::Dark);
    assert_eq!(scheme_of_background(Some("#FFF")), ColorScheme::Light);
    // Alpha is ignored.
    assert_eq!(scheme_of_background(Some("#FFFFFF00")), ColorScheme::Light);
    assert_eq!(scheme_of_background(Some("nope")), ColorScheme::Dark);
    assert_eq!(scheme_of_background(None), ColorScheme::Dark);
    let white = relative_luminance([255, 255, 255, 255]);
    assert!((white - 1.0).abs() < 1e-9, "{white}");
}

#[test]
fn hex_colors_parse_to_channels() {
    assert_eq!(parse_hex_color("#abc"), Some([0xaa, 0xbb, 0xcc, 255]));
    assert_eq!(parse_hex_color("#A1B2C3"), Some([0xa1, 0xb2, 0xc3, 255]));
    assert_eq!(parse_hex_color("#a1b2c3d4"), Some([0xa1, 0xb2, 0xc3, 0xd4]));
    assert_eq!(parse_hex_color("#a1b2c3d"), None);
    assert_eq!(parse_hex_color("a1b2c3"), None);
    assert_eq!(background_rgb(&dark()), [0x1e, 0x20, 0x30]);
    assert_eq!(background_rgb(&json!({})), [0x1e, 0x20, 0x30]);
}

#[test]
fn documents_that_cannot_be_used_are_refused() {
    for (value, error) in [
        (json!(null), DocumentError::NotObject),
        (json!([]), DocumentError::NotObject),
        (json!("{\"version\":1}"), DocumentError::NotObject),
        (json!(1), DocumentError::NotObject),
        (json!(true), DocumentError::NotObject),
        (json!({}), DocumentError::UnsupportedVersion),
        (json!({ "version": 0 }), DocumentError::UnsupportedVersion),
        (json!({ "version": "1" }), DocumentError::UnsupportedVersion),
        (json!({ "version": 1.5 }), DocumentError::UnsupportedVersion),
        (json!({ "version": -1 }), DocumentError::UnsupportedVersion),
        (
            json!({ "version": null }),
            DocumentError::UnsupportedVersion,
        ),
        (json!({ "version": 2 }), DocumentError::NewerVersion),
        (json!({ "version": 1e300 }), DocumentError::NewerVersion),
    ] {
        assert_eq!(validate_value(&value), Err(error), "{value}");
    }
    assert!(validate_value(&json!({ "version": 1.0 })).is_ok());
    let error = CoreError::from(DocumentError::NewerVersion);
    assert_eq!(error.code(), "validation.invalid");
}

#[test]
fn text_must_be_json() {
    for text in [
        &b""[..],
        b"   ",
        b"{",
        b"{\"version\":1,}",
        b"\xff\xfe{}",
        b"{\"version\":1} trailing",
        b"// comment\n{\"version\":1}",
    ] {
        assert_eq!(
            validate_text(text),
            Err(DocumentError::InvalidJson),
            "{}",
            String::from_utf8_lossy(text)
        );
    }
    let mut with_bom = b"\xEF\xBB\xBF".to_vec();
    with_bom.extend_from_slice(DARK_JSON.as_bytes());
    assert_eq!(validate_text(&with_bom).map(|v| v.document), Ok(dark()));
}

#[test]
fn deep_nesting_is_refused_by_the_parser_without_a_crash() {
    let depth = 100_000;
    let text = format!(
        "{{\"version\":1,\"colors\":{}{}}}",
        "[".repeat(depth),
        "]".repeat(depth)
    );
    assert_eq!(
        validate_text(text.as_bytes()),
        Err(DocumentError::InvalidJson)
    );
    // Nesting the parser accepts is dropped at the second level, unread.
    let text = format!(
        "{{\"version\":1,\"colors\":{{\"text\":{}1{}}}}}",
        "[".repeat(100),
        "]".repeat(100)
    );
    let validated = validate_text(text.as_bytes()).expect("parses");
    assert_eq!(
        validated.document["colors"]["text"],
        dark()["colors"]["text"]
    );
}

#[test]
fn the_size_cap_is_256_kib() {
    // Text: exactly the limit passes the size check, one byte more is refused before parsing.
    let base = r#"{"version":1,"pad":""}"#;
    let pad = MAX_THEME_BYTES - base.len();
    let text = format!(r#"{{"version":1,"pad":"{}"}}"#, "x".repeat(pad));
    assert_eq!(text.len(), MAX_THEME_BYTES);
    assert!(validate_text(text.as_bytes()).is_ok());
    let text = format!(r#"{{"version":1,"pad":"{}"}}"#, "x".repeat(pad + 1));
    assert_eq!(validate_text(text.as_bytes()), Err(DocumentError::TooLarge));
    // Not JSON at all, but too large: the size is checked first.
    assert_eq!(
        validate_text(&vec![b'{'; MAX_THEME_BYTES + 1]),
        Err(DocumentError::TooLarge)
    );

    // A parsed value: measured as compact JSON.
    let value = json!({ "version": 1, "pad": "x".repeat(pad) });
    assert!(validate_value(&value).is_ok());
    let value = json!({ "version": 1, "pad": "x".repeat(pad + 1) });
    assert_eq!(validate_value(&value), Err(DocumentError::TooLarge));
    let value = json!({ "version": 1, "colors": { "text": "#".repeat(10 * MAX_THEME_BYTES) } });
    assert_eq!(validate_value(&value), Err(DocumentError::TooLarge));
}

#[test]
fn a_huge_string_value_inside_the_cap_is_just_invalid() {
    let value = with("colors.text", json!(format!("#{}", "f".repeat(200_000))));
    let validated = ok(&value);
    assert_eq!(
        issue_at(&validated, "colors.text").map(|i| i.code),
        Some(ThemeIssueCode::Invalid)
    );
    // The issue does not echo the value.
    assert!(validated.issues.iter().all(|i| i.message.len() < 200));
}

#[test]
fn the_output_holds_only_token_values() {
    // Whatever goes in, every string in the output is a color from the token list, every
    // number is in range, and there are no other keys.
    let hostile = json!({
        "version": 1,
        "name": "</style><script>alert(1)</script>",
        "colors": {
            "background": "#fff; background: url(https://attacker.example)",
            "text": "expression(alert(1))",
            "__proto__": { "polluted": true },
        },
        "shape": { "radiusSmall": "calc(100vw)", "constructor": 1 },
        "effects": "none",
        "motion": { "enabled": "yes", "durationScale": -1 },
    });
    let validated = ok(&hostile);
    assert_eq!(validated.document, dark());
}
