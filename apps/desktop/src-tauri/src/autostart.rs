//! Starting GTT when the user logs in (docs/architecture/desktop.md § Process model, Autostart).
//!
//! The setting `startup.launch_on_login` is the only interface. The OS side is the autostart
//! plugin: a value in the registry `Run` key on Windows, an XDG autostart entry
//! (`~/.config/autostart/*.desktop`) on Linux. Only Rust drives it:
//!
//! - the webview has no `autostart:*` permission (capabilities/main.json), so a script in the page
//!   cannot register a program to run at login, or change what runs. The page can only set the
//!   setting, which the core validates as a boolean;
//! - [`sync`] reads the setting and brings the OS in line with it: once when the app starts, on
//!   every `settings-changed` that names the key, and after the forwarder missed events. The
//!   event forwarder runs it, so it never runs twice at the same time.
//!
//! The decision is [`reconcile`], over the [`LoginItem`] trait, so tests need no real OS. It asks
//! the OS first and calls `enable` or `disable` only when the state differs. A state that cannot
//! be read changes nothing.
//!
//! Failures go to the log as a warning that holds no path: the plugin's error text can name the
//! executable or the autostart folder, so it is in a debug record. The setting stays as the user
//! set it, and the next start tries again.
//!
//! The plugin starts the app with [`LAUNCH_ARG`]. Nothing at the first launch reads it:
//! `startup.start_minimized` alone decides whether the window starts hidden. It matters for a
//! second launch. See [`launched_by_login`].

use std::io::ErrorKind;

use desktop_core::{Core, settings};
use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_autostart::{AutoLaunchManager, Builder, Error as PluginError, ManagerExt};

/// The argument the OS passes when it starts the app at login.
pub(crate) const LAUNCH_ARG: &str = "--autostart";

/// The name of the entry in the OS: the registry value, and the `.desktop` file name. A fixed
/// string, so renaming the product does not leave an old entry behind that nothing removes.
const ENTRY_NAME: &str = "Gameplay Time Tracker";

/// The plugin, registered in `lib.rs`. It only manages the OS entry; the webview cannot reach it.
pub(crate) fn plugin() -> TauriPlugin<Wry> {
    Builder::new().app_name(ENTRY_NAME).arg(LAUNCH_ARG).build()
}

/// True if the arguments of a launch (the program name first, as the single-instance plugin gives
/// them) hold [`LAUNCH_ARG`].
///
/// An app that the OS starts at login, while another instance already runs, must not raise that
/// instance's window: nobody asked to see it. A launch by the user, from a menu or a shortcut, has
/// no marker and shows the window. The marker does nothing else, and the arguments are never
/// logged, because they can hold paths.
pub(crate) fn launched_by_login(args: &[String]) -> bool {
    args.iter().skip(1).any(|arg| arg == LAUNCH_ARG)
}

/// What [`reconcile`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    /// The OS already matched the setting.
    Unchanged,
    Enabled,
    Disabled,
}

/// Which OS call failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Query,
    Enable,
    Disable,
}

/// A failed OS call. `detail` can name the executable or the autostart folder: debug logs only.
#[derive(Debug)]
struct OsError {
    /// The I/O error kind, when the plugin gave an I/O error. Safe to log.
    kind: Option<ErrorKind>,
    detail: String,
}

impl From<PluginError> for OsError {
    fn from(error: PluginError) -> Self {
        match error {
            PluginError::Io(error) => Self {
                kind: Some(error.kind()),
                detail: error.to_string(),
            },
            other => Self {
                kind: None,
                detail: other.to_string(),
            },
        }
    }
}

#[derive(Debug)]
struct Failure {
    step: Step,
    error: OsError,
}

impl Failure {
    fn log(&self) {
        tracing::warn!(
            step = ?self.step,
            io_kind = ?self.error.kind,
            "cannot update launch on login"
        );
        tracing::debug!(step = ?self.step, detail = %self.error.detail, "cannot update launch on login");
    }
}

/// The OS entry that starts the app at login. [`AutoLaunchManager`] in production, a fake in tests.
trait LoginItem {
    fn is_enabled(&self) -> Result<bool, OsError>;
    fn enable(&self) -> Result<(), OsError>;
    fn disable(&self) -> Result<(), OsError>;
}

impl LoginItem for AutoLaunchManager {
    fn is_enabled(&self) -> Result<bool, OsError> {
        Self::is_enabled(self).map_err(OsError::from)
    }

    fn enable(&self) -> Result<(), OsError> {
        Self::enable(self).map_err(OsError::from)
    }

    fn disable(&self) -> Result<(), OsError> {
        Self::disable(self).map_err(OsError::from)
    }
}

/// Makes the OS entry match `wanted`, and calls `enable` or `disable` only if it differs. Disabling
/// an entry that is not there can fail on some systems, and enabling one that is there rewrites it
/// for nothing.
fn reconcile(item: &impl LoginItem, wanted: bool) -> Result<Change, Failure> {
    let current = item.is_enabled().map_err(|error| Failure {
        step: Step::Query,
        error,
    })?;
    match (current, wanted) {
        (false, true) => item
            .enable()
            .map(|()| Change::Enabled)
            .map_err(|error| Failure {
                step: Step::Enable,
                error,
            }),
        (true, false) => item
            .disable()
            .map(|()| Change::Disabled)
            .map_err(|error| Failure {
                step: Step::Disable,
                error,
            }),
        _ => Ok(Change::Unchanged),
    }
}

/// Reads `startup.launch_on_login` and brings the OS in line with it. Logs a failure, and returns.
///
/// The OS call (a registry write or a file) runs on a blocking thread, so a slow disk never holds
/// the event forwarder.
pub(crate) async fn sync(app: &AppHandle<Wry>) {
    let Some(core) = app.try_state::<Core>() else {
        return;
    };
    let wanted = match core.settings().get(settings::STARTUP_LAUNCH_ON_LOGIN).await {
        Ok(wanted) => wanted,
        Err(error) => {
            tracing::warn!(code = %error.code(), %error, "cannot read startup.launch_on_login");
            return;
        }
    };
    let handle = app.clone();
    let result =
        tauri::async_runtime::spawn_blocking(move || reconcile(&*handle.autolaunch(), wanted))
            .await;
    match result {
        Ok(Ok(Change::Unchanged)) => tracing::debug!(wanted, "launch on login is up to date"),
        Ok(Ok(change)) => tracing::info!(?change, "launch on login updated"),
        Ok(Err(failure)) => failure.log(),
        Err(error) => tracing::warn!(%error, "the launch on login task failed"),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::io;
    use std::path::Path;

    use super::*;

    /// A fake OS entry that records the calls and can fail.
    struct Fake {
        enabled: Cell<bool>,
        calls: RefCell<Vec<&'static str>>,
        fail: Option<Step>,
    }

    impl Fake {
        fn new(enabled: bool) -> Self {
            Self {
                enabled: Cell::new(enabled),
                calls: RefCell::default(),
                fail: None,
            }
        }

        fn failing(enabled: bool, step: Step) -> Self {
            Self {
                fail: Some(step),
                ..Self::new(enabled)
            }
        }

        fn calls(&self) -> Vec<&'static str> {
            self.calls.borrow().clone()
        }

        fn call(&self, name: &'static str, step: Step) -> Result<(), OsError> {
            self.calls.borrow_mut().push(name);
            if self.fail == Some(step) {
                return Err(OsError {
                    kind: Some(ErrorKind::PermissionDenied),
                    detail: "/home/someone/.config/autostart: denied".to_owned(),
                });
            }
            Ok(())
        }
    }

    impl LoginItem for Fake {
        fn is_enabled(&self) -> Result<bool, OsError> {
            self.call("is_enabled", Step::Query)?;
            Ok(self.enabled.get())
        }

        fn enable(&self) -> Result<(), OsError> {
            self.call("enable", Step::Enable)?;
            self.enabled.set(true);
            Ok(())
        }

        fn disable(&self) -> Result<(), OsError> {
            self.call("disable", Step::Disable)?;
            self.enabled.set(false);
            Ok(())
        }
    }

    #[test]
    fn it_enables_when_wanted_and_off() {
        let os = Fake::new(false);
        assert_eq!(reconcile(&os, true).expect("reconcile"), Change::Enabled);
        assert_eq!(os.calls(), ["is_enabled", "enable"]);
        assert!(os.enabled.get());
    }

    #[test]
    fn it_disables_when_not_wanted_and_on() {
        let os = Fake::new(true);
        assert_eq!(reconcile(&os, false).expect("reconcile"), Change::Disabled);
        assert_eq!(os.calls(), ["is_enabled", "disable"]);
        assert!(!os.enabled.get());
    }

    #[test]
    fn it_does_nothing_when_the_os_already_matches() {
        for state in [true, false] {
            let os = Fake::new(state);
            assert_eq!(reconcile(&os, state).expect("reconcile"), Change::Unchanged);
            // Only the question: no `enable` that rewrites the entry, no `disable` of a missing one.
            assert_eq!(os.calls(), ["is_enabled"]);
        }
    }

    #[test]
    fn a_second_run_changes_nothing() {
        let os = Fake::new(false);
        reconcile(&os, true).expect("first");
        os.calls.borrow_mut().clear();
        assert_eq!(reconcile(&os, true).expect("second"), Change::Unchanged);
        assert_eq!(os.calls(), ["is_enabled"]);
    }

    #[test]
    fn a_state_that_cannot_be_read_changes_nothing() {
        for wanted in [true, false] {
            let os = Fake::failing(false, Step::Query);
            let failure = reconcile(&os, wanted).expect_err("must fail");
            assert_eq!(failure.step, Step::Query);
            assert_eq!(os.calls(), ["is_enabled"]);
        }
    }

    #[test]
    fn a_failed_enable_or_disable_is_reported_with_its_step() {
        let os = Fake::failing(false, Step::Enable);
        let failure = reconcile(&os, true).expect_err("must fail");
        assert_eq!(failure.step, Step::Enable);
        assert_eq!(failure.error.kind, Some(ErrorKind::PermissionDenied));
        assert!(!os.enabled.get());

        let os = Fake::failing(true, Step::Disable);
        let failure = reconcile(&os, false).expect_err("must fail");
        assert_eq!(failure.step, Step::Disable);
        assert!(os.enabled.get());
    }

    #[test]
    fn plugin_errors_keep_their_io_kind_and_nothing_else_is_promoted() {
        let io = PluginError::Io(io::Error::new(ErrorKind::NotFound, "gone"));
        let error = OsError::from(io);
        assert_eq!(error.kind, Some(ErrorKind::NotFound));

        // An error that is only text has no kind to log, so the warning holds none.
        let text = PluginError::Anyhow("app path doesn't exist: /somewhere".to_owned());
        let error = OsError::from(text);
        assert_eq!(error.kind, None);
        assert!(error.detail.contains("/somewhere"));
    }

    #[test]
    fn the_marker_is_found_after_the_program_name_only() {
        let args = |list: &[&str]| list.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
        assert!(launched_by_login(&args(&["gtt", "--autostart"])));
        assert!(launched_by_login(&args(&["gtt", "--other", "--autostart"])));
        assert!(!launched_by_login(&args(&["gtt"])));
        assert!(!launched_by_login(&[]));
        // The program name is not an argument, and the marker must match exactly.
        assert!(!launched_by_login(&args(&["--autostart"])));
        for near in [
            "--autostart=1",
            "--Autostart",
            "-autostart",
            "autostart",
            " --autostart",
            "--autostart ",
            "/opt/--autostart",
            "",
        ] {
            assert!(!launched_by_login(&args(&["gtt", near])), "{near:?}");
        }
    }

    /// The decision not to give the webview an `autostart:*` permission is a security decision
    /// (docs/architecture/desktop.md § Webview hardening): this fails with a clear message if one
    /// is added. `acl.rs` checks the whole list; this names the reason.
    #[test]
    fn the_webview_has_no_autostart_permission() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities/main.json");
        let text = std::fs::read_to_string(path).expect("read capabilities/main.json");
        let capability: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        let permissions = capability["permissions"].as_array().expect("array");
        for permission in permissions {
            let permission = permission.as_str().expect("plain permission identifier");
            assert!(
                !permission.starts_with("autostart:"),
                "the webview must not get `{permission}`: only Rust drives autostart"
            );
        }
    }
}
