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

/// M3 security finding 2, in the v2 importer: `settings.json` (up to 16 MiB, from a folder that
/// may come from someone else) was parsed into one `serde_json::Value` tree before any key was
/// looked at. Keys the importer never reads could hold 16 MiB of nested empty arrays, which cost
/// about 10 times the file size in memory. Such keys are now skipped while the file is read.
///
/// Run it alone (`--test-threads=1` with a filter): `VmHWM` is the whole process's peak.
#[tokio::test]
async fn a_huge_unused_settings_key_costs_at_most_four_times_its_size_in_memory() {
    let core = core().await;
    let mut settings = String::from(r#"{"Theme List":[],"Unused":["#);
    let budget = usize::try_from(MAX_FILE_BYTES).expect("fits") - 100;
    while settings.len() < budget {
        settings.push_str("[],");
    }
    settings.push_str("[]]}");
    let dir = folder(Some(b"[]"), Some(settings.as_bytes()));
    drop(settings);
    let before = peak_rss_mib();
    let planned = plan(&core, &dir, Platform::Unix).await.expect("plan");
    let grown = peak_rss_mib().saturating_sub(before);
    assert_eq!(planned.counts().settings_status, SettingsStatus::Imported);
    assert!(
        grown <= 4 * MAX_FILE_BYTES / (1024 * 1024),
        "planning a 16 MiB settings.json took {grown} MiB more peak memory"
    );
}
