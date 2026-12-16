//! The production process source, on `sysinfo`.

use std::sync::Arc;

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use super::cache::{CacheStats, CachedSource, ListedProcess, ProcessDetails, ProcessTable};
use super::source::{ProcessInfo, ProcessSource, SourceError};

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
    fn snapshot(&mut self, need_cmdline: bool) -> Result<Vec<ProcessInfo>, SourceError> {
        self.inner.snapshot(need_cmdline)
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
            let snapshot = src.snapshot(need_cmdline).unwrap_or_default();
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

    #[test]
    fn the_name_stamp_changes_with_the_image_name() {
        assert_eq!(name_stamp(None), 0);
        let game = name_stamp(Some("game.exe"));
        assert_ne!(game, 0);
        assert_eq!(game, name_stamp(Some("game.exe")));
        assert_ne!(game, name_stamp(Some("other.exe")));
    }
}
