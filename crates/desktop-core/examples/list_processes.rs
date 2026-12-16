//! Shows what the tracker sees of running processes, for the Proton/Wine investigation
//! (docs/roadmap.md § M1 gate).
//!
//! ```text
//! cargo run -p desktop-core --example list_processes -- <substring>
//! ```
//!
//! Prints every process whose executable path, `argv[0]` or command line contains `<substring>`
//! (case-insensitive), as seen by the production process source with command lines on. The
//! output is Markdown, ready to paste into a report.

use desktop_core::tracker::{ProcessInfo, ProcessSource, SysinfoSource};

fn field(value: Option<&str>) -> String {
    // Arguments may contain newlines or other control characters; keep one line per field.
    let value = value.map(|v| v.escape_debug().to_string());
    match value.as_deref() {
        // A Markdown code span; one with a backtick inside needs double-backtick delimiters.
        Some(v) if v.contains('`') => format!("`` {v} ``"),
        Some(v) => format!("`{v}`"),
        None => "(unreadable)".to_owned(),
    }
}

/// The raw `argv` vector, split on the NUL bytes of `/proc/<pid>/cmdline`, to show where the
/// arguments really begin. Some programs rewrite their argv area as one string with spaces
/// (setproctitle style, Chromium for example); then `argv[0]` contains the arguments too.
#[cfg(target_os = "linux")]
fn raw_argv(pid: u32) -> Option<String> {
    let bytes = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let args: Vec<String> = bytes
        .split(|b| *b == 0)
        .filter(|a| !a.is_empty())
        .map(|a| format!("{:?}", String::from_utf8_lossy(a)))
        .collect();
    Some(format!("{} element(s): [{}]", args.len(), args.join(", ")))
}

#[cfg(not(target_os = "linux"))]
fn raw_argv(_pid: u32) -> Option<String> {
    None
}

fn contains(haystack: Option<&str>, needle: &str) -> bool {
    haystack.is_some_and(|h| h.to_lowercase().contains(needle))
}

fn main() {
    let Some(needle) = std::env::args().nth(1).map(|s| s.to_lowercase()) else {
        eprintln!("usage: cargo run -p desktop-core --example list_processes -- <substring>");
        std::process::exit(2);
    };

    let mut source = match SysinfoSource::new() {
        Ok(source) => source,
        Err(e) => {
            eprintln!("cannot read the process list: {e}");
            std::process::exit(1);
        }
    };
    let processes = match source.snapshot(desktop_core::tracker::Needs::ALL) {
        Ok(processes) => processes,
        Err(e) => {
            eprintln!("cannot read the process list: {e}");
            std::process::exit(1);
        }
    };

    let me = std::process::id();
    let mut matches: Vec<&ProcessInfo> = processes
        .iter()
        .filter(|p| p.pid != me)
        .filter(|p| {
            contains(p.exe_path.as_deref(), &needle)
                || contains(p.argv0.as_deref(), &needle)
                || contains(p.cmdline.as_deref(), &needle)
        })
        .collect();
    matches.sort_by_key(|p| p.pid);

    println!(
        "Processes matching `{needle}` ({} of {} on {} {}):",
        matches.len(),
        processes.len(),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    for p in matches {
        println!();
        println!("- pid: {}", p.pid);
        println!("  - exe path: {}", field(p.exe_path.as_deref()));
        println!("  - exe name: {}", field(p.exe_name.as_deref()));
        println!("  - argv[0]: {}", field(p.argv0.as_deref()));
        println!("  - argv[0] name: {}", field(p.argv0_name.as_deref()));
        println!("  - argv[0] path: {}", field(p.argv0_path.as_deref()));
        println!("  - command line: {}", field(p.cmdline.as_deref()));
        if let Some(argv) = raw_argv(p.pid) {
            // Each element is already escaped (Debug format).
            println!("  - raw argv: `` {argv} ``");
        }
    }
}
