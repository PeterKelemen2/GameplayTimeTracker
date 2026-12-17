//! Importing `settings.json`: settings, themes, the current theme and the SGDB key.

use serde_json::json;

use super::*;
use crate::secrets::{SecretInput, SecretKey, SecretName};
use crate::themes::{ColorScheme, ThemeMode};

async fn setting(core: &Core, key: &str) -> serde_json::Value {
    core.settings().get_all().await.expect("settings")[key].clone()
}

async fn theme_by_name(core: &Core, name: &str) -> crate::themes::ThemeProfile {
    let summary = core
        .themes()
        .list()
        .await
        .expect("list")
        .into_iter()
        .find(|t| t.name == name)
        .unwrap_or_else(|| panic!("no theme {name}"));
    core.themes().get(summary.id).await.expect("get")
}

#[tokio::test]
async fn ordinary_settings_and_themes_are_imported_and_the_current_theme_is_pinned() {
    let core = core().await;
    let summary = import(&core, &case("ordinary"), Platform::Windows).await;
    assert_eq!(summary.settings_status, SettingsStatus::Imported);
    assert_eq!(
        summary.settings_imported,
        vec![
            "data.backup_db_on_exit",
            "ui.layout",
            "ui.reduced_motion",
            "assets.prefer_sgdb"
        ]
    );
    assert_eq!(setting(&core, "ui.layout").await, json!("compact"));
    assert_eq!(setting(&core, "ui.reduced_motion").await, json!(true));
    assert_eq!(setting(&core, "assets.prefer_sgdb").await, json!(false));
    assert_eq!(setting(&core, "data.backup_db_on_exit").await, json!(false));
    // A picked folder may be another PC's copy: `Start with System` is not taken from it.
    assert_eq!(
        setting(&core, "startup.launch_on_login").await,
        json!(false)
    );
    assert_eq!(
        summary.settings_skipped,
        vec![SkippedSetting {
            key: "Start with System".to_owned(),
            reason: SettingSkipReason::PickedFolder,
        }]
    );

    assert_eq!(
        summary.themes_imported,
        vec!["Dark (v2)", "Pink", "Custom", "Midnight", "Paper"]
    );
    assert_eq!(summary.theme_colors_repaired, 0);
    let midnight = theme_by_name(&core, "Midnight").await;
    assert_eq!(
        midnight.document["colors"]["background"],
        json!("#101018FF")
    );
    assert_eq!(midnight.document["colors"]["cardStart"], json!("#202030CC"));
    assert_eq!(midnight.document["colors"]["footer"], json!("#3377A6FF"));
    assert!(!midnight.is_builtin);
    let paper = theme_by_name(&core, "Paper").await;
    assert_eq!(paper.color_scheme, ColorScheme::Light);
    // `textMuted` has no v2 color: it comes from the built-in theme of the same scheme.
    let light = theme_by_name(&core, "Light").await;
    assert_eq!(
        paper.document["colors"]["textMuted"],
        light.document["colors"]["textMuted"]
    );
    let active = core.themes().active().await.expect("active");
    assert_eq!(active.mode, ThemeMode::Pinned);
    assert_eq!(active.name, "Midnight");
    assert_eq!(summary.pinned_theme, Some(midnight.id));

    assert_eq!(summary.sgdb_key, SgdbKeyOutcome::Imported);
    let stored = core
        .secrets()
        .sgdb_api_key()
        .await
        .expect("read")
        .expect("set");
    assert_eq!(stored.expose(), "0123456789abcdef0123456789abcdef");
    assert!(summary.remote_password_left_behind);
    // The summary the page gets holds no secret.
    let json = serde_json::to_string(&summary).expect("json");
    assert!(!json.contains("0123456789abcdef"));
    assert!(!json.contains("not-a-real-password"));
}

#[tokio::test]
async fn start_with_system_is_imported_from_the_default_location() {
    let core = core().await;
    let plan = plan_in(
        &core,
        &case("ordinary"),
        LegacySource::DefaultLocation,
        &TimeZone::UTC,
        Platform::Windows,
    )
    .await
    .expect("plan");
    let summary = core.legacy().apply_at(plan, NOW).await.expect("apply");
    assert!(
        summary
            .settings_imported
            .contains(&"startup.launch_on_login".to_owned())
    );
    assert_eq!(setting(&core, "startup.launch_on_login").await, json!(true));
    assert!(summary.settings_skipped.is_empty());
}

#[tokio::test]
async fn a_stored_sgdb_key_is_kept() {
    let core = core().await;
    core.secrets()
        .set_sgdb_api_key(SecretInput::new("MyOwnKey42".to_owned()))
        .await
        .expect("store");
    let summary = import(&core, &case("ordinary"), Platform::Unix).await;
    assert_eq!(summary.sgdb_key, SgdbKeyOutcome::KeyExists);
    let stored = core
        .secrets()
        .sgdb_api_key()
        .await
        .expect("read")
        .expect("set");
    assert_eq!(stored.expose(), "MyOwnKey42");
}

#[tokio::test]
async fn a_settings_json_in_another_format_is_skipped_and_the_games_import() {
    let core = core().await;
    let dir = folder(
        Some(&fixture("ordinary/data.json")),
        Some(&fixture("bad-settings/settings.json")),
    );
    let summary = import(&core, &dir, Platform::Unix).await;
    assert_eq!(summary.settings_status, SettingsStatus::Unsupported);
    assert_eq!(summary.games.len(), 3);
    assert!(summary.settings_imported.is_empty());
    assert!(summary.themes_imported.is_empty());
    assert_eq!(summary.sgdb_key, SgdbKeyOutcome::None);
    assert_eq!(
        setting(&core, "startup.launch_on_login").await,
        json!(false)
    );
    assert_eq!(
        core.themes().active().await.expect("active").mode,
        ThemeMode::System
    );
}

#[tokio::test]
async fn settings_that_are_missing_damaged_or_not_an_object_are_skipped() {
    let core = core().await;
    let data = fixture("ordinary/data.json");
    let cases: [(Option<&[u8]>, SettingsStatus); 4] = [
        (None, SettingsStatus::Missing),
        (
            Some(b"{\"Theme List\": [" as &[u8]),
            SettingsStatus::Damaged,
        ),
        (Some(b"[]"), SettingsStatus::Unsupported),
        (Some(b"{\"Theme List\": {}}"), SettingsStatus::Unsupported),
    ];
    for (settings, expected) in cases {
        let dir = folder(Some(&data), settings);
        let plan = plan(&core, &dir, Platform::Unix).await.expect("plan");
        assert_eq!(plan.counts().settings_status, expected);
        assert_eq!(plan.counts().themes, 0);
    }
}

#[tokio::test]
async fn only_the_keys_the_importer_reads_are_kept_and_each_value_stays_small() {
    let core = core().await;
    let data = fixture("ordinary/data.json");
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    // Deep nesting in a key the importer never reads: skipped without recursion.
    let text = format!(r#"{{"Theme List":[],"Unused":{deep},"Backup On Exit":true}}"#);
    let dir = folder(Some(&data), Some(text.as_bytes()));
    let planned = plan(&core, &dir, Platform::Unix).await.expect("plan");
    assert_eq!(planned.counts().settings_status, SettingsStatus::Imported);
    assert_eq!(planned.counts().settings, 1);
    // In a key it reads: that value is of the wrong type, and the rest still imports.
    let long = "x".repeat(10_000);
    let text = format!(
        r#"{{"Theme List":[{{"Theme Name":"Deep","Colors":{deep}}},{{"Theme Name":"{long}","Colors":{{}}}}],
            "Backup On Exit":{deep},"Display Type":2,"SteamGridDB API key":"{long}",
            "Remote Machine":{{"Password":"{long}","Junk":{deep}}}}}"#
    );
    let dir = folder(Some(&data), Some(text.as_bytes()));
    let summary = import(&core, &dir, Platform::Unix).await;
    assert_eq!(summary.settings_status, SettingsStatus::Imported);
    assert_eq!(summary.settings_imported, vec!["ui.layout"]);
    assert_eq!(
        summary.settings_skipped,
        vec![SkippedSetting {
            key: "Backup On Exit".to_owned(),
            reason: SettingSkipReason::InvalidValue,
        }]
    );
    assert_eq!(summary.sgdb_key, SgdbKeyOutcome::Refused);
    assert!(summary.remote_password_left_behind);
    let reasons: Vec<(u32, ThemeSkipReason)> = summary
        .themes_skipped
        .iter()
        .map(|t| (t.index, t.reason))
        .collect();
    assert_eq!(
        reasons,
        vec![
            (0, ThemeSkipReason::NoColors),
            (1, ThemeSkipReason::InvalidName)
        ]
    );
}

#[tokio::test]
async fn a_theme_list_past_its_cap_is_not_the_v2_format() {
    let core = core().await;
    let data = fixture("ordinary/data.json");
    let text = format!(r#"{{"Theme List":[{}0]}}"#, "0,".repeat(10_000));
    let dir = folder(Some(&data), Some(text.as_bytes()));
    let planned = plan(&core, &dir, Platform::Unix).await.expect("plan");
    assert_eq!(
        planned.counts().settings_status,
        SettingsStatus::Unsupported
    );
    // At the cap: every entry past the theme limit is skipped as too many.
    let text = format!(r#"{{"Theme List":[{}0]}}"#, "0,".repeat(9_999));
    let dir = folder(Some(&data), Some(text.as_bytes()));
    let summary = import(&core, &dir, Platform::Unix).await;
    assert_eq!(summary.settings_status, SettingsStatus::Imported);
    assert_eq!(summary.themes_skipped.len(), 10_000);
    assert!(
        summary.themes_skipped[500..]
            .iter()
            .all(|t| t.reason == ThemeSkipReason::TooMany)
    );
}

#[tokio::test]
async fn hostile_settings_are_checked_one_by_one() {
    let core = core().await;
    let dir = folder(
        Some(&fixture("empty-array/data.json")),
        Some(&fixture("hostile-settings/settings.json")),
    );
    let plan = plan_in(
        &core,
        &dir,
        LegacySource::DefaultLocation,
        &TimeZone::UTC,
        Platform::Windows,
    )
    .await
    .expect("plan");
    assert_eq!(plan.counts().sgdb_key, SgdbKeyOutcome::Refused);
    let summary = core.legacy().apply_at(plan, NOW).await.expect("apply");

    assert_eq!(summary.settings_imported, vec!["data.backup_db_on_exit"]);
    let mut skipped: Vec<&str> = summary
        .settings_skipped
        .iter()
        .map(|s| {
            assert_eq!(s.reason, SettingSkipReason::InvalidValue);
            s.key.as_str()
        })
        .collect();
    skipped.sort_unstable();
    assert_eq!(
        skipped,
        vec![
            "Display Type",
            "Performance Mode",
            "Prefer SteamGridDB Image",
            "Start with System"
        ]
    );
    assert_eq!(setting(&core, "ui.layout").await, json!("horizontal"));

    assert_eq!(summary.sgdb_key, SgdbKeyOutcome::Refused);
    assert!(core.secrets().sgdb_api_key().await.expect("read").is_none());
    assert!(!summary.remote_password_left_behind);

    assert_eq!(
        summary.themes_imported,
        vec!["dark (v2)", "Light (v2)", "Midnight"]
    );
    let dark = theme_by_name(&core, "dark (v2)").await;
    // #FAFAFA is light, so the missing and invalid colors come from the built-in Light theme.
    assert_eq!(dark.color_scheme, ColorScheme::Light);
    let light = theme_by_name(&core, "Light").await;
    for token in ["text", "cardStart", "cardEnd", "shadow"] {
        assert_eq!(
            dark.document["colors"][token], light.document["colors"][token],
            "{token}"
        );
    }
    assert_eq!(dark.document["colors"]["footer"], json!("#00FF0080"));
    assert_eq!(dark.document["colors"]["button"], json!("#FF00CC"));
    assert_eq!(summary.theme_colors_repaired, 4);
    let light_v2 = theme_by_name(&core, "Light (v2)").await;
    assert_eq!(
        light_v2.document["colors"]["background"],
        json!("#BBCCDDAA")
    );

    let reasons: Vec<(u32, ThemeSkipReason)> = summary
        .themes_skipped
        .iter()
        .map(|t| (t.index, t.reason))
        .collect();
    assert_eq!(
        reasons,
        vec![
            (2, ThemeSkipReason::InvalidName),
            (3, ThemeSkipReason::InvalidName),
            (4, ThemeSkipReason::NoColors),
            (5, ThemeSkipReason::InvalidName),
            (6, ThemeSkipReason::InvalidName),
            (7, ThemeSkipReason::InvalidName),
        ]
    );
    // `Current Theme` "dark" is the imported "dark (v2)", not the built-in Dark.
    let active = core.themes().active().await.expect("active");
    assert_eq!(active.selected_id, Some(dark.id));
}

#[tokio::test]
async fn a_current_theme_that_exists_already_is_not_pinned() {
    let core = core().await;
    let mine = core
        .themes()
        .create("Midnight", &json!({ "version": 1 }))
        .await
        .expect("create");
    let summary = import(&core, &case("ordinary"), Platform::Unix).await;
    assert!(
        summary.themes_skipped.iter().any(
            |t| t.name.as_deref() == Some("Midnight") && t.reason == ThemeSkipReason::NameTaken
        )
    );
    assert_eq!(summary.pinned_theme, None);
    assert_eq!(
        core.themes().active().await.expect("active").mode,
        ThemeMode::System
    );
    // The user's own theme is unchanged.
    assert_eq!(
        core.themes().get(mine.id).await.expect("get").document,
        mine.document
    );
}

#[tokio::test]
async fn the_internal_keys_are_not_settings() {
    let core = core().await;
    import(&core, &case("ordinary"), Platform::Unix).await;
    core.legacy().dismiss_offer().await.expect("dismiss");
    let all = core.settings().get_all().await.expect("all");
    assert!(!all.contains_key(IMPORTED_AT_KEY));
    assert!(!all.contains_key(OFFER_DISMISSED_AT_KEY));
    for key in [IMPORTED_AT_KEY, OFFER_DISMISSED_AT_KEY] {
        let error = core
            .settings()
            .set(key, json!(0))
            .await
            .expect_err("not a setting");
        assert_eq!(error.code(), "settings.unknown_key");
    }
}

#[test]
fn the_planned_key_never_prints() {
    let key = SecretKey::sgdb("0123456789abcdef0123456789abcdef").expect("valid");
    let printed = format!("{:?}", Some(Ok::<_, ()>(key)));
    assert!(!printed.contains("0123"));
    let _ = SecretName::SgdbApiKey;
}
