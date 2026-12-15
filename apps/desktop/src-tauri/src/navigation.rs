//! Navigation lock: the webview never navigates to a remote URL
//! (docs/architecture/desktop.md § Webview hardening).
//!
//! A script injected into the webview could navigate the window to a page it controls. That
//! page would not be under our CSP, and it would see the IPC bridge. The window therefore only
//! allows top-level navigation to the origin that serves the bundled frontend and, in
//! development, to the dev server.

use tauri::Url;

/// A `(scheme, host, port)` triple, compared exactly.
///
/// Not [`url::Origin`]: it is opaque for non-special schemes such as `tauri:`, and two opaque
/// origins are never equal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Origin {
    scheme: String,
    host: String,
    port: Option<u16>,
}

impl Origin {
    /// The origin Tauri serves the bundled frontend from: `http://tauri.localhost` on Windows
    /// (WebView2, with the default `useHttpsScheme: false`) and `tauri://localhost` elsewhere.
    pub(crate) fn app(windows: bool) -> Self {
        if windows {
            Self {
                scheme: "http".to_owned(),
                host: "tauri.localhost".to_owned(),
                port: Some(80),
            }
        } else {
            Self {
                scheme: "tauri".to_owned(),
                host: "localhost".to_owned(),
                port: None,
            }
        }
    }

    /// The origin of `url`, or `None` if it has no host (`data:`, `javascript:`, `about:`,
    /// `blob:`, `file:` …) or carries credentials (`http://tauri.localhost@evil.com` has the
    /// host `evil.com`; credentials are refused even when the host would match).
    fn of(url: &Url) -> Option<Self> {
        if !url.username().is_empty() || url.password().is_some() {
            return None;
        }
        Some(Self {
            scheme: url.scheme().to_owned(),
            host: url.host_str()?.to_owned(),
            port: url.port_or_known_default(),
        })
    }
}

/// The set of origins the main window may navigate to.
#[derive(Debug, Clone)]
pub(crate) struct NavigationPolicy {
    allowed: Vec<Origin>,
}

impl NavigationPolicy {
    /// Allows `app` and, if given, the origin of the dev server URL.
    pub(crate) fn new(app: Origin, dev_url: Option<&Url>) -> Self {
        let mut allowed = vec![app];
        allowed.extend(dev_url.and_then(Origin::of));
        Self { allowed }
    }

    /// Whether the webview may navigate to `url`.
    pub(crate) fn allows(&self, url: &Url) -> bool {
        Origin::of(url).is_some_and(|origin| self.allowed.contains(&origin))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEV_URL: &str = "http://localhost:1420";

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap_or_else(|e| panic!("test URL {s:?} does not parse: {e}"))
    }

    fn release(windows: bool) -> NavigationPolicy {
        NavigationPolicy::new(Origin::app(windows), None)
    }

    fn dev(windows: bool) -> NavigationPolicy {
        NavigationPolicy::new(Origin::app(windows), Some(&url(DEV_URL)))
    }

    fn assert_allowed(policy: &NavigationPolicy, urls: &[&str]) {
        for u in urls {
            assert!(
                policy.allows(&url(u)),
                "{u} should be allowed by {policy:?}"
            );
        }
    }

    fn assert_blocked(policy: &NavigationPolicy, urls: &[&str]) {
        for u in urls {
            assert!(
                !policy.allows(&url(u)),
                "{u} should be blocked by {policy:?}"
            );
        }
    }

    /// URLs that no policy may allow, on any platform, in any build.
    const ALWAYS_BLOCKED: &[&str] = &[
        "https://example.com/",
        "http://evil.com/",
        "javascript:alert(1)",
        "data:text/html,<script>alert(1)</script>",
        "data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==",
        "file:///etc/passwd",
        "file:///C:/Windows/System32/cmd.exe",
        "about:blank",
        "about:srcdoc",
        "blob:tauri://localhost/0b6f4c2e-5d0a-4a43-9c55-0d0c3b1c2a11",
        "blob:http://tauri.localhost/0b6f4c2e-5d0a-4a43-9c55-0d0c3b1c2a11",
        "tauri:localhost",
        "tauri://localhost.evil.com/",
        "tauri://evil.com/",
        "tauri://localhost@evil.com/",
        "tauri://user:pass@localhost/",
        "tauri://localhost:8080/",
        "http://tauri.localhost.evil.com/",
        "http://tauri.localhost@evil.com/",
        "http://evil.com@tauri.localhost/",
        "http://tauri.localhost:8080/",
        "http://tauri.localhost./",
        "https://tauri.localhost/",
        "ipc://localhost/",
        "http://ipc.localhost/",
        "asset://localhost/etc/passwd",
        "http://asset.localhost/",
        "http://localhost:1420@evil.com/",
        "http://localhost:1421/",
        "https://localhost:1420/",
        "ws://localhost:1420/",
        "http://127.0.0.1:1420/",
        "http://localhost/",
    ];

    #[test]
    fn linux_and_macos_allow_only_the_tauri_scheme() {
        for policy in [release(false), dev(false)] {
            assert_allowed(
                &policy,
                &[
                    "tauri://localhost",
                    "tauri://localhost/",
                    "tauri://localhost/index.html",
                    "tauri://localhost/games/1?tab=sessions#top",
                ],
            );
            // The Windows origin is not the app on this platform.
            assert_blocked(&policy, &["http://tauri.localhost/"]);
            assert_blocked(&policy, ALWAYS_BLOCKED);
        }
    }

    #[test]
    fn windows_allows_only_http_tauri_localhost() {
        for policy in [release(true), dev(true)] {
            assert_allowed(
                &policy,
                &[
                    "http://tauri.localhost",
                    "http://tauri.localhost/",
                    "http://tauri.localhost:80/index.html",
                    // Hosts of special schemes are normalised to lower case.
                    "http://TAURI.LOCALHOST/games",
                ],
            );
            // The Linux origin is not the app on this platform.
            assert_blocked(&policy, &["tauri://localhost/"]);
            assert_blocked(&policy, ALWAYS_BLOCKED);
        }
    }

    #[test]
    fn dev_server_is_allowed_only_in_dev() {
        for windows in [false, true] {
            assert_blocked(
                &release(windows),
                &[DEV_URL, "http://localhost:1420/index.html"],
            );
            assert_allowed(
                &dev(windows),
                &[DEV_URL, "http://localhost:1420/src/main.ts?t=1"],
            );
        }
    }

    #[test]
    fn dev_url_with_credentials_is_not_allowed() {
        let policy =
            NavigationPolicy::new(Origin::app(false), Some(&url("http://user@localhost:1420")));
        assert_blocked(&policy, &[DEV_URL, "http://user@localhost:1420/"]);
    }
}
