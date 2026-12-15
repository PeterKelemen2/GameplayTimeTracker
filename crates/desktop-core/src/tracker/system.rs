//! The production process source, on `sysinfo`.

use std::sync::Arc;

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use super::cache::{CacheStats, CachedSource, ListedProcess, ProcessDetails, ProcessTable};
use super::source::{ProcessInfo, ProcessSource, SourceError};

/// The OS process table through `sysinfo`.
pub struct SysinfoTable {
    sys: System,
    exec_check: bool,
    pids: Vec<Pid>,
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
            out.push(ListedProcess {
                pid: pid.as_u32(),
                start_time: p.start_time(),
                name: listed_name(p),
                stamp: if self.exec_check {
                    exec_stamp(pid.as_u32())
                } else {
                    0
                },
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

    /// Against the real OS: this test process must be in the snapshot, with its executable.
    #[test]
    fn the_real_source_sees_this_process() {
        let mut src = match SysinfoSource::new() {
            Ok(src) => src,
            Err(e) => panic!("cannot create the source: {e}"),
        };
        let me = std::process::id();
        let exe = std::env::current_exe().ok();
        for need_cmdline in [false, true, false] {
            let snapshot = src.snapshot(need_cmdline).unwrap_or_default();
            let Some(p) = snapshot.iter().find(|p| p.pid == me) else {
                panic!("this process is not in the snapshot");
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
        let stats = src.stats();
        assert!(stats.cached > 0);
        // Everything was read during the first snapshot; later ones read only new processes.
        assert!(stats.exe_reads < 3 * stats.cached as u64);
    }
}
