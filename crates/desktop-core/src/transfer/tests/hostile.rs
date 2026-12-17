//! Files that must be refused, with the place of the failure and never its value.

use std::io::Read;

use super::*;

/// The `details` of an error, or `null`.
fn details(error: &CoreError) -> Value {
    payload(error).details.unwrap_or(Value::Null)
}

/// A file with one game, `1`, to hang entries on.
fn with_game() -> Value {
    let mut file = base();
    push(&mut file, "games", game(1, "Hades"));
    file
}

#[test]
fn an_empty_file_passes() {
    let checked = checked(&base()).expect("valid");
    assert!(checked.games.is_empty());
}

#[test]
fn text_that_is_no_complete_json_object_is_refused() {
    let text = serde_json::to_string(&with_game()).expect("json");
    for cut in [0, 1, text.len() / 2, text.len() - 1] {
        let error = check::check(&text.as_bytes()[..cut], &context()).expect_err("truncated");
        assert_eq!(error.code(), "transfer.invalid_file");
    }
    for bad in [
        &b"[]"[..],
        b"null",
        b"\"gtt-export\"",
        b"\xff\xfe{}",
        b"\xef\xbb\xbf{\"format\":\"gtt-export\"}",
        b"{\"format\":\"gtt-export\",\"version\":1",
    ] {
        let error = check::check(bad, &context()).expect_err("not a file");
        assert_eq!(error.code(), "transfer.invalid_file", "{bad:?}");
    }
}

#[test]
fn the_format_and_the_version_are_checked_first() {
    let mut file = base();
    file["format"] = json!("gtt-theme");
    assert_eq!(field_of(&refused(&file)), None);
    assert_eq!(details(&refused(&file))["array"], "format");
    file.as_object_mut().expect("object").remove("format");
    assert_eq!(details(&refused(&file))["array"], "format");

    for version in [json!(0), json!(-1), json!("1"), json!(1.5), json!(null)] {
        let mut file = base();
        file["version"] = version.clone();
        let error = refused(&file);
        assert_eq!(error.code(), "transfer.invalid_file", "{version}");
        assert_eq!(details(&error)["array"], "version");
    }

    for (version, found) in [(json!(3), 3_u64), (json!(u64::MAX), u64::MAX)] {
        let mut file = base();
        file["version"] = version;
        // A newer file may hold anything: the version is refused before the rest is read.
        file["games"] = json!("a field that version 3 changed");
        file["brand_new_field"] = json!(true);
        let error = refused(&file);
        assert_eq!(error.code(), "transfer.unsupported_version");
        assert_eq!(details(&error), json!({ "found": found, "supported": 2 }));
        let message = error.to_string();
        assert!(message.contains(&found.to_string()) && message.contains("Update GTT"));
    }
}

/// The reader of an M3 build supports version 1 only: the same gate refuses a version 2 file
/// (what this build writes) with `transfer.unsupported_version`, before anything else is read.
#[test]
fn an_m3_reader_refuses_a_version_2_file() {
    let mut file = base();
    file["version"] = json!(2);
    file["backup_configs"] = json!([{ "game_id": uid(1), "save_path": "/games/saves" }]);
    let text = serde_json::to_string(&file).expect("json");
    let error = check::version_gate(&text, 1).expect_err("unsupported in M3");
    assert_eq!(error.code(), "transfer.unsupported_version");
    assert_eq!(details(&error), json!({ "found": 2, "supported": 1 }));
    assert_eq!(check::version_gate(&text, 2).expect("this build"), 2);
    file["version"] = json!(1);
    let text = serde_json::to_string(&file).expect("json");
    assert_eq!(
        check::version_gate(&text, 1).expect("M3 reads version 1"),
        1
    );
}

#[test]
fn unknown_fields_are_refused_at_every_level() {
    let mut file = base();
    file["secrets"] = json!({ "sgdb_api_key": "abc" });
    let error = refused(&file);
    assert_eq!(field_of(&error).as_deref(), Some("secrets"));

    for (array, entry, planted) in [
        ("games", game(1, "Hades"), "icon_path"),
        ("games", game(1, "Hades"), "hero_path"),
        ("games", game(1, "Hades"), "icon_source"),
        ("games", game(1, "Hades"), "added_by_id"),
        (
            "launch_configs",
            config(2, 1, &absolute("a.exe")),
            "confirmed_hash",
        ),
        (
            "launch_configs",
            config(2, 1, &absolute("a.exe")),
            "target_key",
        ),
        ("processes", process(3, 1, "exe_name", "a.exe"), "comment"),
        (
            "sessions",
            session(4, 1, NOW - 2 * HOUR, NOW - HOUR),
            "local_user_id",
        ),
        (
            "sessions",
            session(4, 1, NOW - 2 * HOUR, NOW - HOUR),
            "last_activity_at",
        ),
        ("themes", theme(5, "Night"), "is_builtin"),
    ] {
        let mut file = with_game();
        let mut entry = entry;
        entry[planted] = json!("AAAA");
        if array == "games" {
            file["games"] = json!([entry]);
        } else {
            push(&mut file, array, entry);
        }
        let error = refused(&file);
        assert_eq!(field_of(&error).as_deref(), Some(planted), "{array}");
        assert_eq!(details(&error)["array"], array);
        assert_eq!(details(&error)["index"], 0);
    }

    let mut file = base();
    file["backup_configs"] = json!([{ "game_id": uid(1), "save_path": "/home/x" }]);
    let error = refused(&file);
    assert_eq!(details(&error)["array"], "backup_configs");
}

#[tokio::test]
async fn a_planted_field_never_lands_in_the_database() {
    let core = core().await;
    let mut file = with_game();
    let mut entry = config(2, 1, &absolute("a.exe"));
    entry["confirmed_hash"] = json!("00".repeat(32));
    push(&mut file, "launch_configs", entry);
    let error = import(&core, &file, ImportMode::Merge)
        .await
        .expect_err("planted");
    assert_eq!(error.code(), "transfer.invalid_file");
    assert_eq!(count(&core, "game").await, 0);
    assert_eq!(count(&core, "game_launch_config").await, 0);
}

#[test]
fn wrong_types_name_the_field() {
    for (array, entry, field, value) in [
        ("games", game(1, "Hades"), "imported_seconds", json!("10")),
        ("games", game(1, "Hades"), "is_deleted", json!(0)),
        ("games", game(1, "Hades"), "sgdb_id", json!(1.5)),
        ("games", game(1, "Hades"), "name", json!(null)),
        ("games", game(1, "Hades"), "created_at", json!(1e20)),
        (
            "games",
            game(1, "Hades"),
            "created_at",
            json!(9_223_372_036_854_775_808_u64),
        ),
        ("launch_configs", config(2, 1, "/x"), "kind", json!("shell")),
        (
            "processes",
            process(3, 1, "exe_name", "a"),
            "match_kind",
            json!("regex"),
        ),
        ("sessions", session(4, 1, 0, 1), "source", json!("cloud")),
        (
            "sessions",
            session(4, 1, 0, 1),
            "started_at",
            json!("yesterday"),
        ),
        ("sessions", session(4, 1, 0, 1), "ended_at", json!(null)),
        ("themes", theme(5, "Night"), "document", json!(null)),
    ] {
        let mut file = with_game();
        let mut entry = entry;
        entry[field] = value.clone();
        if array == "games" {
            file["games"] = json!([entry]);
        } else {
            push(&mut file, array, entry);
        }
        let error = refused(&file);
        assert_eq!(
            field_of(&error).as_deref(),
            Some(field),
            "{array}.{field} = {value}"
        );
    }
    let mut file = base();
    file["games"] = json!({ "not": "an array" });
    assert_eq!(details(&refused(&file))["array"], "games");
    let mut file = base();
    file["games"] = json!([42]);
    assert_eq!(details(&refused(&file))["index"], 0);
    let mut file = with_game();
    file["games"][0]
        .as_object_mut()
        .expect("object")
        .remove("is_deleted");
    assert_eq!(field_of(&refused(&file)).as_deref(), Some("is_deleted"));
}

#[test]
fn ids_have_one_spelling_and_are_unique_within_an_array() {
    let mut file = base();
    let mut entry = game(1, "Hades");
    entry["id"] = json!(uid(0xabc).to_uppercase());
    push(&mut file, "games", entry);
    assert_eq!(field_of(&refused(&file)).as_deref(), Some("id"));

    let mut file = with_game();
    push(&mut file, "games", game(1, "Hades again"));
    let error = refused(&file);
    assert_eq!(field_of(&error).as_deref(), Some("id"));
    assert_eq!(details(&error)["index"], 1);

    let mut file = with_game();
    push(
        &mut file,
        "sessions",
        session(4, 1, NOW - 2 * HOUR, NOW - HOUR),
    );
    push(
        &mut file,
        "sessions",
        session(4, 1, NOW - 4 * HOUR, NOW - 3 * HOUR),
    );
    assert_eq!(details(&refused(&file))["array"], "sessions");
}

#[tokio::test]
async fn ids_may_repeat_across_kinds() {
    // Each table has its own IDs: one UUID as a game, a config, a matcher and a session is no
    // clash, and each row lands in its own table.
    let core = core().await;
    let mut file = with_game();
    push(
        &mut file,
        "launch_configs",
        config(1, 1, &absolute("a.exe")),
    );
    push(&mut file, "processes", process(1, 1, "exe_name", "a.exe"));
    push(
        &mut file,
        "sessions",
        session(1, 1, NOW - 2 * HOUR, NOW - HOUR),
    );
    push(&mut file, "themes", theme(1, "Night"));
    let summary = imported(&core, &file, ImportMode::Merge).await;
    assert_eq!(
        (
            summary.games.new,
            summary.launch_configs.new,
            summary.matchers.new,
            summary.sessions.new,
            summary.themes.new
        ),
        (1, 1, 1, 1, 1)
    );
    let detail = core.games().get(game_id(1)).await.expect("game");
    assert_eq!(detail.launch_configs.len(), 1);
    assert_eq!(detail.matchers.len(), 1);
}

#[test]
fn values_out_of_range_are_refused() {
    for (field, value) in [
        ("imported_seconds", json!(-1)),
        ("imported_seconds", json!(360_000_001)),
        ("sgdb_id", json!(0)),
        ("sgdb_id", json!(-5)),
        ("created_at", json!(-1)),
        ("created_at", json!(i64::MAX)),
        ("updated_at", json!(i64::MIN)),
    ] {
        let mut file = base();
        let mut entry = game(1, "Hades");
        entry[field] = value.clone();
        push(&mut file, "games", entry);
        assert_eq!(field_of(&refused(&file)).as_deref(), Some(field), "{value}");
    }
    let mut file = base();
    let mut entry = game(1, "Hades");
    entry["imported_seconds"] = json!(360_000_000);
    push(&mut file, "games", entry);
    checked(&file).expect("the limit itself is allowed");

    let mut file = base();
    file["exported_at"] = json!(-1);
    assert_eq!(details(&refused(&file))["array"], "exported_at");
    let mut file = with_game();
    let mut entry = session(4, 1, NOW - 2 * HOUR, NOW - HOUR);
    entry["created_at"] = json!(-1);
    push(&mut file, "sessions", entry);
    assert_eq!(field_of(&refused(&file)).as_deref(), Some("created_at"));
}

#[test]
fn control_and_bidi_characters_in_names_are_refused() {
    for name in [
        "Ha\u{202e}des",
        "Ha\ndes",
        "Hades\u{7f}",
        "Ha\u{0}des",
        "Ha\u{2066}des",
        "Ha\u{2028}des",
        "   ",
        "",
    ] {
        let mut file = base();
        push(&mut file, "games", game(1, name));
        let error = refused(&file);
        assert_eq!(field_of(&error).as_deref(), Some("name"), "{name:?}");

        let mut file = with_game();
        let mut entry = config(2, 1, &absolute("a.exe"));
        entry["name"] = json!(name);
        push(&mut file, "launch_configs", entry);
        assert_eq!(
            field_of(&refused(&file)).as_deref(),
            Some("name"),
            "{name:?}"
        );

        let mut file = base();
        push(&mut file, "themes", theme(5, name));
        assert_eq!(
            field_of(&refused(&file)).as_deref(),
            Some("name"),
            "{name:?}"
        );
    }
    let mut file = base();
    push(&mut file, "games", game(1, &"x".repeat(201)));
    assert_eq!(field_of(&refused(&file)).as_deref(), Some("name"));
    // The joiner of an emoji sequence is fine in a name.
    let mut file = base();
    push(
        &mut file,
        "games",
        game(1, "  Family \u{1F468}\u{200D}\u{1F469}  "),
    );
    let checked = checked(&file).expect("valid");
    assert_eq!(checked.games[0].name, "Family \u{1F468}\u{200D}\u{1F469}");
}

#[test]
fn an_error_never_repeats_the_value() {
    let mut file = base();
    push(&mut file, "games", game(1, "SECRET-VALUE\u{202e}"));
    let error = refused(&file);
    let payload = payload(&error);
    assert!(!payload.message.contains("SECRET"), "{}", payload.message);
    assert!(!details(&error).to_string().contains("SECRET"));

    let mut file = with_game();
    push(
        &mut file,
        "launch_configs",
        uri_config(2, 1, "javascript:SECRET-VALUE"),
    );
    let error = refused(&file);
    assert!(!error.to_string().contains("SECRET"), "{error}");
    assert!(!error.to_string().contains("javascript"), "{error}");

    // An unknown key is shown made safe and cut.
    let mut file = base();
    let mut entry = game(1, "Hades");
    let key = format!("x\u{202e}\n{}", "k".repeat(200));
    entry[key.as_str()] = json!(1);
    push(&mut file, "games", entry);
    let field = field_of(&refused(&file)).expect("field");
    assert_eq!(field.chars().count(), 64);
    assert!(field.starts_with("x??k"), "{field}");
}

#[test]
fn launch_targets_get_the_typed_path_checks() {
    let mut refused_targets = vec![
        "relative/game.exe",
        "game.exe",
        "../game.exe",
        "./game.exe",
        r"\\server\share\game.exe",
        r"\\?\C:\game.exe",
        r"\\.\pipe\x",
        "",
        "/games/ga\u{202e}me.exe",
        "/games/game\n.exe",
    ];
    if cfg!(windows) {
        // On Linux `//server` is the root folder; on Windows it is a network path.
        refused_targets.extend([
            "//server/share/game.exe",
            "C:game.exe",
            r"C:\games\game.exe:hidden",
        ]);
    }
    for target in refused_targets {
        let mut file = with_game();
        push(&mut file, "launch_configs", config(2, 1, target));
        assert_eq!(
            field_of(&refused(&file)).as_deref(),
            Some("target"),
            "{target:?}"
        );

        let mut file = with_game();
        let mut entry = config(2, 1, &absolute("a.exe"));
        entry["working_directory"] = json!(target);
        push(&mut file, "launch_configs", entry);
        if target.is_empty() {
            checked(&file).expect("an empty working directory means none");
        } else {
            assert_eq!(
                field_of(&refused(&file)).as_deref(),
                Some("working_directory"),
                "{target:?}"
            );
        }

        for kind in ["exe_path", "exe_folder"] {
            let mut file = with_game();
            push(&mut file, "processes", process(3, 1, kind, target));
            assert_eq!(
                field_of(&refused(&file)).as_deref(),
                Some("value"),
                "{kind} {target:?}"
            );
        }
    }
    let root = if cfg!(windows) { r"C:\" } else { "/" };
    let mut file = with_game();
    push(&mut file, "processes", process(3, 1, "exe_folder", root));
    assert_eq!(field_of(&refused(&file)).as_deref(), Some("value"));
    for short in ["ab", "  a  "] {
        let mut file = with_game();
        push(
            &mut file,
            "processes",
            process(3, 1, "cmdline_contains", short),
        );
        assert_eq!(field_of(&refused(&file)).as_deref(), Some("value"));
    }
    let mut file = with_game();
    push(
        &mut file,
        "processes",
        process(3, 1, "exe_name", "bin/game"),
    );
    assert_eq!(field_of(&refused(&file)).as_deref(), Some("value"));

    let mut file = with_game();
    let mut entry = config(2, 1, &absolute("a.exe"));
    entry["launch_arguments"] = json!("-x\u{1b}[31m");
    push(&mut file, "launch_configs", entry);
    assert_eq!(
        field_of(&refused(&file)).as_deref(),
        Some("launch_arguments")
    );
}

#[tokio::test]
async fn a_dot_dot_in_an_absolute_target_is_kept_unconfirmed_and_keyed_normalised() {
    let core = core().await;
    let target = if cfg!(windows) {
        r"C:\games\..\Windows\System32\cmd.exe".to_owned()
    } else {
        "/games/../bin/sh".to_owned()
    };
    let mut file = with_game();
    push(&mut file, "launch_configs", config(2, 1, &target));
    imported(&core, &file, ImportMode::Merge).await;
    let (stored, key, hash): (String, Option<String>, Option<Vec<u8>>) = sqlx::query_as(
        "SELECT target, target_key, confirmed_hash FROM game_launch_config WHERE id = ?1",
    )
    .bind(LaunchConfigId::from_uuid(Uuid::from_u128(2)))
    .fetch_one(core.pool())
    .await
    .expect("config");
    assert_eq!(stored, target);
    let expected_key = if cfg!(windows) {
        r"c:\windows\system32\cmd.exe"
    } else {
        "/bin/sh"
    };
    assert_eq!(key.as_deref(), Some(expected_key));
    assert_eq!(hash, None);
}

#[test]
fn refused_uri_schemes_are_refused() {
    for uri in [
        "javascript:alert(1)",
        "JavaScript:alert(1)",
        "data:text/html,x",
        "vbscript:x",
        "file:///etc/passwd",
        "c:\\x",
        "no-scheme",
        "steam:",
        "steam://run game",
    ] {
        let mut file = with_game();
        push(&mut file, "launch_configs", uri_config(2, 1, uri));
        assert_eq!(
            field_of(&refused(&file)).as_deref(),
            Some("target"),
            "{uri}"
        );
    }
    let mut file = with_game();
    push(
        &mut file,
        "launch_configs",
        uri_config(2, 1, "  steam://rungameid/10  "),
    );
    let checked = checked(&file).expect("valid");
    assert_eq!(checked.configs[0].target, "steam://rungameid/10");
}

#[test]
fn theme_documents_get_the_theme_validator() {
    for document in [
        json!("a string"),
        json!([1, 2]),
        json!({ "version": 99 }),
        json!({ "version": "1" }),
        json!({ "colors": {} }),
        json!({ "version": 1, "padding": "x".repeat(300 * 1024) }),
    ] {
        let mut file = base();
        let mut entry = theme(5, "Night");
        entry["document"] = document;
        push(&mut file, "themes", entry);
        assert_eq!(field_of(&refused(&file)).as_deref(), Some("document"));
    }
    // Bad values are repaired, and listed.
    let mut file = base();
    let mut entry = theme(5, "Night");
    entry["document"] = json!({
        "version": 1,
        "colors": { "background": "#000", "text": "red; background: url(x)" },
        "evil": "}</style>",
    });
    push(&mut file, "themes", entry);
    let checked = checked(&file).expect("repairable");
    let theme = &checked.themes[0];
    assert!(theme.issues.iter().any(|i| i.path == "colors.text"));
    assert!(!theme.document.to_string().contains("url("));
    assert!(theme.document.get("evil").is_none());
}

#[test]
fn settings_get_the_registrys_checks() {
    for (key, value) in [
        ("tracking.poll_interval_ms", json!("fast")),
        ("tracking.poll_interval_ms", json!(1)),
        ("tracking.poll_interval_ms", json!(2000.5)),
        ("ui.layout", json!("diagonal")),
        ("window.close_to_tray", json!(1)),
        ("stats.week_start", json!(null)),
    ] {
        let mut file = base();
        file["settings"] = json!({ key: value });
        let error = refused(&file);
        assert_eq!(field_of(&error).as_deref(), Some(key));
        assert_eq!(details(&error)["array"], "settings");
    }
    let mut file = base();
    file["settings"] = json!([]);
    assert_eq!(details(&refused(&file))["array"], "settings");
    // A key twice.
    let text = serde_json::to_string(&base()).expect("json").replace(
        "\"settings\":{}",
        "\"settings\":{\"ui.layout\":\"compact\",\"ui.layout\":\"vertical\"}",
    );
    let error = check::check(text.as_bytes(), &context()).expect_err("twice");
    assert_eq!(details(&error)["array"], "settings");
    // Unknown and excluded keys are skipped, whatever their value.
    let mut file = base();
    file["settings"] = json!({ "startup.launch_on_login": "not a bool", "zzz": [1] });
    let checked = checked(&file).expect("skipped");
    assert!(checked.settings.is_empty());
    assert_eq!(checked.skipped_settings.len(), 2);
}

#[test]
fn rules_across_entries_are_checked() {
    let mut file = with_game();
    let mut a = config(2, 1, &absolute("a.exe"));
    a["is_default"] = json!(true);
    let mut b = config(3, 1, &absolute("b.exe"));
    b["is_default"] = json!(true);
    push(&mut file, "launch_configs", a);
    push(&mut file, "launch_configs", b);
    assert_eq!(field_of(&refused(&file)).as_deref(), Some("is_default"));

    for field in ["legacy_key", "sgdb_id"] {
        let value = if field == "sgdb_id" {
            json!(7)
        } else {
            json!(uid(70))
        };
        let mut file = base();
        for n in [1, 2] {
            let mut entry = game(n, "Twin");
            entry[field] = value.clone();
            push(&mut file, "games", entry);
        }
        let error = refused(&file);
        assert_eq!(field_of(&error).as_deref(), Some(field));
        assert_eq!(details(&error)["index"], 1);
    }
}

#[test]
fn counts_are_capped_before_the_entries_are_read() {
    for (array, max) in [
        ("games", MAX_GAMES),
        ("themes", MAX_THEMES),
        ("sessions", MAX_SESSIONS),
    ] {
        let mut file = base();
        file[array] = Value::Array(vec![json!({}); max + 1]);
        let error = refused(&file);
        assert_eq!(details(&error)["array"], array);
        assert_eq!(details(&error)["index"], Value::Null);
        assert!(error.to_string().contains(&max.to_string()));
    }
}

#[test]
fn every_cap_holds_while_the_file_is_read() {
    for (array, max) in [
        ("launch_configs", MAX_GAMES * 16),
        ("processes", MAX_GAMES * 32),
    ] {
        let mut file = base();
        file[array] = Value::Array(vec![json!(0); max + 1]);
        let error = refused(&file);
        assert_eq!(details(&error)["array"], array);
        assert!(error.to_string().contains(&max.to_string()), "{array}");
    }
    // Setting keys: unknown ones too, whatever their value.
    let mut file = base();
    file["settings"] = Value::Object((0..=1000).map(|n| (format!("k{n}"), json!(0))).collect());
    let error = refused(&file);
    assert_eq!(details(&error)["array"], "settings");
    assert!(error.to_string().contains("1000"));
    // An array over its cap that is also damaged further on is still over its cap.
    let text = serde_json::to_string(&base())
        .expect("json")
        .replace("\"backup_configs\":[]", "\"backup_configs\":[{}]");
    let error = check::check(text.as_bytes(), &context()).expect_err("not empty");
    assert!(error.to_string().contains("newer GTT"));
}

#[test]
fn a_setting_value_is_built_only_from_a_short_scalar() {
    // Every registry value is a short scalar: a long string, an array or an object is refused
    // for a registry key.
    for value in [
        json!("x".repeat(300)),
        json!(["compact"]),
        json!({ "layout": "compact" }),
    ] {
        let mut file = base();
        file["settings"] = json!({ "ui.layout": value });
        let error = refused(&file);
        assert_eq!(field_of(&error).as_deref(), Some("ui.layout"));
    }
    // Deep nesting: no recursion, refused for a registry key, skipped for an unknown one.
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    for (key, refused) in [("ui.layout", true), ("zzz", false)] {
        let text = serde_json::to_string(&base()).expect("json").replace(
            "\"settings\":{}",
            &format!("\"settings\":{{\"{key}\":{deep}}}"),
        );
        let result = check::check(text.as_bytes(), &context());
        assert_eq!(result.is_err(), refused, "{key}");
        if let Ok(checked) = result {
            assert_eq!(checked.skipped_settings, vec!["zzz"]);
        }
    }
    // Deep nesting in an entry is refused without recursion.
    let text = serde_json::to_string(&base())
        .expect("json")
        .replace("\"sessions\":[]", &format!("\"sessions\":[{deep}]"));
    let error = check::check(text.as_bytes(), &context()).expect_err("deep");
    assert_eq!(error.code(), "transfer.invalid_file");
}

#[test]
fn the_reader_stops_one_byte_past_the_limit() {
    let error = read_limited(std::io::repeat(b' '), 1024).expect_err("endless");
    assert_eq!(error.code(), "transfer.too_large");
    // A stream of unknown length that is over the cap.
    let stream = std::io::repeat(b' ').take(MAX_FILE_BYTES + 1);
    let error = read_limited(stream, MAX_FILE_BYTES).expect_err("too large");
    assert_eq!(error.code(), "transfer.too_large");
    assert!(error.to_string().contains("32 MiB"));
    let exact = read_limited(std::io::repeat(b' ').take(1024), 1024).expect("at the limit");
    assert_eq!(exact.len(), 1024);
}

#[tokio::test]
async fn a_file_over_the_cap_is_refused_before_it_is_read() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("big.json");
    let file = std::fs::File::create(&path).expect("create");
    file.set_len(MAX_FILE_BYTES + 1).expect("sparse file");
    drop(file);
    let error = core
        .transfer()
        .import_file(&path, ImportMode::Merge, &Answer::yes())
        .await
        .expect_err("too large");
    assert_eq!(error.code(), "transfer.too_large");

    // A folder is no file.
    let error = core
        .transfer()
        .import_file(dir.path(), ImportMode::Merge, &Answer::yes())
        .await
        .expect_err("a folder");
    assert_eq!(field_of(&error).as_deref(), Some("file"));

    // A real file goes through.
    let path = dir.path().join("ok.json");
    std::fs::write(&path, bytes(&with_game())).expect("write");
    let outcome = core
        .transfer()
        .import_file(&path, ImportMode::Merge, &Answer::yes())
        .await
        .expect("import");
    assert!(matches!(outcome, ImportOutcome::Imported(s) if s.games.new == 1));
}

#[cfg(unix)]
#[tokio::test]
async fn a_fifo_is_refused_without_blocking() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("fifo.json");
    // `libc::mkfifo` needs `unsafe`, which the workspace denies: the command does the same.
    let status = std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .expect("mkfifo");
    assert!(status.success());
    let error = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        core.transfer()
            .import_file(&path, ImportMode::Merge, &Answer::yes()),
    )
    .await
    .expect("no hang")
    .expect_err("a fifo");
    assert_eq!(field_of(&error).as_deref(), Some("file"));
}

/// A picked link is refused, never followed: on Windows a link or junction can point at a
/// network share, and following it would connect to that host.
#[cfg(unix)]
#[tokio::test]
async fn a_linked_export_file_is_refused_without_being_followed() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let real = dir.path().join("real.json");
    std::fs::write(&real, bytes(&with_game())).expect("write");
    let link = dir.path().join("link.json");
    std::os::unix::fs::symlink(&real, &link).expect("symlink");
    let error = core
        .transfer()
        .import_file(&link, ImportMode::Merge, &Answer::yes())
        .await
        .expect_err("a link");
    assert_eq!(field_of(&error).as_deref(), Some("file"));
    assert_eq!(count(&core, "game").await, 0);
    // A dangling link too.
    let dangling = dir.path().join("dangling.json");
    std::os::unix::fs::symlink(dir.path().join("gone.json"), &dangling).expect("symlink");
    let error = core
        .transfer()
        .import_file(&dangling, ImportMode::Merge, &Answer::yes())
        .await
        .expect_err("a dangling link");
    assert_eq!(field_of(&error).as_deref(), Some("file"));
}

#[test]
fn a_picked_path_gets_the_typed_path_checks() {
    use crate::games::validate::Platform;
    use std::path::Path;
    for path in [
        r"\\host\share\x.json",
        r"//host/share/x.json",
        r"\\?\C:\x.json",
        r"\\.\pipe\x",
        r"C:x.json",
        r"C:\x.json:stream",
        "relative.json",
    ] {
        let error = check::checked_path(Path::new(path), Platform::Windows).expect_err(path);
        assert_eq!(field_of(&error).as_deref(), Some("file"), "{path}");
        assert!(!error.to_string().contains("host"));
    }
    check::checked_path(Path::new(r"C:\Users\me\export.json"), Platform::Windows)
        .expect("a drive path");
    check::checked_path(Path::new("/home/me/export.json"), Platform::Unix).expect("absolute");
    for path in ["relative.json", "/home/me/\u{202e}nosj.json", "/x\n.json"] {
        assert!(
            check::checked_path(Path::new(path), Platform::Unix).is_err(),
            "{path}"
        );
    }
}

#[test]
fn a_far_future_or_overflowing_session_never_fails_the_file() {
    // Session bounds are the plan's: the check lets them through to be skipped and listed.
    let mut file = with_game();
    push(&mut file, "sessions", session(4, 1, i64::MAX, i64::MIN));
    push(&mut file, "sessions", session(5, 1, 0, i64::MAX));
    let checked = checked(&file).expect("valid");
    assert_eq!(checked.sessions.len(), 2);
}
