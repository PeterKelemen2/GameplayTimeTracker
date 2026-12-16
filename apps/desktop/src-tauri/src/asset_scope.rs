//! The asset protocol's scope: the webview may load the game images and nothing else
//! (docs/architecture/desktop.md § Assets, § Webview hardening).
//!
//! `tauri.conf.json` enables the asset protocol with an **empty** static scope, so nothing is
//! reachable before the core opens. Once it has, [`allow_images`] allows the images folder,
//! recursively, at runtime. The database, the secrets file and the logs are outside that folder
//! (`paths.rs` tests it), so no `asset:` URL can name them.
//!
//! Tauri resolves symbolic links and `..` in each requested path before it checks the scope. The
//! folder is therefore allowed by its canonical path, and a link inside it that points elsewhere
//! is refused. Files whose names start with a dot (the store's temporary files) are not served.
//! The CSP allows `asset:` for images only (`img-src`), not for media or fetches.

use std::path::Path;

use tauri::{AppHandle, Manager, Wry};

/// Allows the asset protocol to read `root` and everything in it. Creates the folder first, so
/// that its canonical path exists. A failure is logged: the app then shows its fallback images.
pub(crate) fn allow_images(app: &AppHandle<Wry>, root: &Path) {
    let canonical = std::fs::create_dir_all(root).and_then(|()| std::fs::canonicalize(root));
    let canonical = match canonical {
        Ok(path) => path,
        Err(error) => {
            tracing::error!(kind = ?error.kind(), "cannot open the images folder");
            return;
        }
    };
    match app.asset_protocol_scope().allow_directory(&canonical, true) {
        Ok(()) => tracing::debug!(path = %canonical.display(), "images folder allowed"),
        Err(error) => tracing::error!(%error, "cannot allow the images folder"),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    fn config() -> serde_json::Value {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tauri.conf.json");
        let text = std::fs::read_to_string(path).expect("read tauri.conf.json");
        serde_json::from_str(&text).expect("JSON")
    }

    /// The images folder is allowed at runtime only; a static entry would be reachable before
    /// the core opens, and could name more than the images.
    #[test]
    fn the_asset_protocol_is_on_with_an_empty_static_scope() {
        let config = config();
        let asset = &config["app"]["security"]["assetProtocol"];
        assert_eq!(asset["enable"], true);
        assert_eq!(asset["scope"], serde_json::json!([]));
    }

    /// The CSP lets the asset protocol serve images, and nothing else: no media, no fetches.
    #[test]
    fn the_csp_allows_assets_for_images_only() {
        let config = config();
        let csp = config["app"]["security"]["csp"].as_str().expect("csp");
        let directives: Vec<&str> = csp.split(';').map(str::trim).collect();
        for directive in &directives {
            let allows_assets =
                directive.contains("asset:") || directive.contains("asset.localhost");
            assert!(
                !allows_assets || directive.starts_with("img-src "),
                "only img-src may name the asset protocol: {directive}"
            );
        }
        assert!(
            directives
                .iter()
                .any(|d| d.starts_with("img-src ") && d.contains("asset:"))
        );
        assert!(directives.contains(&"default-src 'self'"));
    }
}
