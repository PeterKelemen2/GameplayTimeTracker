// The app's IPC commands, by their Rust names. This file is shared:
//
// - `build.rs` includes it, and tauri-build generates an `allow-<command>` and a `deny-<command>`
//   permission for each name. With this app manifest, Tauri refuses every app command that the
//   calling window's capability does not grant.
// - `capabilities/main.json` grants `allow-<command>` for each, to the main window only.
// - `commands::collect` registers the same commands with tauri-specta.
//
// The tests in `acl.rs` fail if the three disagree, so a command cannot be added without its
// permission, and no permission can be granted for a command that does not exist.

/// Every app command, in the order of `commands::collect`.
pub const COMMANDS: &[&str] = &[
    "games_list",
    "games_get",
    "games_add_via_picker",
    "games_update",
    "games_delete",
    "launch_configs_list",
    "launch_configs_create",
    "launch_configs_update",
    "launch_configs_delete",
    "launch_configs_set_default",
    "processes_list",
    "processes_create",
    "processes_update",
    "processes_delete",
    "sessions_active",
    "settings_get_all",
    "settings_set",
    "secrets_sgdb_key_status",
    "secrets_sgdb_key_set",
    "secrets_sgdb_key_clear",
    "launcher_launch",
    "themes_list",
    "themes_get",
    "themes_active",
    "themes_set_active",
    "themes_create",
    "themes_update",
    "themes_duplicate",
    "themes_delete",
    "launcher_locate_via_picker",
    "themes_import_via_picker",
    "themes_export_via_picker",
    "assets_refresh",
    "assets_set_custom_via_picker",
    "assets_clear",
    "assets_sgdb_search",
    "assets_set_sgdb_id",
    "stats_daily",
    "stats_totals",
    "sessions_list",
    "sessions_add_manual",
    "sessions_delete",
    "transfer_export_via_picker",
    "transfer_import_via_picker",
    "legacy_detect",
    "legacy_import_detected",
    "legacy_import_via_picker",
    "legacy_offer_dismiss",
    "backups_config_get",
    "backups_config_set_save_path_via_picker",
    "backups_config_update",
    "backups_config_clear",
    "backups_root_get",
    "backups_snapshots_list",
    "backups_snapshot_files",
    "backups_snapshot_create",
    "backups_snapshot_delete",
    "links_open",
    "updates_check",
];
