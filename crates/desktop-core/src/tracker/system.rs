//! The production process source, on `sysinfo`.

use std::sync::Arc;

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use super::cache::{CacheStats, CachedSource, ListedProcess, ProcessDetails, ProcessTable};
use super::source::{Needs, ProcessInfo, ProcessSource, SourceError};

/// The OS process table through `sysinfo`.
///
/// It leaves out this process: the app never tracks itself, whatever a matcher says (a
/// `cmdline_contains` matcher with a word of its own command line, say).
pub struct SysinfoTable {
    sys: System,
    exec_check: bool,
    pids: Vec<Pid>,
    own_pid: u32,
}

impl std::fmt::Debug for SysinfoTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SysinfoTable")
            .field("processes", &self.sys.processes().len())
            .field("exec_check", &self.exec_check)
            .finish()
    }
}

impl SysinfoTable {
    /// `exec_check` (Linux only; ignored elsewhere): on every poll, stamp each process with its
    /// `/proc/<pid>/exe` link and `/proc/<pid>/comm`, so that a process that replaced its image
    /// (`execve` keeps the PID and start time) is read again. Without it, a launcher script that
    /// `exec`s the game would stay cached as `bash` forever if a poll caught it before the `exec`.
    pub fn new(exec_check: bool) -> Result<Self, SourceError> {
        let sys = System::new().map_err(|e| SourceError::Os(e.to_string()))?;
        Ok(Self {
            sys,
            exec_check,
            pids: Vec::new(),
            own_pid: std::process::id(),
        })
    }
}

/// Only the list: PIDs, names and start times. No CPU, memory, paths, command lines or threads
/// (`nothing()` still lists threads as processes on Linux, hence `without_tasks`).
fn list_kind() -> ProcessRefreshKind {
    ProcessRefreshKind::nothing().without_tasks()
}

impl ProcessTable for SysinfoTable {
    fn list(&mut self, out: &mut Vec<ListedProcess>) -> Result<(), SourceError> {
        out.clear();
        self.sys
            .refresh_processes_specifics(ProcessesToUpdate::All, true, list_kind());
        for (pid, p) in self.sys.processes() {
            if p.thread_kind().is_some() {
                // A kernel thread or a userland task: never a game.
                continue;
            }
            let pid = pid.as_u32();
            if pid == self.own_pid {
                continue;
            }
            let name = listed_name(p);
            let stamp = if self.exec_check {
                exec_stamp(pid)
            } else {
                name_stamp(name.as_deref())
            };
            out.push(ListedProcess {
                pid,
                start_time: p.start_time(),
                name,
                stamp,
            });
        }
        Ok(())
    }

    fn details(&mut self, pids: &[u32], exe: bool, cmd: bool, out: &mut Vec<ProcessDetails>) {
        let update = |on| {
            if on {
                UpdateKind::Always
            } else {
                UpdateKind::Never
            }
        };
        self.pids.clear();
        self.pids.extend(pids.iter().map(|pid| Pid::from_u32(*pid)));
        // A targeted refresh of just these PIDs. `Always`, not `OnlyIfNotSet`: the cache decides
        // what needs reading, and `OnlyIfNotSet` in a bulk refresh would retry unreadable
        // processes on every poll.
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&self.pids),
            false,
            list_kind().with_exe(update(exe)).with_cmd(update(cmd)),
        );
        for pid in &self.pids {
            let Some(p) = self.sys.process(*pid) else {
                continue;
            };
            out.push(ProcessDetails {
                pid: pid.as_u32(),
                start_time: p.start_time(),
                exe_path: if exe {
                    p.exe().map(|path| path.to_string_lossy().into_owned())
                } else {
                    None
                },
                cmd: cmd.then(|| {
                    p.cmd()
                        .iter()
                        .map(|arg| arg.to_string_lossy().into_owned())
                        .collect()
                }),
            });
        }
    }

    #[cfg(target_os = "linux")]
    fn wine_drive(&mut self, pid: u32, drive: char) -> Option<String> {
        let prefix = wine_prefix(pid)?;
        let link = prefix.join("dosdevices").join(format!("{drive}:"));
        // Resolved fully, as /proc/<pid>/exe is, so that the path compares with the folder that
        // the core stores for a game (also resolved on Linux).
        std::fs::canonicalize(link)
            .ok()?
            .into_os_string()
            .into_string()
            .ok()
    }
}

/// The most of `/proc/<pid>/environ` that is read. A Proton game's environment is a few KiB.
#[cfg(target_os = "linux")]
const MAX_ENVIRON_BYTES: u64 = 1 << 20;

/// The Wine prefix of a process (ADR 0015): `WINEPREFIX`, else `STEAM_COMPAT_DATA_PATH` + `/pfx`,
/// else Wine's default `~/.wine`. `None` if the environment cannot be read (another user's
/// process). Only these two variables are looked at; the environment is never stored or logged.
#[cfg(target_os = "linux")]
fn wine_prefix(pid: u32) -> Option<std::path::PathBuf> {
    use std::io::Read;
    use std::os::unix::ffi::OsStrExt;

    let mut environ = Vec::new();
    std::fs::File::open(format!("/proc/{pid}/environ"))
        .ok()?
        .take(MAX_ENVIRON_BYTES)
        .read_to_end(&mut environ)
        .ok()?;
    let mut steam = None;
    for var in environ.split(|b| *b == 0) {
        if let Some(value) = var.strip_prefix(b"WINEPREFIX=").filter(|v| !v.is_empty()) {
            return Some(std::ffi::OsStr::from_bytes(value).into());
        }
        if let Some(value) = var
            .strip_prefix(b"STEAM_COMPAT_DATA_PATH=")
            .filter(|v| !v.is_empty())
        {
            steam = Some(std::path::Path::new(std::ffi::OsStr::from_bytes(value)).join("pfx"));
        }
    }
    steam.or_else(|| std::env::home_dir().map(|home| home.join(".wine")))
}

/// On Windows the listed name is the image file name from the process snapshot, full length.
#[cfg(windows)]
fn listed_name(p: &sysinfo::Process) -> Option<Arc<str>> {
    let name = p.name().to_string_lossy();
    (!name.is_empty()).then(|| Arc::from(name.as_ref()))
}

/// Elsewhere it is `comm` (truncated to 15 characters on Linux): never used for matching.
#[cfg(not(windows))]
fn listed_name(_p: &sysinfo::Process) -> Option<Arc<str>> {
    None
}

/// A hash of `/proc/<pid>/exe` and `/proc/<pid>/comm`. `execve` changes the first (and usually
/// the second); Wine sets the second (`PR_SET_NAME`) when it renames its process to the game.
#[cfg(target_os = "linux")]
fn exec_stamp(pid: u32) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};

    let mut h = DefaultHasher::new();
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .hash(&mut h);
    std::fs::read(format!("/proc/{pid}/comm")).ok().hash(&mut h);
    // Never 0, so a stamp is never equal to "no check".
    h.finish() | 1
}

#[cfg(not(target_os = "linux"))]
fn exec_stamp(_pid: u32) -> u64 {
    0
}

/// A hash of the listed image name (Windows), or 0 where the list has none. The process list
/// carries the name for free, so a PID reused with the same start time (the time has a resolution
/// of one second) but another image is read again.
fn name_stamp(name: Option<&str>) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};

    let Some(name) = name else {
        return 0;
    };
    let mut h = DefaultHasher::new();
    name.hash(&mut h);
    // Never 0, so a stamp is never equal to "no check".
    h.finish() | 1
}

/// The production [`ProcessSource`]: `sysinfo` with the per-process cache.
#[derive(Debug)]
pub struct SysinfoSource {
    inner: CachedSource<SysinfoTable>,
}

impl SysinfoSource {
    /// The source with the platform defaults: on Linux, `argv[0]` is read for every process and
    /// the exec check is on; on Windows, command lines are read only while needed.
    pub fn new() -> Result<Self, SourceError> {
        Self::with_options(cfg!(target_os = "linux"))
    }

    /// `exec_check`: see [`SysinfoTable::new`]. For measurements; use [`SysinfoSource::new`].
    pub fn with_options(exec_check: bool) -> Result<Self, SourceError> {
        Ok(Self {
            inner: CachedSource::new(SysinfoTable::new(exec_check)?, !cfg!(windows)),
        })
    }

    #[must_use]
    pub fn stats(&self) -> CacheStats {
        self.inner.stats()
    }
}

impl ProcessSource for SysinfoSource {
    fn snapshot(&mut self, needs: Needs) -> Result<Vec<ProcessInfo>, SourceError> {
        self.inner.snapshot(needs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A child process that runs until it is killed: a copy of this test binary that waits on its
    /// stdin, which nobody writes.
    fn spawn_child() -> std::process::Child {
        let exe = std::env::current_exe().expect("current_exe");
        std::process::Command::new(exe)
            .args([
                "--exact",
                "tracker::system::tests::wait_for_stdin",
                "--ignored",
            ])
            .env(CHILD_ENV, "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn the child")
    }

    /// Set in the child, so that a plain `cargo test -- --ignored` does not wait on the terminal.
    const CHILD_ENV: &str = "GTT_TEST_WAIT_FOR_STDIN";

    /// The child of [`spawn_child`]: blocks until its stdin closes.
    #[test]
    #[ignore = "run by spawn_child only"]
    fn wait_for_stdin() {
        if std::env::var_os(CHILD_ENV).is_none() {
            return;
        }
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
    }

    /// Against the real OS: a child process is in the snapshot, with its executable; this process
    /// is not.
    #[test]
    fn the_real_source_sees_other_processes_but_not_this_one() {
        let mut src = match SysinfoSource::new() {
            Ok(src) => src,
            Err(e) => panic!("cannot create the source: {e}"),
        };
        let mut child = spawn_child();
        let me = std::process::id();
        let exe = std::env::current_exe().ok();
        for need_cmdline in [false, true, false] {
            let needs = Needs {
                cmdline: need_cmdline,
                paths: need_cmdline,
            };
            let snapshot = src.snapshot(needs).unwrap_or_default();
            assert!(
                snapshot.iter().all(|p| p.pid != me),
                "this process is in the snapshot"
            );
            let Some(p) = snapshot.iter().find(|p| p.pid == child.id()) else {
                panic!("the child process is not in the snapshot");
            };
            if let Some(exe) = &exe {
                let name = exe.file_name().map(|n| n.to_string_lossy().into_owned());
                assert_eq!(p.exe_name.as_deref(), name.as_deref());
            }
            assert_eq!(p.cmdline.is_some(), need_cmdline);
            if cfg!(target_os = "linux") {
                assert!(p.argv0_name.is_some());
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        let stats = src.stats();
        assert!(stats.cached > 0);
        // Everything was read during the first snapshot; later ones read only new processes.
        assert!(stats.exe_reads < 3 * stats.cached as u64);
    }

    /// Against the real OS: the prefix comes from `WINEPREFIX`, then `STEAM_COMPAT_DATA_PATH`, and
    /// a drive resolves through the prefix's `dosdevices`.
    #[cfg(target_os = "linux")]
    #[test]
    fn wine_drives_resolve_through_the_prefix_of_the_process() {
        let dir = tempfile::tempdir().expect("tempdir");
        let prefix = dir.path().join("prefix");
        std::fs::create_dir_all(prefix.join("drive_c/Games")).expect("drive_c");
        std::fs::create_dir_all(prefix.join("dosdevices")).expect("dosdevices");
        std::os::unix::fs::symlink("../drive_c", prefix.join("dosdevices/c:")).expect("c:");
        let steam = dir.path().join("steam");
        std::fs::create_dir_all(steam.join("pfx/dosdevices")).expect("steam pfx");
        std::os::unix::fs::symlink("/", steam.join("pfx/dosdevices/z:")).expect("z:");

        let spawn = |var: &str, value: &std::path::Path| {
            let exe = std::env::current_exe().expect("current_exe");
            std::process::Command::new(exe)
                .args([
                    "--exact",
                    "tracker::system::tests::wait_for_stdin",
                    "--ignored",
                ])
                .env(CHILD_ENV, "1")
                .env_remove("WINEPREFIX")
                .env_remove("STEAM_COMPAT_DATA_PATH")
                .env(var, value)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("spawn the child")
        };
        let mut table = SysinfoTable::new(true).expect("table");
        // Until the child has exec'd, /proc shows the parent's environment (no Wine variables).
        let wait_for_exec = |child: &std::process::Child| {
            let me = std::env::current_exe().expect("current_exe");
            for _ in 0..200 {
                let exe = std::fs::read_link(format!("/proc/{}/exe", child.id())).ok();
                let environ =
                    std::fs::read(format!("/proc/{}/environ", child.id())).unwrap_or_default();
                if exe.as_deref() == Some(me.as_path())
                    && environ
                        .windows(CHILD_ENV.len())
                        .any(|w| w == CHILD_ENV.as_bytes())
                {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("the child did not start");
        };

        let mut child = spawn("WINEPREFIX", &prefix);
        wait_for_exec(&child);
        let drive_c = std::fs::canonicalize(prefix.join("drive_c")).expect("canonical");
        assert_eq!(
            table.wine_drive(child.id(), 'c'),
            drive_c.to_str().map(str::to_owned)
        );
        assert_eq!(table.wine_drive(child.id(), 'q'), None, "no such drive");
        let _ = child.kill();
        let _ = child.wait();

        let mut child = spawn("STEAM_COMPAT_DATA_PATH", &steam);
        wait_for_exec(&child);
        assert_eq!(table.wine_drive(child.id(), 'z').as_deref(), Some("/"));
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn the_name_stamp_changes_with_the_image_name() {
        assert_eq!(name_stamp(None), 0);
        let game = name_stamp(Some("game.exe"));
        assert_ne!(game, 0);
        assert_eq!(game, name_stamp(Some("game.exe")));
        assert_ne!(game, name_stamp(Some("other.exe")));
    }
}
