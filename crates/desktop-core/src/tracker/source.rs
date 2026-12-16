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
    /// A Linux path of the process taken from `argv[0]` (ADR 0015), Linux only: `argv[0]` itself
    /// when it is an absolute Linux path (older Wine reports the game so), or a Wine drive-letter
    /// path converted through the prefix's `dosdevices` (only in snapshots taken with
    /// [`Needs::paths`]). `None` otherwise, for example for a bare file name.
    pub argv0_path: Option<Arc<str>>,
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
            argv0_path: None,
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

    /// Sets `argv[0]`, the file name derived from it, and [`argv0_path`](Self::argv0_path) when
    /// `argv[0]` is an absolute Linux path.
    #[must_use]
    pub fn with_argv0(mut self, argv0: &str) -> Self {
        self.argv0_name = file_name(argv0).map(Arc::from);
        self.argv0_path = linux_argv0_path(argv0).map(Arc::from);
        self.argv0 = Some(Arc::from(argv0));
        self
    }

    /// Sets [`argv0_path`](Self::argv0_path): in tests, the Linux path that the production source
    /// would find for a Wine drive-letter `argv[0]`.
    #[must_use]
    pub fn with_argv0_path(mut self, path: &str) -> Self {
        self.argv0_path = Some(Arc::from(path));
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

/// `argv[0]` as a Linux path, if it is one: absolute, and not a Wine drive-letter path. On other
/// platforms never.
#[must_use]
pub fn linux_argv0_path(argv0: &str) -> Option<&str> {
    (cfg!(not(windows)) && argv0.starts_with('/')).then_some(argv0)
}

/// The drive letter (lower-case, as in `dosdevices`) and the rest of a Wine drive-letter path:
/// `X:\rest` or `X:/rest`, with or without a `\\?\` or `\??\` prefix. `None` for anything else, such
/// as a Linux path or a bare file name.
#[must_use]
pub fn wine_drive_path(argv0: &str) -> Option<(char, &str)> {
    let path = ["\\\\?\\", "\\??\\", "//?/"]
        .iter()
        .find_map(|prefix| argv0.strip_prefix(prefix))
        .unwrap_or(argv0);
    let bytes = path.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        // The first three bytes are ASCII, so slicing after them is on a character boundary.
        Some((char::from(bytes[0].to_ascii_lowercase()), &path[3..]))
    } else {
        None
    }
}

/// Converts a Wine drive-letter path to a Linux path. `drive_target` gives the Linux folder that
/// the drive letter stands for (the resolved `<prefix>/dosdevices/<letter>:`). The rest of the path
/// is appended with `/` for `\`. `None` if `argv0` is not a drive-letter path or the drive is unknown.
pub fn wine_to_linux(
    argv0: &str,
    drive_target: impl FnOnce(char) -> Option<String>,
) -> Option<String> {
    let (drive, rest) = wine_drive_path(argv0)?;
    let mut path = drive_target(drive)?;
    let rest = rest.replace('\\', "/");
    let rest = rest.trim_start_matches('/');
    if !rest.is_empty() {
        while path.ends_with('/') {
            path.pop();
        }
        path.push('/');
        path.push_str(rest);
    }
    Some(path)
}

/// What a snapshot must include beyond the process list and executable paths. The tracker asks for
/// only what its matchers need, because the extra reads cost time on every new process.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Needs {
    /// Command lines, for `cmdline_contains` matchers.
    pub cmdline: bool,
    /// Linux paths of Wine processes from `argv[0]` ([`ProcessInfo::argv0_path`]), for `exe_path`
    /// and `exe_folder` matchers.
    pub paths: bool,
}

impl Needs {
    /// Nothing beyond the list.
    pub const NONE: Self = Self {
        cmdline: false,
        paths: false,
    };
    /// Everything.
    pub const ALL: Self = Self {
        cmdline: true,
        paths: true,
    };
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
    /// Without [`Needs::cmdline`], an implementation should not read command lines (expensive on
    /// Windows) and leaves [`ProcessInfo::cmdline`] `None`. Without [`Needs::paths`], it should not
    /// look up Wine prefixes and leaves a converted [`ProcessInfo::argv0_path`] `None`.
    fn snapshot(&mut self, needs: Needs) -> Result<Vec<ProcessInfo>, SourceError>;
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
    requests: Vec<Needs>,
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

    /// [`Needs::cmdline`] of every snapshot taken so far, in order.
    #[must_use]
    pub fn cmdline_requests(&self) -> Vec<bool> {
        self.with_state(|s| s.requests.iter().map(|n| n.cmdline).collect())
    }

    /// [`Needs::paths`] of every snapshot taken so far, in order.
    #[must_use]
    pub fn paths_requests(&self) -> Vec<bool> {
        self.with_state(|s| s.requests.iter().map(|n| n.paths).collect())
    }

    /// The number of snapshots taken so far (failed ones included).
    #[must_use]
    pub fn snapshots_taken(&self) -> usize {
        self.with_state(|s| s.requests.len())
    }
}

impl ProcessSource for FakeSource {
    fn snapshot(&mut self, needs: Needs) -> Result<Vec<ProcessInfo>, SourceError> {
        self.with_state(|s| {
            s.requests.push(needs);
            if s.failures_left > 0 {
                s.failures_left -= 1;
                return Err(SourceError::Os("scripted failure".into()));
            }
            Ok(s.processes
                .iter()
                .cloned()
                .map(|mut p| {
                    if !needs.cmdline {
                        p.cmdline = None;
                    }
                    // A converted Wine path needs the prefix lookup; a Linux argv[0] does not.
                    if !needs.paths && p.argv0.as_deref().and_then(wine_drive_path).is_some() {
                        p.argv0_path = None;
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
        let without = src.snapshot(Needs::NONE).unwrap_or_default();
        let with = src.snapshot(Needs::ALL).unwrap_or_default();
        assert_eq!(without[0].cmdline, None);
        assert_eq!(with[0].cmdline.as_deref(), Some("java -jar game.jar"));
        assert_eq!(fake.cmdline_requests(), vec![false, true]);
        assert_eq!(fake.paths_requests(), vec![false, true]);

        fake.fail_next(1);
        assert!(src.snapshot(Needs::NONE).is_err());
        assert!(src.snapshot(Needs::NONE).is_ok());
    }

    // A Linux argv[0] counts as a path only off Windows.
    #[cfg(not(windows))]
    #[test]
    fn fake_source_hides_converted_wine_paths_unless_asked() {
        let fake = FakeSource::new();
        fake.add(
            ProcessInfo::new(1, 1)
                .with_argv0(r"C:\Games\Foo\Game.exe")
                .with_argv0_path("/pfx/drive_c/Games/Foo/Game.exe"),
        );
        fake.add(ProcessInfo::new(2, 1).with_argv0("/opt/foo/foo"));
        let mut src = fake.clone();
        let without = src.snapshot(Needs::NONE).unwrap_or_default();
        assert_eq!(without[0].argv0_path, None);
        // A Linux argv[0] is its own path and needs no lookup.
        assert_eq!(without[1].argv0_path.as_deref(), Some("/opt/foo/foo"));
        let with = src.snapshot(Needs::ALL).unwrap_or_default();
        assert_eq!(
            with[0].argv0_path.as_deref(),
            Some("/pfx/drive_c/Games/Foo/Game.exe")
        );
    }

    #[test]
    fn wine_drive_paths_are_recognised_in_every_form_seen() {
        // The forms from docs/proton-wine-investigation.md.
        for (argv0, drive, rest) in [
            (
                r"C:\Program Files (x86)\EA GAMES\NFSU2\SPEED2.EXE",
                'c',
                r"Program Files (x86)\EA GAMES\NFSU2\SPEED2.EXE",
            ),
            (
                "C:/Program Files (x86)/Ubisoft/ACRSP.exe",
                'c',
                "Program Files (x86)/Ubisoft/ACRSP.exe",
            ),
            (
                r"S:\Games\Cyberpunk 2077\bin\x64\Cyberpunk2077.exe",
                's',
                r"Games\Cyberpunk 2077\bin\x64\Cyberpunk2077.exe",
            ),
            (r"Z:\mnt\lib\Jacksmith.exe", 'z', r"mnt\lib\Jacksmith.exe"),
            (
                r"c:\windows\system32\umu.exe",
                'c',
                r"windows\system32\umu.exe",
            ),
            (
                r"\\?\X:\.config\wine/../xalia/xalia.exe",
                'x',
                r".config\wine/../xalia/xalia.exe",
            ),
        ] {
            assert_eq!(wine_drive_path(argv0), Some((drive, rest)), "{argv0}");
        }
        for not_wine in [
            "/mnt/games/SPEED2.EXE",
            "ACRSP.exe",
            "REDEngineErrorReporter.exe",
            "C:",
            "C:game.exe",
            "",
            "start.exe",
        ] {
            assert_eq!(wine_drive_path(not_wine), None, "{not_wine}");
        }
    }

    #[test]
    fn wine_paths_convert_through_the_drive_target() {
        let drives = |d: char| match d {
            'c' => Some("/games/prefix/drive_c".to_owned()),
            'z' => Some("/".to_owned()),
            's' => Some("/mnt/data/".to_owned()),
            _ => None,
        };
        assert_eq!(
            wine_to_linux(r"C:\Program Files (x86)\Foo\Foo.exe", drives).as_deref(),
            Some("/games/prefix/drive_c/Program Files (x86)/Foo/Foo.exe")
        );
        assert_eq!(
            wine_to_linux(r"Z:\mnt\games\Foo.exe", drives).as_deref(),
            Some("/mnt/games/Foo.exe")
        );
        assert_eq!(
            wine_to_linux("S:/Games/Foo/bin/x64/Foo.exe", drives).as_deref(),
            Some("/mnt/data/Games/Foo/bin/x64/Foo.exe")
        );
        assert_eq!(wine_to_linux(r"Q:\Foo.exe", drives), None, "unknown drive");
        assert_eq!(wine_to_linux("Foo.exe", drives), None, "bare name");
    }
}
