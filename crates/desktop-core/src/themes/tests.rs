//! Tests of the themes service on real in-memory SQLite.

use serde_json::json;
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::TryRecvError;

use super::*;
use crate::Core;
use crate::events::CoreEvent;

async fn core() -> Core {
    Core::open_in_memory().await.expect("open core")
}

fn dark_doc() -> Value {
    validate::builtin(ColorScheme::Dark).clone()
}

fn light_doc() -> Value {
    validate::builtin(ColorScheme::Light).clone()
}

/// A dark document with one color changed, so it differs from Dark.
fn custom_doc(text: &str) -> Value {
    let mut doc = dark_doc();
    doc["colors"]["text"] = json!(text);
    doc
}

/// Every `theme-changed` received so far.
fn theme_events(rx: &mut Receiver<CoreEvent>) -> Vec<ThemeChanged> {
    let mut out = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(CoreEvent::ThemeChanged(changed)) => out.push(changed),
            Ok(_) => {}
            Err(TryRecvError::Empty | TryRecvError::Closed) => return out,
            Err(TryRecvError::Lagged(_)) => panic!("lagged"),
        }
    }
}

async fn row_count(core: &Core) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM theme_profile")
        .fetch_one(core.pool())
        .await
        .expect("count")
}

#[tokio::test]
async fn a_new_install_has_dark_and_light_and_starts_in_system_mode() {
    let core = core().await;
    let list = core.themes().list().await.expect("list");
    let names: Vec<(&str, bool, ColorScheme)> = list
        .iter()
        .map(|t| (t.name.as_str(), t.is_builtin, t.color_scheme))
        .collect();
    assert_eq!(
        names,
        [
            ("Dark", true, ColorScheme::Dark),
            ("Light", true, ColorScheme::Light)
        ]
    );
    assert_eq!(list[0].id, DARK_ID);
    assert_eq!(list[1].id, LIGHT_ID);

    let active = core.themes().active().await.expect("active");
    assert_eq!(active.mode, ThemeMode::System);
    assert_eq!(active.selected_id, None);
    assert_eq!(active.resolved_id, DARK_ID, "unknown OS scheme shows Dark");
    assert_eq!(active.color_scheme, ColorScheme::Dark);
    assert_eq!(active.document, dark_doc());
    assert_eq!(active.background_rgb(), [0x1e, 0x20, 0x30]);

    let stored: Option<ThemeProfileId> =
        sqlx::query_scalar("SELECT active_theme_profile_id FROM local_users")
            .fetch_one(core.pool())
            .await
            .expect("user");
    assert_eq!(stored, None);
}

#[tokio::test]
async fn built_in_themes_are_reseeded_on_every_start_with_fixed_ids() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("gtt.db");
    let core = Core::open(crate::CoreConfig::new(&path))
        .await
        .expect("open");
    // An older build's Dark, renamed and with another document, and a built-in that no longer
    // exists (v2's Pink, say).
    sqlx::query("UPDATE theme_profile SET name = 'Old dark', settings = ?1 WHERE id = ?2")
        .bind(serde_json::to_string(&custom_doc("#123456")).expect("json"))
        .bind(DARK_ID)
        .execute(core.pool())
        .await
        .expect("edit");
    let pink = ThemeProfileId::generate();
    sqlx::query(
        "INSERT INTO theme_profile (id, local_user_id, name, is_builtin, settings, created_at)
         VALUES (?1, ?2, 'Pink', 1, '{}', 0)",
    )
    .bind(pink)
    .bind(core.local_user_id())
    .execute(core.pool())
    .await
    .expect("pink");
    let light_before: (Timestamp, Option<Timestamp>) =
        sqlx::query_as("SELECT created_at, updated_at FROM theme_profile WHERE id = ?1")
            .bind(LIGHT_ID)
            .fetch_one(core.pool())
            .await
            .expect("light");
    core.shutdown().await;

    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let core = Core::open(crate::CoreConfig::new(&path))
        .await
        .expect("reopen");
    let dark = core.themes().get(DARK_ID).await.expect("dark");
    assert_eq!(dark.name, "Dark");
    assert!(dark.is_builtin);
    assert_eq!(dark.document, dark_doc());
    let pink = core.themes().get(pink).await.expect("pink");
    assert!(
        !pink.is_builtin,
        "no longer built in: the user can delete it"
    );
    core.themes().delete(pink.id).await.expect("delete pink");
    // An unchanged built-in is not rewritten.
    let light_after: (Timestamp, Option<Timestamp>) =
        sqlx::query_as("SELECT created_at, updated_at FROM theme_profile WHERE id = ?1")
            .bind(LIGHT_ID)
            .fetch_one(core.pool())
            .await
            .expect("light");
    assert_eq!(light_after, light_before);
    assert_eq!(row_count(&core).await, 2);
    core.shutdown().await;
}

#[tokio::test]
async fn a_custom_theme_with_a_built_in_name_is_renamed_on_seeding() {
    let core = core().await;
    // Possible only if a later version adds a built-in theme; simulated by renaming Light away.
    sqlx::query("UPDATE theme_profile SET name = 'Gone' WHERE id = ?1")
        .bind(LIGHT_ID)
        .execute(core.pool())
        .await
        .expect("rename");
    let mine = core
        .themes()
        .create("light", &custom_doc("#010101"))
        .await
        .expect("create");
    seed_builtins(core.pool(), core.local_user_id())
        .await
        .expect("seed");
    assert_eq!(
        core.themes().get(mine.id).await.expect("get").name,
        "Light (custom)"
    );
    assert_eq!(
        core.themes().get(LIGHT_ID).await.expect("get").name,
        "Light"
    );
}

#[tokio::test]
async fn built_in_themes_are_read_only() {
    let core = core().await;
    let themes = core.themes();
    for id in [DARK_ID, LIGHT_ID] {
        let error = themes
            .update(
                id,
                ThemePatch {
                    name: Some("Mine".into()),
                    document: None,
                },
            )
            .await
            .expect_err("read-only");
        assert_eq!(error.code(), "theme.read_only");
        assert_eq!(
            crate::error::ErrorPayload::from(&error).details,
            Some(json!({ "id": id.to_string() }))
        );
        let error = themes.delete(id).await.expect_err("read-only");
        assert_eq!(error.code(), "theme.read_only");
    }
    assert_eq!(themes.get(DARK_ID).await.expect("get").document, dark_doc());
}

#[tokio::test]
async fn create_stores_only_the_validated_document() {
    let core = core().await;
    let mut doc = custom_doc("#ABCDEF");
    doc["colors"]["button"] = json!("red; background: url(https://attacker.example)");
    doc["colors"]["sidebar"] = json!("#fff");
    doc["script"] = json!("<script>");
    let created = core
        .themes()
        .create("  Mine  ", &doc)
        .await
        .expect("create");
    assert_eq!(created.name, "Mine");
    assert!(!created.is_builtin);
    assert_eq!(created.color_scheme, ColorScheme::Dark);
    let mut want = dark_doc();
    want["colors"]["text"] = json!("#ABCDEF");
    assert_eq!(created.document, want);

    let stored: String = sqlx::query_scalar("SELECT settings FROM theme_profile WHERE id = ?1")
        .bind(created.id)
        .fetch_one(core.pool())
        .await
        .expect("row");
    let stored: Value = serde_json::from_str(&stored).expect("json");
    assert_eq!(stored, want);
    assert!(!stored.to_string().contains("url("));
    assert!(!stored.to_string().contains("script"));
}

#[tokio::test]
async fn a_light_custom_theme_takes_lights_values_for_its_gaps() {
    let core = core().await;
    let created = core
        .themes()
        .create(
            "Paper",
            &json!({ "version": 1, "colors": { "background": "#FFFFF0" } }),
        )
        .await
        .expect("create");
    assert_eq!(created.color_scheme, ColorScheme::Light);
    assert_eq!(
        created.document["colors"]["text"],
        light_doc()["colors"]["text"]
    );
    assert_eq!(created.document["colors"]["background"], "#FFFFF0");
}

#[tokio::test]
async fn unusable_documents_and_bad_names_are_refused() {
    let core = core().await;
    let themes = core.themes();
    for doc in [
        json!(null),
        json!("{}"),
        json!([1]),
        json!({ "version": 2 }),
        json!({}),
        json!({ "version": 1, "pad": "x".repeat(MAX_THEME_BYTES) }),
    ] {
        let error = themes.create("Mine", &doc).await.expect_err("refused");
        assert_eq!(error.code(), "validation.invalid");
        assert_eq!(
            crate::error::ErrorPayload::from(&error).details,
            Some(json!({ "field": "document" }))
        );
    }
    let too_long = "x".repeat(MAX_THEME_NAME_CHARS + 1);
    for name in [
        "",
        "   ",
        too_long.as_str(),
        "a\nb",
        "a\u{0}b",
        "evil\u{202E}txt",
        "a\u{2028}b",
        "\u{1b}[31m",
    ] {
        let error = themes.create(name, &dark_doc()).await.expect_err("refused");
        assert_eq!(error.code(), "validation.invalid", "{name:?}");
        assert_eq!(
            crate::error::ErrorPayload::from(&error).details,
            Some(json!({ "field": "name" })),
            "{name:?}"
        );
    }
    // Emoji with a zero-width joiner and exactly the limit are fine.
    themes.create("👩‍🎤", &dark_doc()).await.expect("emoji");
    themes
        .create(&"y".repeat(MAX_THEME_NAME_CHARS), &dark_doc())
        .await
        .expect("limit");
    assert_eq!(row_count(&core).await, 4);
}

#[tokio::test]
async fn names_are_unique_regardless_of_case() {
    let core = core().await;
    let themes = core.themes();
    let first = themes.create("Neon", &dark_doc()).await.expect("create");
    for name in ["Neon", "neon", " NEON ", "dark", "LIGHT"] {
        let error = themes.create(name, &dark_doc()).await.expect_err("taken");
        assert_eq!(error.code(), "theme.conflict", "{name}");
    }
    let error = themes.create("neon", &dark_doc()).await.expect_err("taken");
    assert_eq!(
        crate::error::ErrorPayload::from(&error).details,
        Some(json!({ "id": first.id.to_string() }))
    );
    // Unicode case too, which SQLite's NOCASE would miss.
    themes.create("Émile", &dark_doc()).await.expect("create");
    let error = themes
        .create("émile", &dark_doc())
        .await
        .expect_err("taken");
    assert_eq!(error.code(), "theme.conflict");

    // Renaming a theme to its own name in another case is allowed.
    let renamed = themes
        .update(
            first.id,
            ThemePatch {
                name: Some("NEON".into()),
                document: None,
            },
        )
        .await
        .expect("rename");
    assert_eq!(renamed.name, "NEON");
    let other = themes.create("Other", &dark_doc()).await.expect("create");
    let error = themes
        .update(
            other.id,
            ThemePatch {
                name: Some("neon".into()),
                document: None,
            },
        )
        .await
        .expect_err("taken");
    assert_eq!(error.code(), "theme.conflict");
}

#[tokio::test]
async fn update_changes_the_name_and_the_document() {
    let core = core().await;
    let themes = core.themes();
    let created = themes.create("Mine", &dark_doc()).await.expect("create");
    let updated = themes
        .update(
            created.id,
            ThemePatch {
                name: None,
                document: Some(custom_doc("#00FF00")),
            },
        )
        .await
        .expect("update");
    assert_eq!(updated.name, "Mine");
    assert_eq!(updated.document["colors"]["text"], "#00FF00");
    assert!(updated.updated_at.is_some());

    let error = themes
        .update(
            created.id,
            ThemePatch {
                name: None,
                document: Some(json!({ "version": 9 })),
            },
        )
        .await
        .expect_err("newer");
    assert_eq!(error.code(), "validation.invalid");
    assert_eq!(
        themes.get(created.id).await.expect("get").document["colors"]["text"],
        "#00FF00",
        "a refused update changes nothing"
    );
    let missing = themes
        .update(ThemeProfileId::generate(), ThemePatch::default())
        .await
        .expect_err("missing");
    assert_eq!(missing.code(), "theme.not_found");
}

#[tokio::test]
async fn duplicate_copies_any_theme_with_a_free_name() {
    let core = core().await;
    let themes = core.themes();
    let copy = themes.duplicate(LIGHT_ID, None).await.expect("dup");
    assert_eq!(copy.name, "Light (copy)");
    assert!(!copy.is_builtin);
    assert_eq!(copy.document, light_doc());
    let second = themes.duplicate(LIGHT_ID, None).await.expect("dup");
    assert_eq!(second.name, "Light (copy) (2)");
    let named = themes
        .duplicate(DARK_ID, Some("  Night "))
        .await
        .expect("dup");
    assert_eq!(named.name, "Night");
    let error = themes
        .duplicate(DARK_ID, Some("night"))
        .await
        .expect_err("taken");
    assert_eq!(error.code(), "theme.conflict");

    // A long name is cut so that the copy's name fits.
    let long = themes
        .create(&"z".repeat(MAX_THEME_NAME_CHARS), &dark_doc())
        .await
        .expect("create");
    let copy = themes.duplicate(long.id, None).await.expect("dup");
    assert_eq!(copy.name.chars().count(), MAX_THEME_NAME_CHARS);
    assert!(copy.name.ends_with(" (copy)"));
}

#[tokio::test]
async fn set_active_pins_and_returns_to_system() {
    let core = core().await;
    let themes = core.themes();
    let mut rx = core.events().subscribe();
    let mine = themes
        .create("Mine", &custom_doc("#111111"))
        .await
        .expect("create");
    assert_eq!(
        theme_events(&mut rx),
        [],
        "creating does not change the active theme"
    );

    themes.set_active(Some(mine.id)).await.expect("pin");
    let active = themes.active().await.expect("active");
    assert_eq!(active.mode, ThemeMode::Pinned);
    assert_eq!(active.selected_id, Some(mine.id));
    assert_eq!(active.resolved_id, mine.id);
    assert_eq!(active.name, "Mine");
    assert_eq!(active.document["colors"]["text"], "#111111");
    assert_eq!(
        theme_events(&mut rx),
        [ThemeChanged {
            mode: ThemeMode::Pinned,
            resolved_id: mine.id,
            color_scheme: ColorScheme::Dark,
        }]
    );

    // The same pin again: no event.
    themes.set_active(Some(mine.id)).await.expect("pin");
    assert_eq!(theme_events(&mut rx), []);

    themes.set_active(Some(LIGHT_ID)).await.expect("pin light");
    assert_eq!(
        themes.active().await.expect("active").color_scheme,
        ColorScheme::Light
    );
    assert_eq!(theme_events(&mut rx).len(), 1);

    themes.set_active(None).await.expect("system");
    let active = themes.active().await.expect("active");
    assert_eq!(active.mode, ThemeMode::System);
    assert_eq!(active.selected_id, None);
    assert_eq!(theme_events(&mut rx).len(), 1);

    let error = themes
        .set_active(Some(ThemeProfileId::generate()))
        .await
        .expect_err("missing");
    assert_eq!(error.code(), "theme.not_found");
    assert_eq!(theme_events(&mut rx), []);
}

#[tokio::test]
async fn system_mode_follows_the_os_scheme() {
    let core = core().await;
    let themes = core.themes();
    let mut rx = core.events().subscribe();
    assert_eq!(themes.os_scheme(), None);

    themes
        .set_os_scheme(Some(ColorScheme::Light))
        .await
        .expect("os");
    let active = themes.active().await.expect("active");
    assert_eq!(active.resolved_id, LIGHT_ID);
    assert_eq!(active.name, "Light");
    assert_eq!(active.document, light_doc());
    assert_eq!(
        theme_events(&mut rx),
        [ThemeChanged {
            mode: ThemeMode::System,
            resolved_id: LIGHT_ID,
            color_scheme: ColorScheme::Light,
        }]
    );

    // No change, no event.
    themes
        .set_os_scheme(Some(ColorScheme::Light))
        .await
        .expect("os");
    assert_eq!(theme_events(&mut rx), []);

    // Unknown shows Dark.
    themes.set_os_scheme(None).await.expect("os");
    assert_eq!(themes.active().await.expect("active").resolved_id, DARK_ID);
    assert_eq!(theme_events(&mut rx).len(), 1);
    // Dark after unknown looks the same: no event.
    themes
        .set_os_scheme(Some(ColorScheme::Dark))
        .await
        .expect("os");
    assert_eq!(theme_events(&mut rx), []);

    // While a theme is pinned, the OS scheme is recorded but changes nothing.
    themes.set_active(Some(DARK_ID)).await.expect("pin");
    theme_events(&mut rx);
    themes
        .set_os_scheme(Some(ColorScheme::Light))
        .await
        .expect("os");
    assert_eq!(theme_events(&mut rx), []);
    assert_eq!(themes.active().await.expect("active").resolved_id, DARK_ID);
    // …and applies on the way back to System.
    themes.set_active(None).await.expect("system");
    assert_eq!(themes.active().await.expect("active").resolved_id, LIGHT_ID);
    // Clones share the OS scheme.
    assert_eq!(core.clone().themes().os_scheme(), Some(ColorScheme::Light));
}

#[tokio::test]
async fn editing_or_deleting_the_pinned_theme_emits_and_deleting_returns_to_system() {
    let core = core().await;
    let themes = core.themes();
    let pinned = themes.create("Pinned", &dark_doc()).await.expect("create");
    let other = themes.create("Other", &dark_doc()).await.expect("create");
    themes.set_active(Some(pinned.id)).await.expect("pin");
    let mut rx = core.events().subscribe();

    themes
        .update(
            other.id,
            ThemePatch {
                name: None,
                document: Some(custom_doc("#222222")),
            },
        )
        .await
        .expect("update other");
    assert_eq!(theme_events(&mut rx), [], "not the active theme");

    themes
        .update(
            pinned.id,
            ThemePatch {
                name: None,
                document: Some(json!({ "version": 1, "colors": { "background": "#FFFFFF" } })),
            },
        )
        .await
        .expect("update pinned");
    assert_eq!(
        theme_events(&mut rx),
        [ThemeChanged {
            mode: ThemeMode::Pinned,
            resolved_id: pinned.id,
            color_scheme: ColorScheme::Light,
        }]
    );

    themes.delete(other.id).await.expect("delete other");
    assert_eq!(theme_events(&mut rx), []);

    themes.delete(pinned.id).await.expect("delete pinned");
    let active = themes.active().await.expect("active");
    assert_eq!(active.mode, ThemeMode::System);
    assert_eq!(
        theme_events(&mut rx),
        [ThemeChanged {
            mode: ThemeMode::System,
            resolved_id: DARK_ID,
            color_scheme: ColorScheme::Dark,
        }]
    );
    let error = themes.delete(pinned.id).await.expect_err("gone");
    assert_eq!(error.code(), "theme.not_found");
}

#[tokio::test]
async fn the_foreign_key_returns_a_deleted_active_theme_to_system() {
    let core = core().await;
    let mine = core
        .themes()
        .create("Mine", &dark_doc())
        .await
        .expect("create");
    core.themes().set_active(Some(mine.id)).await.expect("pin");
    sqlx::query("DELETE FROM theme_profile WHERE id = ?1")
        .bind(mine.id)
        .execute(core.pool())
        .await
        .expect("stray delete");
    let active = core.themes().active().await.expect("active");
    assert_eq!(active.mode, ThemeMode::System);
}

#[tokio::test]
async fn a_stored_document_is_validated_again_when_read() {
    let core = core().await;
    let mine = core
        .themes()
        .create("Mine", &dark_doc())
        .await
        .expect("create");
    // Edited by hand: a CSS payload in a color, and an unknown key.
    let tampered =
        r##"{"version":1,"colors":{"background":"#FFFFFF","text":"red;x:url(y)"},"evil":1}"##;
    sqlx::query("UPDATE theme_profile SET settings = ?1 WHERE id = ?2")
        .bind(tampered)
        .bind(mine.id)
        .execute(core.pool())
        .await
        .expect("tamper");
    let read = core.themes().get(mine.id).await.expect("get");
    assert_eq!(read.color_scheme, ColorScheme::Light);
    assert_eq!(
        read.document["colors"]["text"],
        light_doc()["colors"]["text"]
    );
    assert!(read.document.get("evil").is_none());

    // A document from a newer version reads as Dark.
    sqlx::query("UPDATE theme_profile SET settings = '{\"version\":7}' WHERE id = ?1")
        .bind(mine.id)
        .execute(core.pool())
        .await
        .expect("tamper");
    assert_eq!(
        core.themes().get(mine.id).await.expect("get").document,
        dark_doc()
    );
}

#[tokio::test]
async fn the_number_of_custom_themes_is_capped() {
    let core = core().await;
    let user = core.local_user_id();
    let text = serde_json::to_string(&dark_doc()).expect("json");
    for i in 0..MAX_CUSTOM_THEMES {
        sqlx::query(
            "INSERT INTO theme_profile (id, local_user_id, name, settings, created_at)
             VALUES (?1, ?2, ?3, ?4, 0)",
        )
        .bind(ThemeProfileId::generate())
        .bind(user)
        .bind(format!("t{i}"))
        .bind(&text)
        .execute(core.pool())
        .await
        .expect("insert");
    }
    let themes = core.themes();
    for error in [
        themes
            .create("one more", &dark_doc())
            .await
            .expect_err("cap"),
        themes.duplicate(DARK_ID, None).await.expect_err("cap"),
    ] {
        assert_eq!(error.code(), "validation.invalid");
    }
}

#[tokio::test]
async fn get_of_an_unknown_theme_is_not_found() {
    let core = core().await;
    let error = core
        .themes()
        .get(ThemeProfileId::generate())
        .await
        .expect_err("missing");
    assert_eq!(error.code(), "theme.not_found");
}

#[tokio::test]
async fn export_writes_the_name_and_the_document_and_import_reads_it_back() {
    let core = core().await;
    let themes = core.themes();
    let mine = themes
        .create("Neon", &custom_doc("#ABCDEF"))
        .await
        .expect("create");
    let text = themes.export_document(mine.id).await.expect("export");
    assert!(text.ends_with('\n'));
    assert!(text.contains("\n  \"colors\": {"), "pretty: {text}");
    let file: Value = serde_json::from_str(&text).expect("json");
    let mut want = mine.document.clone();
    want["name"] = json!("Neon");
    assert_eq!(file, want);

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("whatever.gtt-theme.json");
    std::fs::write(&path, &text).expect("write");
    let imported = themes.import_file(&path).await.expect("import");
    assert_eq!(imported.issues, []);
    assert_eq!(imported.profile.name, "Neon (2)");
    assert_eq!(imported.profile.document, mine.document);
    assert!(!imported.profile.is_builtin);

    // Built-in themes export too.
    let dark: Value = serde_json::from_str(&themes.export_document(DARK_ID).await.expect("export"))
        .expect("json");
    assert_eq!(dark["name"], "Dark");
}

#[tokio::test]
async fn import_names_the_theme_from_the_file_and_reports_repairs() {
    let core = core().await;
    let themes = core.themes();
    let dir = tempfile::tempdir().expect("tempdir");

    // No usable name inside: the file name without `.gtt-theme.json`.
    let path = dir.path().join("Sunset.gtt-theme.json");
    std::fs::write(
        &path,
        "{\"version\":1,\"name\":\"bad\\u202ename\",\"colors\":{\"background\":\"#FFEEDD\",\"text\":\"red\"},\"x\":1}",
    )
    .expect("write");
    let imported = themes.import_file(&path).await.expect("import");
    assert_eq!(imported.profile.name, "Sunset");
    assert_eq!(imported.profile.color_scheme, ColorScheme::Light);
    let mut paths: Vec<&str> = imported.issues.iter().map(|i| i.path.as_str()).collect();
    paths.sort_unstable();
    assert!(paths.contains(&"colors.text"), "{paths:?}");
    assert!(paths.contains(&"x"), "{paths:?}");

    // Neither: "Imported theme". Names that clash with a built-in theme get a number.
    let path = dir.path().join("\u{202e}.json");
    std::fs::write(&path, r#"{"version":1}"#).expect("write");
    assert_eq!(
        themes
            .import_file(&path)
            .await
            .expect("import")
            .profile
            .name,
        "Imported theme"
    );
    let path = dir.path().join("dark.gtt-theme.json");
    std::fs::write(&path, r#"{"version":1}"#).expect("write");
    assert_eq!(
        themes
            .import_file(&path)
            .await
            .expect("import")
            .profile
            .name,
        "dark (2)"
    );
}

#[tokio::test]
async fn import_refuses_large_and_unusable_files() {
    let core = core().await;
    let themes = core.themes();
    let dir = tempfile::tempdir().expect("tempdir");
    let before = row_count(&core).await;

    let path = dir.path().join("big.json");
    std::fs::write(&path, vec![b' '; MAX_THEME_BYTES + 1]).expect("write");
    let error = themes.import_file(&path).await.expect_err("too large");
    assert_eq!(
        crate::error::ErrorPayload::from(&error).details,
        Some(json!({ "field": "file" }))
    );

    // Exactly the limit is read: an almost empty theme, filled from Dark.
    let mut text = br#"{"version":1}"#.to_vec();
    text.resize(MAX_THEME_BYTES, b' ');
    std::fs::write(&path, &text).expect("write");
    assert!(themes.import_file(&path).await.is_ok());

    for (name, content) in [
        ("empty.json", &b""[..]),
        ("text.json", b"not json"),
        ("array.json", b"[]"),
        ("newer.json", br#"{"version":2}"#),
        ("binary.json", b"\x00\xff\x00\xff"),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, content).expect("write");
        let error = themes.import_file(&path).await.expect_err(name);
        assert_eq!(error.code(), "validation.invalid", "{name}");
    }

    let error = themes.import_file(dir.path()).await.expect_err("a folder");
    assert_eq!(error.code(), "validation.invalid");
    let error = themes
        .import_file(&dir.path().join("missing.json"))
        .await
        .expect_err("missing");
    assert_eq!(error.code(), "internal.io");
    // The one that was exactly at the limit is the only new theme.
    assert_eq!(row_count(&core).await, before + 1);
}

#[cfg(unix)]
#[tokio::test]
async fn import_does_not_block_on_a_fifo() {
    let core = core().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("pipe.json");
    let status = std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .expect("mkfifo");
    assert!(status.success());
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        core.themes().import_file(&path),
    )
    .await
    .expect("returns without blocking");
    assert_eq!(result.expect_err("fifo").code(), "validation.invalid");
}

/// The reader itself: a FIFO, a device node and a folder are refused without blocking and
/// without reading. A FIFO that slips past the `stat` check opens without blocking
/// (`O_NONBLOCK`), and the check on the opened handle refuses it.
#[cfg(unix)]
#[test]
fn the_theme_reader_takes_regular_files_only() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fifo = dir.path().join("pipe.json");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo");
    assert!(status.success());
    for path in [
        fifo.as_path(),
        Path::new("/dev/zero"),
        Path::new("/dev/null"),
        dir.path(),
    ] {
        let error = read_theme_file(path).expect_err("not a regular file");
        assert_eq!(error.code(), "validation.invalid", "{}", path.display());
    }
    // The shared opener does not block on a FIFO either.
    let file = crate::shortcuts::open_for_reading(&fifo).expect("opens at once");
    assert!(!file.metadata().expect("fstat").is_file());
}
