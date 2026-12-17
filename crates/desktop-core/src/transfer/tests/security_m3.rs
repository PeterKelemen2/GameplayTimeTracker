//! Tests from the M3 security review: peak memory while a hostile file is read. Each one names its
//! finding.

use super::*;

/// The peak resident memory of this process so far, in MiB (`VmHWM`, Linux only).
fn peak_rss_mib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("read /proc/self/status");
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|value| {
            value
                .trim()
                .trim_end_matches("kB")
                .trim()
                .parse::<u64>()
                .ok()
        })
        .expect("VmHWM")
        / 1024
}

/// M3 security finding 2: the count caps do not bound memory.
///
/// ADR 0024 caps the arrays (1 000 000 sessions, …) and `counts_are_capped_before_the_entries_are_read`
/// makes the reader stop there. Before the fix, `RawFileV1` collected every entry of every array as
/// a `&RawValue` (16 bytes each, plus `Vec` growth) before the cap refused the file: a 32 MiB file
/// of 2-byte entries (`0,`) made about 16 million slices, about 8 times the file size. A `settings`
/// value of nested empty arrays was worse (about 11 times), because it became a
/// `serde_json::Value` tree.
///
/// Run it alone (`--test-threads=1` with a filter): `VmHWM` is the whole process's peak.
#[test]
fn a_file_of_tiny_entries_costs_at_most_four_times_its_size_in_memory() {
    let mut text = String::from(
        r#"{"format":"gtt-export","version":1,"exported_at":1,"app_version":"x","games":[],"launch_configs":[],"processes":[],"sessions":["#,
    );
    let budget = usize::try_from(MAX_FILE_BYTES).expect("fits") - 200;
    while text.len() < budget {
        text.push_str("0,");
    }
    text.push_str(r#"0],"backup_configs":[],"themes":[],"settings":{}}"#);
    let before = peak_rss_mib();
    let error = check::check(text.as_bytes(), &context()).expect_err("over the session cap");
    let grown = peak_rss_mib().saturating_sub(before);
    assert_eq!(error.code(), "transfer.invalid_file");
    assert!(
        grown <= 4 * MAX_FILE_BYTES / (1024 * 1024),
        "checking a {} MiB file took {grown} MiB more peak memory",
        text.len() / (1024 * 1024)
    );
}

/// M3 security finding 2, the `settings` variant: one setting value of nested empty arrays.
#[test]
fn a_huge_setting_value_costs_at_most_four_times_its_size_in_memory() {
    let mut text = String::from(
        r#"{"format":"gtt-export","version":1,"exported_at":1,"app_version":"x","games":[],"launch_configs":[],"processes":[],"sessions":[],"backup_configs":[],"themes":[],"settings":{"ui.layout":["#,
    );
    let budget = usize::try_from(MAX_FILE_BYTES).expect("fits") - 200;
    while text.len() < budget {
        text.push_str("[],");
    }
    text.push_str("[]]}}");
    let before = peak_rss_mib();
    let error = check::check(text.as_bytes(), &context()).expect_err("not a layout");
    let grown = peak_rss_mib().saturating_sub(before);
    assert_eq!(error.code(), "transfer.invalid_file");
    assert!(
        grown <= 4 * MAX_FILE_BYTES / (1024 * 1024),
        "checking a {} MiB file took {grown} MiB more peak memory",
        text.len() / (1024 * 1024)
    );
}
