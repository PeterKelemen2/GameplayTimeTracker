//! The shell's part of connecting to a cloud server ([ADR 0044]): the native confirmation and
//! the browser open, for the core's [`ConnectUi`].
//!
//! `cloud_connect_begin` and `cloud_account_change_url` (Change address, a new pairing) claim the
//! one native-dialog slot before anything else, and the slot is freed as soon as the confirmation
//! step is over ([`ConnectUi::confirmation_done`]): the wait for the browser (up to 10 minutes)
//! holds no dialog. The page never sends the authorize address;
//! the core builds it, and [`crate::links::open_pairing`] opens it from Rust within the rate limit
//! of [ADR 0033].
//!
//! [ADR 0033]: ../../../../docs/decisions/0033-external-links-through-fixed-link-ids.md
//! [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md

use std::sync::{Mutex, PoisonError};

use desktop_core::backups::BackupConfirmRequest;
use desktop_core::cloud::{BrowserOpen, ConnectUi};
use desktop_core::launcher::Confirmation;
use tauri::{AppHandle, WebviewWindow, Wry};

use crate::picker::OpenGuard;

/// The dialog and the browser of one `cloud_connect_begin` or `cloud_account_change_url`.
pub(crate) struct NativeConnectUi {
    app: AppHandle<Wry>,
    window: WebviewWindow<Wry>,
    /// The native-dialog slot, held from the start of the command to the end of the
    /// confirmation step.
    slot: Mutex<Option<OpenGuard>>,
}

impl NativeConnectUi {
    pub(crate) fn new(app: AppHandle<Wry>, window: WebviewWindow<Wry>, slot: OpenGuard) -> Self {
        Self {
            app,
            window,
            slot: Mutex::new(Some(slot)),
        }
    }
}

impl ConnectUi for NativeConnectUi {
    async fn confirm(&self, request: &BackupConfirmRequest) -> Confirmation {
        crate::confirm::show_core_confirmation(&self.window, request).await
    }

    fn confirmation_done(&self) {
        drop(
            self.slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
    }

    async fn open_browser(&self, url: &str) -> BrowserOpen {
        crate::links::open_pairing(&self.app, url).await
    }
}
