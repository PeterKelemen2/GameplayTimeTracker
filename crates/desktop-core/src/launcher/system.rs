//! Starting a program and opening a URI through the OS, never through a shell
//! (desktop.md § Launcher, [ADR 0018]).
//!
//! The calls block: the launcher runs them on a blocking thread. They sit behind the [`System`]
//! trait so that the launcher's tests can record what would start instead of starting it.
//!
//! **Detached.** Closing GTT must not end the game:
//!
//! - Linux: the child starts in a new session (`setsid`), so neither a signal to GTT's process
//!   group nor the hang-up of a terminal that started GTT reaches it. Its standard input and
//!   output go to `/dev/null`. Every inherited descriptor above 2 is marked close-on-exec before
//!   the `exec` (the standard library already opens its own that way; this also covers those of
//!   libraries). A thread waits for the child, so it never stays a zombie while GTT runs; if GTT
//!   exits first, init adopts it.
//! - Windows: the child gets a new process group (Ctrl+C to GTT's console does not reach it), the
//!   default error mode, and breaks away from GTT's job object when the job allows it, so a job
//!   that kills its processes on close does not take the game along. Standard handles are null,
//!   and the standard library lets the child inherit no other handle. A GUI program gets no
//!   console; a console program gets its own, as when started from Explorer.
//!
//! **URIs.** Linux runs `xdg-open` with the URI as its only argument. Windows calls
//! `ShellExecuteW` with the URI as the file, no parameters and the `open` verb.
//!
//! [ADR 0018]: ../../../../docs/decisions/0018-launch-confirmations.md

use std::io;
use std::path::Path;
use std::process::{Child, Command, Stdio};

/// What the launcher asks of the OS. Blocking.
pub(crate) trait System: Send + Sync + std::fmt::Debug {
    /// Starts `program` with `args` in `working_directory`, detached, and returns once it runs.
    fn spawn(&self, program: &Path, args: &[String], working_directory: &Path) -> io::Result<()>;

    /// Hands `uri` to the program that registered its scheme.
    fn open_uri(&self, uri: &str) -> io::Result<()>;
}

/// The real OS.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct OsSystem;

impl System for OsSystem {
    fn spawn(&self, program: &Path, args: &[String], working_directory: &Path) -> io::Result<()> {
        let mut command = Command::new(program);
        command.args(args).current_dir(working_directory);
        let child = spawn_detached(&mut command)?;
        reap(child);
        Ok(())
    }

    fn open_uri(&self, uri: &str) -> io::Result<()> {
        open_uri(uri)
    }
}

/// Starts the command with null standard handles, detached from GTT as the module documentation
/// says.
fn spawn_detached(command: &mut Command) -> io::Result<Child> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    platform::spawn_detached(command)
}

/// Waits for the child on a thread of its own, so that it does not stay a zombie on Linux. On
/// Windows there is nothing to reap, and dropping the handle is enough.
fn reap(mut child: Child) {
    if cfg!(windows) {
        return;
    }
    let pid = child.id();
    let spawned = std::thread::Builder::new()
        .name("launcher-reap".to_owned())
        .spawn(move || match child.wait() {
            Ok(status) => tracing::debug!(pid, %status, "launched process ended"),
            Err(error) => tracing::debug!(pid, %error, "cannot wait for a launched process"),
        });
    if let Err(error) = spawned {
        // The child runs anyway; it stays a zombie until GTT exits.
        tracing::warn!(pid, %error, "cannot start the thread that waits for a launched process");
    }
}

#[cfg(unix)]
fn open_uri(uri: &str) -> io::Result<()> {
    use std::time::{Duration, Instant};

    /// How long to wait for `xdg-open` to report that nothing handles the scheme. It usually
    /// hands the URI over and exits at once; a handler that stays in front is left to run.
    const REPORT_WINDOW: Duration = Duration::from_secs(3);

    let mut command = Command::new("xdg-open");
    command.arg(uri);
    let mut child = spawn_detached(&mut command)?;
    let deadline = Instant::now() + REPORT_WINDOW;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(format!("xdg-open failed: {status}")))
            };
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    reap(child);
    Ok(())
}

#[cfg(windows)]
fn open_uri(uri: &str) -> io::Result<()> {
    platform::shell_execute(uri)
}

#[cfg(unix)]
mod platform {
    use std::io;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command};

    #[allow(unsafe_code)]
    pub(super) fn spawn_detached(command: &mut Command) -> io::Result<Child> {
        // SAFETY: the closure runs in the child between `fork` and `exec`. It calls only
        // `setsid` and `close_range`, which are async-signal-safe, and it does not allocate:
        // `last_os_error` builds an error from the code alone.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                mark_descriptors_cloexec();
                Ok(())
            });
        }
        command.spawn()
    }

    /// Marks every descriptor above 2 close-on-exec (Linux 5.11 and later). Not closed: the
    /// standard library reports a failed `exec` through a descriptor of its own, which is already
    /// close-on-exec. An older kernel refuses the call; the descriptors that the standard library
    /// and SQLite open are close-on-exec anyway.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    fn mark_descriptors_cloexec() {
        // SAFETY: a raw system call with plain integer arguments; it touches no memory.
        unsafe {
            libc::syscall(
                libc::SYS_close_range,
                3_u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            );
        }
    }

    #[cfg(not(target_os = "linux"))]
    const fn mark_descriptors_cloexec() {}
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};

    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_DEFAULT_ERROR_MODE, CREATE_NEW_PROCESS_GROUP,
    };

    /// `ERROR_ACCESS_DENIED`: what `CreateProcessW` returns when the job does not allow a
    /// breakaway.
    const ERROR_ACCESS_DENIED: i32 = 5;

    pub(super) fn spawn_detached(command: &mut Command) -> io::Result<Child> {
        let flags = CREATE_NEW_PROCESS_GROUP | CREATE_DEFAULT_ERROR_MODE;
        command.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB);
        match command.spawn() {
            Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {
                command.creation_flags(flags);
                command.spawn()
            }
            result => result,
        }
    }

    /// Opens the URI with `ShellExecuteW`, on a thread with COM set up as the function asks.
    #[allow(unsafe_code)]
    pub(super) fn shell_execute(uri: &str) -> io::Result<()> {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;

        use windows_sys::Win32::System::Com::{
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
        };
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let wide = |text: &str| -> Vec<u16> {
            OsStr::new(text)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };
        let verb = wide("open");
        let file = wide(uri);
        // SAFETY: plain FFI calls. The strings are NUL-terminated UTF-16 buffers that live until
        // the calls return (the URI has no NUL inside: the config checks refuse control
        // characters). COM is uninitialised only if this call initialised it.
        let (result, initialised) = unsafe {
            let hr = CoInitializeEx(
                std::ptr::null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            );
            let result = ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            );
            (result as isize, hr >= 0)
        };
        if initialised {
            // SAFETY: balances the successful `CoInitializeEx` above, on the same thread.
            unsafe { CoUninitialize() };
        }
        // A value above 32 means success; anything else is an `SE_ERR_*` code.
        if result > 32 {
            Ok(())
        } else {
            Err(io::Error::other(format!("ShellExecuteW failed: {result}")))
        }
    }
}
