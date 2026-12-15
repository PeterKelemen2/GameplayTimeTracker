//! What the tracker sees of the running processes (desktop.md § Process source).

use std::sync::{Arc, Mutex, PoisonError};

/// One running process, as the tracker sees it in a snapshot.
///
/// Strings are `Arc<str>` because the production source caches them per process and hands out
/// the same strings on every poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    /// Start time as the OS reports it (seconds since the Unix epoch through `sysinfo`). With
    /// `pid`, it identifies a process, because the OS reuses PIDs.
    pub start_time: u64,
    /// Full path of the executable image. `None` when the OS does not let us read it (for
    /// example another user's process on Linux, or a protected process on Windows).
    pub exe_path: Option<Arc<str>>,
    /// File name of the executable. On Windows, when the path cannot be read, this is the image
    /// name from the process list. On Linux it is never `/proc/<pid>/comm`, which the kernel
    /// truncates to 15 characters.
    pub exe_name: Option<Arc<str>>,
    /// `argv[0]` as the process reports it. A Proton or Wine game shows its Windows path here
    /// (`Z:\...\Game.exe` or `C:\...\Game.exe`) while its executable is the Wine loader.
    pub argv0: Option<Arc<str>>,
    /// File name of `argv[0]`, split on both `/` and `\`.
    pub argv0_name: Option<Arc<str>>,
    /// The whole command line, arguments joined with single spaces. `Some` only in a snapshot
    /// taken with `need_cmdline`, and only when the OS let us read it.
    pub cmdline: Option<Arc<str>>,
}

impl ProcessInfo {
    /// A process with nothing known but its identity.
    #[must_use]
    pub fn new(pid: u32, start_time: u64) -> Self {
        Self {
            pid,
            start_time,
            exe_path: None,
            exe_name: None,
            argv0: None,
            argv0_name: None,
            cmdline: None,
        }
    }

    /// Sets the executable path, and the file name derived from it.
    #[must_use]
    pub fn with_exe(mut self, path: &str) -> Self {
        self.exe_name = file_name(path).map(Arc::from);
        self.exe_path = Some(Arc::from(path));
        self
    }

    /// Sets `argv[0]`, and the file name derived from it.
    #[must_use]
    pub fn with_argv0(mut self, argv0: &str) -> Self {
        self.argv0_name = file_name(argv0).map(Arc::from);
        self.argv0 = Some(Arc::from(argv0));
        self
    }

    /// Sets the command line.
    #[must_use]
    pub fn with_cmdline(mut self, cmdline: &str) -> Self {
        self.cmdline = Some(Arc::from(cmdline));
        self
    }
}

/// The last component of a path, split on both `/` and `\`, so that Windows paths reported by
/// Wine or Proton on Linux also work. `None` for an empty name (such as a trailing separator).
#[must_use]
pub fn file_name(path: &str) -> Option<&str> {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
}

/// Why a snapshot failed. The tracker skips that poll: a failed snapshot never ends a session.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SourceError {
    /// The OS returned no process at all, which cannot be true (this process runs).
    #[error("the process list is empty")]
    Empty,
    #[error("cannot list processes: {0}")]
    Os(String),
}

/// Lists the running processes.
pub trait ProcessSource: Send + 'static {
    /// Takes a snapshot of the running processes.
    ///
    /// `need_cmdline` is true while at least one `cmdline_contains` matcher exists. Without it, an
    /// implementation should not read command lines (expensive on Windows) and leaves
    /// [`ProcessInfo::cmdline`] `None`.
    fn snapshot(&mut self, need_cmdline: bool) -> Result<Vec<ProcessInfo>, SourceError>;
}

/// A scripted process source for tests. Clones share state: the test keeps one clone and changes
/// the process list while the tracker polls another.
#[derive(Debug, Clone, Default)]
pub struct FakeSource {
    state: Arc<Mutex<FakeSourceState>>,
}

#[derive(Debug, Default)]
struct FakeSourceState {
    processes: Vec<ProcessInfo>,
    cmdline_requests: Vec<bool>,
    failures_left: usize,
}

impl FakeSource {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn with_state<R>(&self, f: impl FnOnce(&mut FakeSourceState) -> R) -> R {
        f(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Replaces the whole process list.
    pub fn set(&self, processes: Vec<ProcessInfo>) {
        self.with_state(|s| s.processes = processes);
    }

    /// Adds one process.
    pub fn add(&self, process: ProcessInfo) {
        self.with_state(|s| s.processes.push(process));
    }

    /// Removes every process with this PID.
    pub fn kill(&self, pid: u32) {
        self.with_state(|s| s.processes.retain(|p| p.pid != pid));
    }

    /// Removes every process.
    pub fn clear(&self) {
        self.with_state(|s| s.processes.clear());
    }

    /// Makes the next `n` snapshots fail.
    pub fn fail_next(&self, n: usize) {
        self.with_state(|s| s.failures_left = n);
    }

    /// The `need_cmdline` argument of every snapshot taken so far, in order.
    #[must_use]
    pub fn cmdline_requests(&self) -> Vec<bool> {
        self.with_state(|s| s.cmdline_requests.clone())
    }

    /// The number of snapshots taken so far (failed ones included).
    #[must_use]
    pub fn snapshots_taken(&self) -> usize {
        self.with_state(|s| s.cmdline_requests.len())
    }
}

impl ProcessSource for FakeSource {
    fn snapshot(&mut self, need_cmdline: bool) -> Result<Vec<ProcessInfo>, SourceError> {
        self.with_state(|s| {
            s.cmdline_requests.push(need_cmdline);
            if s.failures_left > 0 {
                s.failures_left -= 1;
                return Err(SourceError::Os("scripted failure".into()));
            }
            Ok(s.processes
                .iter()
                .cloned()
                .map(|mut p| {
                    if !need_cmdline {
                        p.cmdline = None;
                    }
                    p
                })
                .collect())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_name_splits_on_both_separators() {
        assert_eq!(file_name("/usr/bin/game"), Some("game"));
        assert_eq!(file_name(r"C:\Games\Foo\Game.exe"), Some("Game.exe"));
        assert_eq!(
            file_name(r"Z:\home\me\.steam\steamapps\common\Foo\Game.exe"),
            Some("Game.exe")
        );
        assert_eq!(file_name("C:/mixed\\sep/Game.exe"), Some("Game.exe"));
        assert_eq!(file_name("Game.exe"), Some("Game.exe"));
        assert_eq!(file_name("/usr/bin/"), None);
        assert_eq!(file_name(""), None);
    }

    #[test]
    fn fake_source_hides_cmdline_unless_asked_and_records_requests() {
        let fake = FakeSource::new();
        fake.add(ProcessInfo::new(1, 10).with_cmdline("java -jar game.jar"));
        let mut src = fake.clone();
        let without = src.snapshot(false).unwrap_or_default();
        let with = src.snapshot(true).unwrap_or_default();
        assert_eq!(without[0].cmdline, None);
        assert_eq!(with[0].cmdline.as_deref(), Some("java -jar game.jar"));
        assert_eq!(fake.cmdline_requests(), vec![false, true]);

        fake.fail_next(1);
        assert!(src.snapshot(false).is_err());
        assert!(src.snapshot(false).is_ok());
    }
}
