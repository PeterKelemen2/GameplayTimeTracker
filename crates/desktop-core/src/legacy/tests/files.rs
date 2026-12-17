//! Reading the two files: the size cap, the file type, links, and the picked folder's path.

use super::*;
use crate::legacy::platform::{delete_shortcut, startup_shortcut_in, v2_folder_in};

/// A `data.json` of exactly `len` bytes: an empty array padded with spaces.
fn padded_array(len: usize) -> Vec<u8> {
    let mut bytes = b"[]".to_vec();
    bytes.resize(len, b' ');
    bytes
}

#[tokio::test]
async fn a_data_json_of_16_mib_is_read_and_one_byte_more_is_refused() {
    let core = core().await;
    let limit = usize::try_from(MAX_FILE_BYTES).expect("fits");
    let at_limit = folder(Some(&padded_array(limit)), None);
    let plan = plan(&core, &at_limit, Platform::Unix)
        .await
        .expect("16 MiB is allowed");
    assert_eq!(plan.counts().games, 0);

    let over = folder(Some(&padded_array(limit + 1)), None);
    assert_eq!(
        error_code(
            plan_in(
                &core,
                &over,
                LegacySource::PickedFolder,
                &TimeZone::UTC,
                Platform::Unix
            )
            .await
        ),
        "legacy.too_large"
    );
}

#[tokio::test]
async fn an_oversized_settings_json_is_skipped_and_the_games_still_import() {
    let core = core().await;
    let limit = usize::try_from(MAX_FILE_BYTES).expect("fits");
    let dir = folder(
        Some(&fixture("ordinary/data.json")),
        Some(&padded_array(limit + 1)),
    );
    let summary = import(&core, &dir, Platform::Unix).await;
    assert_eq!(summary.settings_status, SettingsStatus::TooLarge);
    assert_eq!(summary.games.len(), 3);
    assert!(summary.themes_imported.is_empty());
}

#[tokio::test]
async fn a_folder_without_data_json_is_not_found() {
    let core = core().await;
    let dir = folder(None, Some(&fixture("ordinary/settings.json")));
    assert_eq!(
        error_code(plan(&core, &dir, Platform::Unix).await),
        "legacy.not_found"
    );
}

#[tokio::test]
async fn a_data_json_that_is_a_folder_is_refused() {
    let core = core().await;
    let dir = folder(None, None);
    std::fs::create_dir(dir.path().join("data.json")).expect("mkdir");
    assert_eq!(
        error_code(plan(&core, &dir, Platform::Unix).await),
        "legacy.file_rejected"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_linked_data_json_is_refused_not_followed() {
    let core = core().await;
    let target = folder(Some(&fixture("ordinary/data.json")), None);
    let dir = folder(None, None);
    std::os::unix::fs::symlink(
        target.path().join("data.json"),
        dir.path().join("data.json"),
    )
    .expect("symlink");
    assert_eq!(
        error_code(plan(&core, &dir, Platform::Unix).await),
        "legacy.file_rejected"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_linked_settings_json_is_not_read() {
    let core = core().await;
    let target = folder(None, Some(&fixture("ordinary/settings.json")));
    let dir = folder(Some(&fixture("ordinary/data.json")), None);
    std::os::unix::fs::symlink(
        target.path().join("settings.json"),
        dir.path().join("settings.json"),
    )
    .expect("symlink");
    let summary = import(&core, &dir, Platform::Unix).await;
    assert_eq!(summary.settings_status, SettingsStatus::Unreadable);
    assert!(summary.themes_imported.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn a_fifo_data_json_is_refused_without_hanging() {
    let core = core().await;
    let dir = folder(None, None);
    super::mkfifo(&dir.path().join("data.json"));
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        plan(&core, &dir, Platform::Unix),
    )
    .await
    .expect("does not hang");
    assert_eq!(error_code(result), "legacy.file_rejected");
}

#[tokio::test]
async fn a_picked_folder_must_be_an_absolute_path() {
    let core = core().await;
    let error = core
        .legacy()
        .plan_picked(Path::new("relative/folder"))
        .await
        .expect_err("relative");
    assert_eq!(error.code(), "validation.invalid");
    if cfg!(windows) {
        let error = core
            .legacy()
            .plan_picked(Path::new(r"\\fileserver\share\Gameplay Time Tracker"))
            .await
            .expect_err("UNC");
        assert_eq!(error.code(), "validation.invalid");
    }
}

/// A picked folder that is itself a link is refused, never followed: on Windows a junction can
/// point at a network share.
#[cfg(unix)]
#[tokio::test]
async fn a_picked_folder_that_is_a_link_is_refused() {
    let core = core().await;
    let dir = case("ordinary");
    let parent = tempfile::tempdir().expect("tempdir");
    let link = parent.path().join("Gameplay Time Tracker");
    std::os::unix::fs::symlink(dir.path(), &link).expect("symlink");
    let error = core
        .legacy()
        .plan_picked(&link)
        .await
        .expect_err("a linked folder");
    assert_eq!(error.code(), "validation.invalid");
    let payload = crate::error::ErrorPayload::from(&error);
    assert_eq!(payload.details.expect("details")["field"], "folder");
}

#[tokio::test]
async fn a_picked_folder_is_read() {
    let core = core().await;
    let dir = case("ordinary");
    let plan = core.legacy().plan_picked(dir.path()).await.expect("plan");
    assert_eq!(plan.source(), LegacySource::PickedFolder);
    assert_eq!(plan.counts().games, 3);
}

#[test]
fn the_v2_folder_and_the_startup_shortcut_have_v2_names() {
    assert_eq!(
        v2_folder_in(Path::new("docs")),
        Path::new("docs").join("Gameplay Time Tracker")
    );
    assert_eq!(STARTUP_SHORTCUT_NAME, "Gameplay Time Tracker.lnk");
    if !cfg!(windows) {
        assert_eq!(default_folder(), None);
        assert_eq!(old_startup_shortcut(), None);
    }
}

#[test]
fn only_a_regular_startup_shortcut_is_found_and_deleted() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert_eq!(startup_shortcut_in(dir.path()), None);

    let shortcut = dir.path().join(STARTUP_SHORTCUT_NAME);
    std::fs::create_dir(&shortcut).expect("mkdir");
    assert_eq!(startup_shortcut_in(dir.path()), None, "a folder is not it");
    assert!(delete_shortcut(&shortcut).is_err());
    assert!(shortcut.is_dir(), "the folder stays");
    std::fs::remove_dir(&shortcut).expect("rmdir");

    std::fs::write(&shortcut, b"lnk").expect("write");
    let found = startup_shortcut_in(dir.path()).expect("found");
    assert_eq!(found, shortcut);
    delete_shortcut(&found).expect("delete");
    assert!(!shortcut.exists());

    // Another name is never deleted, even when it is a regular file.
    let other = dir.path().join("Other.lnk");
    std::fs::write(&other, b"lnk").expect("write");
    assert!(delete_shortcut(&other).is_err());
    assert!(other.exists());
}

#[cfg(unix)]
#[test]
fn a_linked_startup_shortcut_is_left_alone() {
    let dir = tempfile::tempdir().expect("tempdir");
    let target = dir.path().join("precious.txt");
    std::fs::write(&target, b"keep").expect("write");
    let shortcut = dir.path().join(STARTUP_SHORTCUT_NAME);
    std::os::unix::fs::symlink(&target, &shortcut).expect("symlink");
    assert_eq!(startup_shortcut_in(dir.path()), None);
    assert!(delete_shortcut(&shortcut).is_err());
    assert!(shortcut.symlink_metadata().is_ok(), "the link stays");
    assert!(target.exists(), "its target stays");
}

#[tokio::test]
async fn deleting_the_shortcut_checks_it_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let shortcut = dir.path().join(STARTUP_SHORTCUT_NAME);
    std::fs::write(&shortcut, b"lnk").expect("write");
    delete_old_startup_shortcut(shortcut.clone())
        .await
        .expect("delete");
    assert!(!shortcut.exists());
    // Gone now: the second call fails and deletes nothing.
    assert!(delete_old_startup_shortcut(shortcut).await.is_err());
}

/// Only a reparse point whose tag is a name surrogate (bit 29) is a link. The tags are the
/// values of `winnt.h`.
#[test]
fn only_name_surrogate_reparse_points_are_links() {
    use crate::legacy::files::is_link_reparse_point;
    const REPARSE_POINT: u32 = 0x400;
    const DIRECTORY: u32 = 0x10;
    for (name, tag) in [
        ("IO_REPARSE_TAG_SYMLINK", 0xA000_000C_u32),
        ("IO_REPARSE_TAG_MOUNT_POINT (junction)", 0xA000_0003),
        ("IO_REPARSE_TAG_LX_SYMLINK", 0xA000_001D),
        ("a name surrogate of a future driver", 0x2000_1234),
    ] {
        assert!(is_link_reparse_point(REPARSE_POINT, tag), "{name}");
        assert!(
            is_link_reparse_point(REPARSE_POINT | DIRECTORY, tag),
            "{name}"
        );
    }
    for (name, tag) in [
        (
            "IO_REPARSE_TAG_CLOUD (OneDrive placeholder)",
            0x9000_001A_u32,
        ),
        ("IO_REPARSE_TAG_CLOUD_3", 0x9000_301A),
        ("IO_REPARSE_TAG_CLOUD_F", 0x9000_F01A),
        ("IO_REPARSE_TAG_DEDUP", 0x8000_0013),
        ("IO_REPARSE_TAG_WOF", 0x8000_0017),
        ("IO_REPARSE_TAG_APPEXECLINK", 0x8000_001B),
        ("IO_REPARSE_TAG_PROJFS", 0x9000_001C),
    ] {
        assert!(!is_link_reparse_point(REPARSE_POINT, tag), "{name}");
        assert!(
            !is_link_reparse_point(REPARSE_POINT | DIRECTORY, tag),
            "{name}"
        );
    }
    // No reparse point: never a link, whatever the tag field holds.
    assert!(!is_link_reparse_point(DIRECTORY, 0xA000_000C));
    assert!(!is_link_reparse_point(0, 0));
}
