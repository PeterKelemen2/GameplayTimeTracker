//! Measures the cost of one tracker poll: process snapshot plus index match (docs/roadmap.md § M1,
//! tracker performance check).
//!
//! ```text
//! cargo run --release -p desktop-core --example poll_bench [-- <polls>]
//! ```
//!
//! For each scenario it creates a fresh production source, builds an index of 300 games with the
//! default matchers of ADR 0015 (an `exe_name` and an `exe_folder` each) plus a few `exe_path` (and,
//! in some scenarios, `cmdline_contains`) matchers, then
//! measures the cold first poll (every process is new: paths and command lines are read) and the
//! average steady-state poll over `<polls>` polls (default 50), as wall time and as CPU time of
//! this process (user + system: `getrusage` on Unix, `GetProcessTimes` on Windows).
//!
//! Steady-state polls run back to back. In the app they are 2 s apart; the per-poll cost is the
//! same, apart from processes started in between, which are read once.

use std::time::{Duration, Instant};

use desktop_core::ids::GameId;
use desktop_core::model::MatcherKind;
use desktop_core::tracker::{CaseRule, Matcher, MatcherIndex, ProcessSource, SysinfoSource};

/// User + system CPU time of this process so far.
#[cfg(unix)]
#[allow(unsafe_code)]
fn cpu_time() -> Duration {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: `usage` points to writable memory for one `rusage`; RUSAGE_SELF is valid.
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
    assert_eq!(rc, 0, "getrusage failed");
    // SAFETY: getrusage succeeded, so it filled the whole struct.
    let usage = unsafe { usage.assume_init() };
    let tv = |t: libc::timeval| {
        Duration::from_secs(u64::try_from(t.tv_sec).unwrap_or(0))
            + Duration::from_micros(u64::try_from(t.tv_usec).unwrap_or(0))
    };
    tv(usage.ru_utime) + tv(usage.ru_stime)
}

/// User + kernel CPU time of this process so far.
#[cfg(windows)]
#[allow(unsafe_code)]
fn cpu_time() -> Duration {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetProcessTimes(
            process: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }

    let (mut creation, mut exit, mut kernel, mut user) = Default::default();
    // SAFETY: the pseudo-handle of the current process is always valid, and all four pointers
    // point to writable FILETIMEs that outlive the call.
    let ok = unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &raw mut creation,
            &raw mut exit,
            &raw mut kernel,
            &raw mut user,
        )
    };
    assert_ne!(ok, 0, "GetProcessTimes failed");
    let hundred_ns = |t: &FileTime| (u64::from(t.high) << 32) | u64::from(t.low);
    Duration::from_nanos((hundred_ns(&kernel) + hundred_ns(&user)) * 100)
}

#[cfg(not(any(unix, windows)))]
fn cpu_time() -> Duration {
    Duration::ZERO
}

fn matchers(with_cmdline: bool) -> Vec<Matcher> {
    // 300 games with the default matchers of ADR 0015: a file name and a folder each.
    let mut out: Vec<Matcher> = (0..300)
        .flat_map(|i| {
            let game_id = GameId::generate();
            let folder = if cfg!(windows) {
                format!(r"C:\Program Files (x86)\Steam\steamapps\common\SomeGame{i:03}")
            } else {
                format!("/home/me/.local/share/Steam/steamapps/common/SomeGame{i:03}")
            };
            [
                Matcher {
                    game_id,
                    kind: MatcherKind::ExeName,
                    value: format!("SomeGame{i:03}-Win64-Shipping.exe"),
                },
                Matcher {
                    game_id,
                    kind: MatcherKind::ExeFolder,
                    value: folder,
                },
            ]
        })
        .collect();
    for path in [
        r"C:\Program Files (x86)\Steam\steamapps\common\Foo\Foo.exe",
        "/home/me/Games/bar/bar.x86_64",
        "/opt/baz/baz",
    ] {
        out.push(Matcher {
            game_id: GameId::generate(),
            kind: MatcherKind::ExePath,
            value: path.into(),
        });
    }
    if with_cmdline {
        for needle in ["minecraft.jar", "--game=quux", r"\Heroic\Prefixes\"] {
            out.push(Matcher {
                game_id: GameId::generate(),
                kind: MatcherKind::CmdlineContains,
                value: needle.into(),
            });
        }
    }
    out
}

struct Measure {
    wall: Duration,
    cpu: Duration,
}

fn measure(f: impl FnOnce()) -> Measure {
    let cpu = cpu_time();
    let wall = Instant::now();
    f();
    Measure {
        wall: wall.elapsed(),
        cpu: cpu_time().saturating_sub(cpu),
    }
}

fn ms(d: Duration) -> String {
    format!("{:.3}", d.as_secs_f64() * 1000.0)
}

fn scenario(label: &str, exec_check: bool, with_cmdline: bool, polls: u32) {
    let index = MatcherIndex::new(&matchers(with_cmdline), CaseRule::native());
    let mut source = match SysinfoSource::with_options(exec_check) {
        Ok(source) => source,
        Err(e) => {
            eprintln!("cannot create the source: {e}");
            std::process::exit(1);
        }
    };
    let mut poll = || -> usize {
        let processes = source.snapshot(index.needs()).unwrap_or_default();
        let seen = index.match_all(&processes);
        std::hint::black_box(seen);
        processes.len()
    };

    let mut count = 0;
    let cold = measure(|| count = poll());
    let steady = measure(|| {
        for _ in 0..polls {
            count = poll();
        }
    });
    let stats = source.stats();
    println!(
        "| {label} | {count} | {} | {} | {} | {} | {} / {} |",
        ms(cold.wall),
        ms(cold.cpu),
        ms(steady.wall / polls),
        ms(steady.cpu / polls),
        stats.exe_reads,
        stats.cmd_reads,
    );
}

/// The index alone, on one snapshot, with both case rules.
fn match_only(polls: u32) {
    let mut source = match SysinfoSource::new() {
        Ok(source) => source,
        Err(e) => {
            eprintln!("cannot create the source: {e}");
            std::process::exit(1);
        }
    };
    let processes = source
        .snapshot(desktop_core::tracker::Needs::ALL)
        .unwrap_or_default();
    for case in [CaseRule::Sensitive, CaseRule::Insensitive] {
        for with_cmdline in [false, true] {
            let index = MatcherIndex::new(&matchers(with_cmdline), case);
            let m = measure(|| {
                for _ in 0..polls {
                    std::hint::black_box(index.match_all(&processes));
                }
            });
            println!(
                "| {case:?} | {} | {} | {} |",
                if with_cmdline { "yes" } else { "no" },
                processes.len(),
                ms(m.wall / polls),
            );
        }
    }
}

fn main() {
    let polls: u32 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .filter(|n| *n > 0)
        .unwrap_or(50);
    println!(
        "Tracker poll benchmark, {} {}, {polls} steady-state polls, {} games with a name and a \
         folder matcher each + 3 path (+ 3 cmdline)",
        std::env::consts::OS,
        std::env::consts::ARCH,
        300
    );
    println!();
    println!(
        "| scenario | processes | cold wall ms | cold CPU ms | steady wall ms/poll | steady CPU ms/poll | exe / cmd reads |"
    );
    println!("|---|---|---|---|---|---|---|");
    let exec_check = cfg!(target_os = "linux");
    scenario("default, no cmdline matchers", exec_check, false, polls);
    scenario("default, with cmdline matchers", exec_check, true, polls);
    if exec_check {
        scenario("exec check off, no cmdline matchers", false, false, polls);
    }
    println!();
    println!("Index match only (one snapshot, no OS calls):");
    println!();
    println!("| case rule | cmdline matchers | processes | ms/match |");
    println!("|---|---|---|---|");
    match_only(polls.max(200));
}
