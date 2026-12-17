//! The IPC access control: which commands exist, and which the main window may call.
//!
//! The list lives in `command_names.rs`, which build.rs also includes (see there). The tests here
//! check that it matches what is registered and what is granted.

mod command_names;

use self::command_names::COMMANDS;

/// Permissions the main window holds besides one `allow-<command>` per app command. Each one is
/// something the UI needs, and nothing else:
///
/// - `core:event:allow-listen`, `core:event:allow-unlisten`: receive the core's events. Not
///   `allow-emit`: the page must not be able to fake an event.
///
/// No `dialog:*` permission ([ADR 0014]): the dialog plugin's JS `open()` takes a `defaultPath`
/// from the page and touches it. Commands that need a file open the native picker from Rust
/// (`games_add_via_picker`), which needs no webview permission. The same goes for the other
/// plugins that only Rust drives ([`RUST_ONLY_PLUGINS`]): no `autostart:*` (launch on login follows
/// a setting), no `opener:*` (`links_open` takes an ID from a fixed list, [ADR 0033]) and no
/// `updater:*` ([ADR 0034]).
///
/// [ADR 0014]: ../../../../docs/decisions/0014-file-paths-from-native-pickers.md
/// [ADR 0033]: ../../../../docs/decisions/0033-external-links-through-fixed-link-ids.md
/// [ADR 0034]: ../../../../docs/decisions/0034-installers-updater-and-release-workflow.md
const OTHER_PERMISSIONS: &[&str] = &["core:event:allow-listen", "core:event:allow-unlisten"];

/// Plugins that only Rust uses. The main window holds no permission of theirs, so the page cannot
/// open a dialog, register a program to run at login, open an address or install an update
/// (desktop.md § Webview hardening).
const RUST_ONLY_PLUGINS: &[&str] = &["dialog", "autostart", "opener", "updater"];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use super::*;

    const MANIFEST_DIR: &str = env!("CARGO_MANIFEST_DIR");

    fn capability() -> serde_json::Value {
        let path = Path::new(MANIFEST_DIR).join("capabilities/main.json");
        let text = std::fs::read_to_string(path).expect("read capabilities/main.json");
        serde_json::from_str(&text).expect("capabilities/main.json is JSON")
    }

    fn allow(command: &str) -> String {
        format!("allow-{}", command.replace('_', "-"))
    }

    #[test]
    fn registered_commands_are_the_listed_commands() {
        let mut types = specta::Types::default();
        let registered: Vec<String> =
            tauri_specta::internal::collect(&crate::commands::collect(), &mut types)
                .into_iter()
                .map(|command| command.name.into_owned())
                .collect();
        assert_eq!(registered, COMMANDS);
    }

    #[test]
    fn the_capability_grants_exactly_the_listed_commands_and_events() {
        let capability = capability();
        assert_eq!(capability["identifier"], "main");
        assert_eq!(capability["windows"], serde_json::json!(["main"]));
        assert_eq!(capability["local"], true);
        assert!(
            capability.get("webviews").is_none() && capability.get("remote").is_none(),
            "the capability must apply to the local main window only"
        );

        let granted: Vec<&str> = capability["permissions"]
            .as_array()
            .expect("permissions is an array")
            .iter()
            .map(|p| {
                p.as_str()
                    .expect("plain permission identifiers, without scopes")
            })
            .collect();
        let unique: BTreeSet<&str> = granted.iter().copied().collect();
        assert_eq!(unique.len(), granted.len(), "a permission is listed twice");

        let expected: BTreeSet<String> = COMMANDS
            .iter()
            .map(|c| allow(c))
            .chain(OTHER_PERMISSIONS.iter().map(|p| (*p).to_owned()))
            .collect();
        let granted: BTreeSet<String> = unique.into_iter().map(str::to_owned).collect();
        let missing: Vec<_> = expected.difference(&granted).collect();
        let stray: Vec<_> = granted.difference(&expected).collect();
        assert!(
            missing.is_empty() && stray.is_empty(),
            "capabilities/main.json: missing {missing:?}, not expected {stray:?}"
        );
    }

    /// The page holds no permission of a plugin that only Rust drives: no `dialog:*` (ADR 0014),
    /// `autostart:*`, `opener:*` (ADR 0033) or `updater:*` (ADR 0034), not even a `default` set.
    #[test]
    fn the_capability_grants_nothing_of_the_rust_only_plugins() {
        let capability = capability();
        let permissions = capability["permissions"]
            .as_array()
            .expect("permissions is an array");
        for permission in permissions {
            // A permission with a scope is an object with an `identifier`.
            let identifier = permission
                .as_str()
                .or_else(|| permission["identifier"].as_str())
                .expect("a permission is a string or has an identifier");
            for plugin in RUST_ONLY_PLUGINS {
                assert!(
                    !identifier.starts_with(&format!("{plugin}:")),
                    "capabilities/main.json grants `{identifier}`; only Rust may use the {plugin} plugin"
                );
            }
        }
    }

    /// No command takes a file path from the page (ADR 0014), and the page cannot drop files on
    /// the window either: Tauri would send it their paths.
    #[test]
    fn no_command_takes_a_path_and_file_drop_is_off() {
        assert!(!COMMANDS.contains(&"games_create_from_path"));
        assert!(COMMANDS.contains(&"games_add_via_picker"));

        let path = Path::new(MANIFEST_DIR).join("tauri.conf.json");
        let text = std::fs::read_to_string(path).expect("read tauri.conf.json");
        let config: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        let windows = config["app"]["windows"].as_array().expect("windows");
        assert!(!windows.is_empty());
        for window in windows {
            assert_eq!(
                window["dragDropEnabled"], false,
                "window {} must set dragDropEnabled: false",
                window["label"]
            );
        }
    }

    /// build.rs generated a permission file for each listed command, and for nothing else. A
    /// file left from a removed command fails here: delete `permissions/autogenerated`.
    #[test]
    fn build_rs_generated_a_permission_for_each_listed_command() {
        let dir = Path::new(MANIFEST_DIR).join("permissions/autogenerated");
        let generated: BTreeSet<String> = std::fs::read_dir(&dir)
            .expect("build.rs writes permissions/autogenerated")
            .map(|entry| entry.expect("dir entry").file_name())
            .filter_map(|name| name.to_str()?.strip_suffix(".toml").map(str::to_owned))
            .collect();
        let listed: BTreeSet<String> = COMMANDS.iter().map(|c| (*c).to_owned()).collect();
        assert_eq!(generated, listed);
        for command in COMMANDS {
            let text = std::fs::read_to_string(dir.join(format!("{command}.toml")))
                .expect("read permission file");
            assert!(
                text.contains(&format!("identifier = \"{}\"", allow(command)))
                    && text.contains(&format!("commands.allow = [\"{command}\"]")),
                "{command}.toml does not allow exactly its command"
            );
        }
    }
}
