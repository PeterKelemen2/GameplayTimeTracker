// The app commands, shared with the crate.
include!("src/acl/command_names.rs");

fn main() {
    // An app manifest that lists the commands. Without it, Tauri 2 lets every window call every
    // app command. With it, each command needs its `allow-<command>` permission, which
    // capabilities/main.json grants to the `main` window only.
    let manifest = tauri_build::AppManifest::new().commands(COMMANDS);
    if let Err(error) =
        tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
    {
        // `{:#}` prints anyhow's chain of causes.
        panic!("tauri-build failed: {error:#}");
    }
}
