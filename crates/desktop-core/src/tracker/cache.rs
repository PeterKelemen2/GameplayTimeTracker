//! The per-process cache behind the production [`ProcessSource`].
//!
//! Listing processes is cheap. Reading a process's executable path and command line is not: on
//! Windows each read opens the process, and the command line needs a read of its memory. So:
//!
//! - every poll lists processes only (PID, start time and, where it helps, a cheap identity stamp);
//! - the executable path and the command line are read once per process, cached by
//!   `(pid, start_time)` (the OS reuses PIDs), and the outcome is cached even when the read
//!   failed, so an unreadable process is not retried on every poll;
//! - the read happens only for processes new to the cache, by PID, never as a bulk refresh;
//! - the command line is read only while it is needed (see [`CachedSource::new`]), and when it
//!   becomes needed it is read once for the processes already cached;
//! - processes that are gone leave the cache.
//!
//! The OS access itself is behind [`ProcessTable`], so these rules are unit-tested with a fake.

use std::collections::HashMap;
use std::sync::Arc;

use super::source::{ProcessInfo, ProcessSource, SourceError, file_name};

/// One process as the OS lists it on every poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedProcess {
    pub pid: u32,
    pub start_time: u64,
    /// The full executable file name, if the process list carries a trustworthy one (Windows).
    /// Used only when the executable path cannot be read. `None` on Linux, where the listed name
    /// is the truncated `comm`.
    pub name: Option<Arc<str>>,
    /// Changes when the process may now run a different image although its PID and start time
    /// stayed the same (Linux `execve`, or Wine renaming its process; on Windows a PID reused within
    /// the same second of start time, so the listed image name differs). A change makes the cache
    /// read the process again. 0 means no check.
    pub stamp: u64,
}

/// What the OS told us about one process, by PID.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProcessDetails {
    pub pid: u32,
    /// The start time of the process that answered, to catch a PID reused between the list and
    /// the read.
    pub start_time: u64,
    /// `None`: not read, or unreadable.
    pub exe_path: Option<String>,
    /// `None`: not requested. `Some(empty)`: requested but unreadable or empty.
    pub cmd: Option<Vec<String>>,
}

/// Low-level access to the OS process table.
pub trait ProcessTable: Send + 'static {
    /// Refreshes the process list (no paths, no command lines) into `out`, which is cleared first.
    fn list(&mut self, out: &mut Vec<ListedProcess>) -> Result<(), SourceError>;

    /// Reads, for each PID, the executable path (if `exe`) and the command line (if `cmd`), and
    /// appends one entry per process that still exists to `out`.
    fn details(&mut self, pids: &[u32], exe: bool, cmd: bool, out: &mut Vec<ProcessDetails>);
}

#[derive(Debug)]
struct Entry {
    stamp: u64,
    generation: u64,
    exe_path: Option<Arc<str>>,
    exe_name: Option<Arc<str>>,
    argv0: Option<Arc<str>>,
    argv0_name: Option<Arc<str>>,
    /// `None`: never read. `Some(None)`: read, but unreadable or empty.
    cmdline: Option<Option<Arc<str>>>,
}

impl Entry {
    fn set_cmd(&mut self, args: &[String]) {
        let joined = args.join(" ");
        self.cmdline = Some((!joined.is_empty()).then(|| Arc::from(joined)));
        if let Some(argv0) = args.first().filter(|a| !a.is_empty()) {
            self.argv0_name = file_name(argv0).map(Arc::from);
            self.argv0 = Some(Arc::from(argv0.as_str()));
        }
    }
}

/// Counters for tests and the benchmark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CacheStats {
    /// Processes in the cache after the last snapshot.
    pub cached: usize,
    /// Processes whose executable path was read, in total.
    pub exe_reads: u64,
    /// Processes whose command line was read, in total.
    pub cmd_reads: u64,
}

/// A [`ProcessSource`] that caches per-process details over a [`ProcessTable`].
#[derive(Debug)]
pub struct CachedSource<T> {
    table: T,
    cmd_for_argv0: bool,
    cache: HashMap<(u32, u64), Entry>,
    generation: u64,
    listed: Vec<ListedProcess>,
    details: Vec<ProcessDetails>,
    stats: CacheStats,
}

impl<T: ProcessTable> CachedSource<T> {
    /// `cmd_for_argv0`: read the command line of every new process even while no
    /// `cmdline_contains` matcher needs it, because `argv[0]` comes from it. True on Linux, where
    /// it is a cheap file read and Proton/Wine games are recognised by their `argv[0]`. False on
    /// Windows, where it means reading another process's memory and the image path is reliable.
    #[must_use]
    pub fn new(table: T, cmd_for_argv0: bool) -> Self {
        Self {
            table,
            cmd_for_argv0,
            cache: HashMap::new(),
            generation: 0,
            listed: Vec::new(),
            details: Vec::new(),
            stats: CacheStats::default(),
        }
    }

    #[must_use]
    pub fn stats(&self) -> CacheStats {
        self.stats
    }

    #[must_use]
    pub fn table(&self) -> &T {
        &self.table
    }

    fn snapshot_inner(&mut self, need_cmdline: bool) -> Result<Vec<ProcessInfo>, SourceError> {
        self.table.list(&mut self.listed)?;
        if self.listed.is_empty() {
            return Err(SourceError::Empty);
        }
        self.generation += 1;
        let generation = self.generation;
        let want_cmd = need_cmdline || self.cmd_for_argv0;

        let mut new_pids = Vec::new();
        let mut cmd_pids = Vec::new();
        for p in &self.listed {
            match self.cache.get_mut(&(p.pid, p.start_time)) {
                Some(entry) if entry.stamp == p.stamp => {
                    entry.generation = generation;
                    if want_cmd && entry.cmdline.is_none() {
                        cmd_pids.push(p.pid);
                    }
                }
                // New process, or the same PID and start time now running something else.
                _ => new_pids.push(p.pid),
            }
        }

        if !new_pids.is_empty() {
            self.details.clear();
            self.table
                .details(&new_pids, true, want_cmd, &mut self.details);
            self.stats.exe_reads += new_pids.len() as u64;
            if want_cmd {
                self.stats.cmd_reads += new_pids.len() as u64;
            }
            let listed: HashMap<u32, &ListedProcess> =
                self.listed.iter().map(|p| (p.pid, p)).collect();
            for d in self.details.drain(..) {
                let Some(p) = listed.get(&d.pid) else {
                    continue;
                };
                if d.start_time != p.start_time {
                    // The PID was reused between the list and the read. Skip it; the next poll
                    // lists the new process and reads it then.
                    continue;
                }
                let exe_path = d.exe_path.filter(|path| !path.is_empty());
                let exe_name = exe_path
                    .as_deref()
                    .and_then(file_name)
                    .map(Arc::from)
                    .or_else(|| p.name.clone());
                let mut entry = Entry {
                    stamp: p.stamp,
                    generation,
                    exe_path: exe_path.map(Arc::from),
                    exe_name,
                    argv0: None,
                    argv0_name: None,
                    cmdline: None,
                };
                if let Some(cmd) = d.cmd {
                    entry.set_cmd(&cmd);
                }
                self.cache.insert((p.pid, p.start_time), entry);
            }
        }

        if !cmd_pids.is_empty() {
            self.details.clear();
            self.table
                .details(&cmd_pids, false, true, &mut self.details);
            self.stats.cmd_reads += cmd_pids.len() as u64;
            for d in self.details.drain(..) {
                if let Some(entry) = self.cache.get_mut(&(d.pid, d.start_time)) {
                    entry.set_cmd(d.cmd.as_deref().unwrap_or_default());
                }
            }
        }

        self.cache.retain(|_, e| e.generation == generation);
        self.stats.cached = self.cache.len();

        let mut out = Vec::with_capacity(self.listed.len());
        for p in &self.listed {
            let Some(e) = self.cache.get(&(p.pid, p.start_time)) else {
                // Listed but gone before its details could be read.
                continue;
            };
            out.push(ProcessInfo {
                pid: p.pid,
                start_time: p.start_time,
                exe_path: e.exe_path.clone(),
                exe_name: e.exe_name.clone(),
                argv0: e.argv0.clone(),
                argv0_name: e.argv0_name.clone(),
                cmdline: if need_cmdline {
                    e.cmdline.clone().flatten()
                } else {
                    None
                },
            });
        }
        Ok(out)
    }
}

impl<T: ProcessTable> ProcessSource for CachedSource<T> {
    fn snapshot(&mut self, need_cmdline: bool) -> Result<Vec<ProcessInfo>, SourceError> {
        self.snapshot_inner(need_cmdline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone)]
    struct FakeProc {
        pid: u32,
        start_time: u64,
        stamp: u64,
        name: Option<&'static str>,
        exe: Option<&'static str>,
        cmd: Vec<&'static str>,
    }

    fn proc(
        pid: u32,
        start_time: u64,
        exe: Option<&'static str>,
        cmd: &[&'static str],
    ) -> FakeProc {
        FakeProc {
            pid,
            start_time,
            stamp: 0,
            name: None,
            exe,
            cmd: cmd.to_vec(),
        }
    }

    /// Records every read, by PID.
    #[derive(Debug, Default)]
    struct FakeTable {
        procs: Vec<FakeProc>,
        exe_reads: Vec<u32>,
        cmd_reads: Vec<u32>,
    }

    impl ProcessTable for FakeTable {
        fn list(&mut self, out: &mut Vec<ListedProcess>) -> Result<(), SourceError> {
            out.clear();
            out.extend(self.procs.iter().map(|p| ListedProcess {
                pid: p.pid,
                start_time: p.start_time,
                name: p.name.map(Arc::from),
                stamp: p.stamp,
            }));
            Ok(())
        }

        fn details(&mut self, pids: &[u32], exe: bool, cmd: bool, out: &mut Vec<ProcessDetails>) {
            for pid in pids {
                let Some(p) = self.procs.iter().find(|p| p.pid == *pid) else {
                    continue;
                };
                if exe {
                    self.exe_reads.push(*pid);
                }
                if cmd {
                    self.cmd_reads.push(*pid);
                }
                out.push(ProcessDetails {
                    pid: p.pid,
                    start_time: p.start_time,
                    exe_path: if exe { p.exe.map(String::from) } else { None },
                    cmd: cmd.then(|| p.cmd.iter().map(|s| (*s).to_owned()).collect()),
                });
            }
        }
    }

    fn source(procs: Vec<FakeProc>, cmd_for_argv0: bool) -> CachedSource<FakeTable> {
        CachedSource::new(
            FakeTable {
                procs,
                ..FakeTable::default()
            },
            cmd_for_argv0,
        )
    }

    fn snap(src: &mut CachedSource<FakeTable>, need_cmdline: bool) -> Vec<ProcessInfo> {
        src.snapshot(need_cmdline).unwrap_or_default()
    }

    #[test]
    fn exe_is_read_once_per_process_and_unreadable_is_cached() {
        let mut src = source(
            vec![
                proc(1, 100, Some("/usr/bin/game"), &[]),
                // Another user's process: the path cannot be read.
                proc(2, 100, None, &[]),
            ],
            false,
        );
        for _ in 0..5 {
            snap(&mut src, false);
        }
        assert_eq!(src.table().exe_reads, vec![1, 2]);
        assert!(src.table().cmd_reads.is_empty());
        let out = snap(&mut src, false);
        assert_eq!(out[0].exe_name.as_deref(), Some("game"));
        assert_eq!(out[1].exe_path, None);
        assert_eq!(out[1].exe_name, None);
    }

    #[test]
    fn pid_reuse_with_a_new_start_time_is_a_new_process() {
        let mut src = source(vec![proc(7, 100, Some("/usr/bin/old"), &[])], false);
        snap(&mut src, false);
        src.table.procs = vec![proc(7, 105, Some("/usr/bin/new"), &[])];
        let out = snap(&mut src, false);
        assert_eq!(out[0].exe_name.as_deref(), Some("new"));
        assert_eq!(src.table().exe_reads, vec![7, 7]);
        assert_eq!(src.stats().cached, 1);
    }

    #[test]
    fn dead_processes_leave_the_cache() {
        let mut src = source(
            vec![proc(1, 1, Some("/a"), &[]), proc(2, 1, Some("/b"), &[])],
            false,
        );
        snap(&mut src, false);
        assert_eq!(src.stats().cached, 2);
        src.table.procs.retain(|p| p.pid == 1);
        let out = snap(&mut src, false);
        assert_eq!(out.len(), 1);
        assert_eq!(src.stats().cached, 1);
    }

    #[test]
    fn cmdline_is_read_only_while_needed_and_once_for_existing_processes() {
        let mut src = source(
            vec![
                proc(1, 1, Some("/usr/bin/java"), &["java", "-jar", "game.jar"]),
                proc(2, 1, Some("/usr/bin/bash"), &["bash"]),
            ],
            false,
        );
        snap(&mut src, false);
        snap(&mut src, false);
        assert!(src.table().cmd_reads.is_empty());

        // A cmdline_contains matcher appears: read once for the cached processes.
        let out = snap(&mut src, true);
        assert_eq!(out[0].cmdline.as_deref(), Some("java -jar game.jar"));
        assert_eq!(out[0].argv0_name.as_deref(), Some("java"));
        assert_eq!(src.table().cmd_reads, vec![1, 2]);
        snap(&mut src, true);
        snap(&mut src, true);
        assert_eq!(src.table().cmd_reads, vec![1, 2]);
        // No exe re-read for that.
        assert_eq!(src.table().exe_reads, vec![1, 2]);

        // A new process while it is needed: exe and cmdline in one read.
        src.table
            .procs
            .push(proc(3, 1, Some("/usr/bin/x"), &["x", "--flag"]));
        let out = snap(&mut src, true);
        assert_eq!(out[2].cmdline.as_deref(), Some("x --flag"));
        assert_eq!(src.table().cmd_reads, vec![1, 2, 3]);

        // No longer needed: not exposed, not read for new processes.
        src.table.procs.push(proc(4, 1, Some("/usr/bin/y"), &["y"]));
        let out = snap(&mut src, false);
        assert!(out.iter().all(|p| p.cmdline.is_none()));
        assert_eq!(src.table().cmd_reads, vec![1, 2, 3]);
    }

    #[test]
    fn unreadable_cmdline_is_cached_too() {
        let mut src = source(vec![proc(1, 1, Some("/x"), &[])], false);
        snap(&mut src, true);
        snap(&mut src, true);
        assert_eq!(src.table().cmd_reads, vec![1]);
    }

    #[test]
    fn argv0_is_read_for_every_new_process_when_configured() {
        // Linux mode: a Proton game, whose exe is the Wine loader.
        let mut src = source(
            vec![proc(
                1,
                1,
                Some("/home/me/.steam/proton/files/bin/wine64-preloader"),
                &[r"Z:\home\me\Games\Foo\Game.exe", "-dx11"],
            )],
            true,
        );
        let out = snap(&mut src, false);
        assert_eq!(out[0].exe_name.as_deref(), Some("wine64-preloader"));
        assert_eq!(out[0].argv0_name.as_deref(), Some("Game.exe"));
        assert_eq!(out[0].cmdline, None, "not exposed unless asked");
        assert_eq!(src.table().cmd_reads, vec![1]);
        // Asking for the command line later does not read it again.
        let out = snap(&mut src, true);
        assert_eq!(
            out[0].cmdline.as_deref(),
            Some(r"Z:\home\me\Games\Foo\Game.exe -dx11")
        );
        assert_eq!(src.table().cmd_reads, vec![1]);
    }

    #[test]
    fn a_changed_stamp_reads_the_process_again() {
        // A wrapper script that `exec`s the game: same PID and start time, new image.
        let mut p = proc(1, 1, Some("/usr/bin/bash"), &["/opt/foo/start.sh"]);
        p.stamp = 11;
        let mut src = source(vec![p], true);
        let out = snap(&mut src, false);
        assert_eq!(out[0].exe_name.as_deref(), Some("bash"));

        let mut p = proc(1, 1, Some("/opt/foo/bin/foo"), &["./bin/foo"]);
        p.stamp = 22;
        src.table.procs = vec![p];
        let out = snap(&mut src, false);
        assert_eq!(out[0].exe_name.as_deref(), Some("foo"));
        assert_eq!(out[0].argv0_name.as_deref(), Some("foo"));
        assert_eq!(src.table().exe_reads, vec![1, 1]);
    }

    #[test]
    fn listed_name_is_the_fallback_when_the_path_is_unreadable() {
        // Windows: a protected process whose image path cannot be read.
        let mut p = proc(1, 1, None, &[]);
        p.name = Some("AntiCheatGame.exe");
        let mut src = source(vec![p], false);
        let out = snap(&mut src, false);
        assert_eq!(out[0].exe_path, None);
        assert_eq!(out[0].exe_name.as_deref(), Some("AntiCheatGame.exe"));
    }

    #[test]
    fn an_empty_list_is_an_error() {
        let mut src = source(vec![], false);
        assert_eq!(src.snapshot(false), Err(SourceError::Empty));
    }
}
