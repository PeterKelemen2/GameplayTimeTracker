fn main() {
    // M1: when the app gets its own commands, list them in an app manifest:
    //
    //     tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
    //         tauri_build::AppManifest::new().commands(&["games_list", /* ... */]),
    //     ))
    //
    // Without it, Tauri 2 lets every window call every app command. With it, each command
    // needs an `allow-<command>` permission, which capabilities/main.json grants to the
    // `main` window only.
    tauri_build::build();
}
