//! External links ([ADR 0033], desktop.md § Webview hardening).
//!
//! The page never sends a web address. It sends a [`LinkId`], and [`LinkId::url`] maps it to a
//! fixed `https` address on `github.com`. [`open`] opens it in the system browser with the opener
//! plugin, called from Rust: the webview has no `opener:*` permission, and the plugin's script that
//! opens `<a target="_blank">` clicks is not injected ([`plugin`]).
//!
//! A [`RateLimiter`] allows at most one open a second and 10 in any 10 minutes, so a script in the
//! page cannot flood the browser with tabs. It is in memory and starts empty with the app.
//!
//! The pairing's authorize page ([ADR 0044]) is the second, fixed kind of address: the core builds
//! it from the server address the user confirmed in a native dialog, and [`open_pairing`] opens it
//! within the same rate limit.
//!
//! [ADR 0033]: ../../../../docs/decisions/0033-external-links-through-fixed-link-ids.md
//! [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use desktop_core::error::ErrorPayload;
use serde::{Deserialize, Serialize};
use tauri::plugin::Plugin;
use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_opener::OpenerExt;

/// A web page that the app can open. The page sends one of these IDs (a string union in the
/// TypeScript bindings); any other value fails to deserialize before a command runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LinkId {
    /// The v2.0.0 release, which converts older data (`legacy.unsupported_version`).
    ReleaseV2,
    /// The guide to the import from v2, at the `v3.0.0` tag.
    ImportGuide,
    /// The releases page, for the updater on a deb install ([ADR 0034]).
    ///
    /// [ADR 0034]: ../../../../docs/decisions/0034-installers-updater-and-release-workflow.md
    Releases,
}

impl LinkId {
    /// Every link, in the order of ADR 0033's table.
    #[cfg(test)]
    pub(crate) const ALL: [Self; 3] = [Self::ReleaseV2, Self::ImportGuide, Self::Releases];

    /// The address of the link. The table of ADR 0033; a test checks each address.
    pub(crate) const fn url(self) -> &'static str {
        match self {
            // The same address that `legacy.unsupported_version` names in its details.
            Self::ReleaseV2 => desktop_core::legacy::V2_RELEASE_URL,
            Self::ImportGuide => {
                "https://github.com/PeterKelemen2/GameplayTimeTracker/blob/v3.0.0/docs/guides/import-from-v2.md"
            }
            Self::Releases => "https://github.com/PeterKelemen2/GameplayTimeTracker/releases",
        }
    }
}

/// The plugin, registered in `lib.rs`. Without its click script: a link in the page opens nothing.
pub(crate) fn plugin() -> impl Plugin<Wry> {
    tauri_plugin_opener::Builder::new()
        .open_js_links_on_click(false)
        .build()
}

/// The shell's state for links: the rate limiter, managed in `lib.rs`.
#[derive(Default)]
pub(crate) struct Links {
    limiter: Mutex<RateLimiter>,
}

/// Opens the link in the system browser. Returns `false` when the rate limit drops the call: then
/// nothing opens. An OS failure is `links.open_failed`, with no address in the message.
pub(crate) async fn open(app: &AppHandle<Wry>, link: LinkId) -> Result<bool, ErrorPayload> {
    tracing::info!(?link, "opening a link");
    match open_limited(app, link.url().to_owned()).await {
        Opened::Yes => Ok(true),
        Opened::RateLimited => Ok(false),
        Opened::Failed => Err(open_failed()),
    }
}

/// Opens the authorize page of a pairing ([ADR 0044]): the second, fixed kind of external
/// address. The core built `url` from the server address the user confirmed in a native dialog;
/// the page never supplies it. It shares the rate limit of [`open`]. The address is not logged.
///
/// [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
pub(crate) async fn open_pairing(
    app: &AppHandle<Wry>,
    url: &str,
) -> desktop_core::cloud::BrowserOpen {
    use desktop_core::cloud::BrowserOpen;

    // The core builds only http(s) addresses; anything else is a bug, and opens nothing.
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        tracing::error!("refusing to open a pairing address that is not http(s)");
        return BrowserOpen::Failed;
    }
    tracing::info!("opening the server's sign-in page");
    match open_limited(app, url.to_owned()).await {
        Opened::Yes => BrowserOpen::Opened,
        Opened::RateLimited => BrowserOpen::RateLimited,
        Opened::Failed => BrowserOpen::Failed,
    }
}

/// What [`open_limited`] did.
enum Opened {
    Yes,
    RateLimited,
    Failed,
}

/// Opens `url` with the opener plugin, within the shared rate limit.
async fn open_limited(app: &AppHandle<Wry>, url: String) -> Opened {
    let allowed = app
        .state::<Links>()
        .limiter
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .try_acquire(Instant::now());
    if !allowed {
        tracing::debug!("nothing opened: rate limit");
        return Opened::RateLimited;
    }
    let app = app.clone();
    // The OS call can block for a moment (ShellExecute on Windows).
    let opened =
        tauri::async_runtime::spawn_blocking(move || app.opener().open_url(url, None::<&str>))
            .await;
    match opened {
        Ok(Ok(())) => Opened::Yes,
        Ok(Err(error)) => {
            // The plugin's error can name the address; only its kind is logged.
            tracing::warn!(error = error_kind(&error), "cannot open the page");
            Opened::Failed
        }
        Err(error) => {
            tracing::error!(%error, "the task that opens the page failed");
            Opened::Failed
        }
    }
}

/// A short description of an opener error that holds no address.
fn error_kind(error: &tauri_plugin_opener::Error) -> &'static str {
    match error {
        tauri_plugin_opener::Error::Io(_) => "i/o error",
        _ => "opener error",
    }
}

/// `links.open_failed`. The message names no address.
fn open_failed() -> ErrorPayload {
    ErrorPayload {
        code: "links.open_failed".to_owned(),
        message: "The system could not open the page in a web browser".to_owned(),
        details: None,
    }
}

/// The rate limit of [`open`]: at most one open in each [`MIN_GAP`], and at most [`WINDOW_MAX`]
/// in any [`WINDOW`]. Pure: the caller gives the time.
#[derive(Debug, Default)]
pub(crate) struct RateLimiter {
    /// The times of the opens in the last [`WINDOW`], oldest first.
    recent: VecDeque<Instant>,
}

/// The shortest time between two opens.
const MIN_GAP: Duration = Duration::from_secs(1);
/// The sliding window of the second limit.
const WINDOW: Duration = Duration::from_secs(10 * 60);
/// The most opens in one [`WINDOW`].
const WINDOW_MAX: usize = 10;

impl RateLimiter {
    /// True, and counts the open, when an open at `now` is within the limits. False, and counts
    /// nothing, when it is not.
    pub(crate) fn try_acquire(&mut self, now: Instant) -> bool {
        while self
            .recent
            .front()
            .is_some_and(|&at| now.saturating_duration_since(at) >= WINDOW)
        {
            self.recent.pop_front();
        }
        if self
            .recent
            .back()
            .is_some_and(|&last| now.saturating_duration_since(last) < MIN_GAP)
        {
            return false;
        }
        if self.recent.len() >= WINDOW_MAX {
            return false;
        }
        self.recent.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// The IDs of ADR 0033, as the page sends them.
    const ADR_IDS: [&str; 3] = ["release_v2", "import_guide", "releases"];

    #[test]
    fn the_id_list_is_complete() {
        // A new variant fails to compile here: add it to `LinkId::ALL`, ADR 0033 and `ADR_IDS`.
        for link in LinkId::ALL {
            match link {
                LinkId::ReleaseV2 | LinkId::ImportGuide | LinkId::Releases => {}
            }
        }
        let names: Vec<String> = LinkId::ALL
            .iter()
            .map(|link| {
                serde_json::to_value(link)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        assert_eq!(names, ADR_IDS);
        for name in ADR_IDS {
            let link: LinkId = serde_json::from_value(serde_json::json!(name)).unwrap();
            assert!(LinkId::ALL.contains(&link));
        }
        let urls: BTreeSet<&str> = LinkId::ALL.iter().map(|link| link.url()).collect();
        assert_eq!(urls.len(), LinkId::ALL.len(), "two links share an address");
    }

    #[test]
    fn the_page_cannot_send_anything_but_an_id() {
        for value in [
            serde_json::json!("https://github.com/"),
            serde_json::json!("ReleaseV2"),
            serde_json::json!("release_v2 "),
            serde_json::json!(""),
            serde_json::json!(0),
            serde_json::json!(null),
            serde_json::json!({ "url": "https://github.com/" }),
        ] {
            assert!(
                serde_json::from_value::<LinkId>(value.clone()).is_err(),
                "{value} was accepted"
            );
        }
    }

    #[test]
    fn every_address_is_a_plain_github_https_address() {
        for link in LinkId::ALL {
            let text = link.url();
            let url = tauri::Url::parse(text).unwrap_or_else(|e| panic!("{link:?}: {e}"));
            assert_eq!(url.scheme(), "https", "{link:?}");
            assert_eq!(url.host_str(), Some("github.com"), "{link:?}");
            assert_eq!(url.username(), "", "{link:?} has user info");
            assert_eq!(url.password(), None, "{link:?} has user info");
            assert_eq!(url.port(), None, "{link:?} has a port");
            assert_eq!(url.query(), None, "{link:?} has a query");
            assert_eq!(url.fragment(), None, "{link:?} has a fragment");
            // Parsing changed nothing: no case folding, no escapes, nothing hidden.
            assert_eq!(url.as_str(), text, "{link:?}");
            assert!(
                url.path()
                    .starts_with("/PeterKelemen2/GameplayTimeTracker/")
            );
        }
    }

    #[test]
    fn the_addresses_are_the_ones_of_adr_0033() {
        assert_eq!(
            LinkId::ReleaseV2.url(),
            "https://github.com/PeterKelemen2/GameplayTimeTracker/releases/tag/v2.0.0"
        );
        assert_eq!(
            LinkId::ImportGuide.url(),
            "https://github.com/PeterKelemen2/GameplayTimeTracker/blob/v3.0.0/docs/guides/import-from-v2.md"
        );
        assert_eq!(
            LinkId::Releases.url(),
            "https://github.com/PeterKelemen2/GameplayTimeTracker/releases"
        );
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn at_most_one_open_a_second() {
        let start = Instant::now();
        let mut limiter = RateLimiter::default();
        assert!(limiter.try_acquire(start));
        assert!(!limiter.try_acquire(start));
        assert!(!limiter.try_acquire(start + Duration::from_millis(999)));
        assert!(limiter.try_acquire(start + secs(1)));
        // A refused call does not move the one-second gap.
        assert!(!limiter.try_acquire(start + Duration::from_millis(1500)));
        assert!(limiter.try_acquire(start + secs(2)));
    }

    #[test]
    fn at_most_ten_opens_in_ten_minutes() {
        let start = Instant::now();
        let mut limiter = RateLimiter::default();
        for i in 0..10 {
            assert!(limiter.try_acquire(start + secs(i * 5)), "open {i}");
        }
        // The 11th is refused for as long as the first is less than 10 minutes old.
        assert!(!limiter.try_acquire(start + secs(60)));
        assert!(!limiter.try_acquire(start + secs(599)));
        // At 10 minutes the first leaves the window: one more is allowed, then the next waits
        // for the second (at 5 s) to leave.
        assert!(limiter.try_acquire(start + secs(600)));
        assert!(!limiter.try_acquire(start + secs(602)));
        assert!(limiter.try_acquire(start + secs(605)));
    }

    #[test]
    fn refused_calls_do_not_count() {
        let start = Instant::now();
        let mut limiter = RateLimiter::default();
        assert!(limiter.try_acquire(start));
        for i in 0..1000 {
            assert!(!limiter.try_acquire(start + Duration::from_micros(i)));
        }
        for i in 1..10 {
            assert!(limiter.try_acquire(start + secs(i)), "open {i}");
        }
        assert!(!limiter.try_acquire(start + secs(10)));
    }

    #[test]
    fn the_error_names_no_address() {
        let error = open_failed();
        assert_eq!(error.code, "links.open_failed");
        assert!(!error.message.contains("http"));
        assert!(!error.message.contains("github"));
        assert_eq!(error.details, None);
    }
}
