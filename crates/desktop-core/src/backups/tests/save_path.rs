//! The save path check, with the Windows and the Linux rules on every platform.

use super::super::save_path::{
    KnownFolders, SavePathContext, SavePathError, SavePathReason, check_save_path,
    has_ambiguous_windows_segment, root_or_system_folder,
};
use crate::games::validate::Platform;

fn linux() -> SavePathContext {
    SavePathContext {
        known: KnownFolders {
            platform: Platform::Unix,
            home: Some("/home/user".to_owned()),
            // A localized XDG folder, and XDG_CONFIG_HOME moved elsewhere.
            user_folders: vec![
                "/home/user/Dokumente".to_owned(),
                "/home/user/xdg-config".to_owned(),
            ],
            windows_folder: None,
            shared_folders: Vec::new(),
        },
        data_folder: "/home/user/.local/share/GameplayTimeTracker".to_owned(),
        backups_root: "/mnt/backup-drive/gtt".to_owned(),
        resolved: None,
    }
}

fn silverblue() -> SavePathContext {
    let mut context = linux();
    context.known.home = Some("/var/home/user".to_owned());
    context.known.user_folders = vec!["/var/home/user/Documents".to_owned()];
    context.data_folder = "/var/home/user/.local/share/GameplayTimeTracker".to_owned();
    context.backups_root = "/var/home/user/.local/share/GameplayTimeTracker/backups".to_owned();
    context
}

fn windows() -> SavePathContext {
    SavePathContext {
        known: KnownFolders {
            platform: Platform::Windows,
            home: Some(r"C:\Users\User".to_owned()),
            // Documents moved to another drive.
            user_folders: vec![
                r"D:\Docs".to_owned(),
                r"C:\Users\User\AppData\Roaming".to_owned(),
                r"C:\Users\User\Saved Games".to_owned(),
            ],
            windows_folder: Some(r"C:\Windows".to_owned()),
            shared_folders: vec![
                r"C:\Program Files".to_owned(),
                r"C:\Program Files (x86)".to_owned(),
                r"C:\ProgramData".to_owned(),
                r"C:\Users".to_owned(),
                r"C:\Users\Public".to_owned(),
            ],
        },
        data_folder: r"C:\Users\User\AppData\Roaming\GameplayTimeTracker".to_owned(),
        backups_root: r"E:\GTT Backups".to_owned(),
        resolved: None,
    }
}

#[track_caller]
fn rejected(context: &SavePathContext, path: &str, reason: SavePathReason) {
    assert_eq!(
        check_save_path(path, context),
        Err(SavePathError::Rejected(reason)),
        "{path}"
    );
}

#[track_caller]
fn invalid(context: &SavePathContext, path: &str) {
    assert_eq!(
        check_save_path(path, context),
        Err(SavePathError::Invalid),
        "{path}"
    );
}

#[track_caller]
fn allowed(context: &SavePathContext, path: &str) {
    assert_eq!(check_save_path(path, context), Ok(()), "{path}");
}

#[test]
fn linux_refuses_each_reason() {
    let c = &linux();
    for path in ["/", "//", "/.", "/./"] {
        rejected(c, path, SavePathReason::Root);
    }
    for path in ["/home/user", "/home/user/", "/home/user/.", "/home"] {
        rejected(c, path, SavePathReason::Home);
    }
    for path in [
        "/home/user/Documents",
        "/home/user/Desktop",
        "/home/user/Downloads",
        "/home/user/Music",
        "/home/user/Pictures",
        "/home/user/Videos",
        "/home/user/Dokumente",
        "/home/user/xdg-config",
        "/home/user/.config",
        "/home/user/.local",
        "/home/user/.local/share/",
        "/home/user/.local/state",
        "/home/user/.cache",
    ] {
        rejected(c, path, SavePathReason::UserFolder);
    }
    for path in [
        "/usr",
        "/usr/share/games",
        "/etc",
        "/bin",
        "/sbin",
        "/lib",
        "/lib32",
        "/lib64",
        "/libx32",
        "/boot",
        "/dev/shm",
        "/proc/self",
        "/sys",
        "/run/media",
        "/var",
        "/var/lib/games",
    ] {
        rejected(c, path, SavePathReason::SystemFolder);
    }
    for path in ["/opt", "/srv", "/media", "/mnt", "/mnt/", "/tmp"] {
        rejected(c, path, SavePathReason::SharedFolder);
    }
    for path in [
        "/home/user/.wine/drive_c",
        "/home/user/.wine/drive_c/users",
        "/home/user/.wine/drive_c/users/steamuser",
        "/home/user/.wine/drive_c/users/steamuser/Documents",
        "/home/user/.wine/drive_c/users/steamuser/AppData/Roaming",
        "/home/user/.wine/drive_c/users/steamuser/appdata/locallow",
        "/home/user/.wine/drive_c/users/steamuser/Saved Games",
        "/mnt/games/steamapps/compatdata/1234/pfx/drive_c/users/steamuser/AppData",
    ] {
        rejected(c, path, SavePathReason::WinePrefix);
    }
    for path in [
        "/home/user/.local/share/GameplayTimeTracker",
        "/home/user/.local/share/GameplayTimeTracker/backups/blobs",
        "/mnt/backup-drive/gtt",
        "/mnt/backup-drive/gtt/blobs/ab",
        "/mnt/backup-drive",
    ] {
        rejected(c, path, SavePathReason::GttData);
    }
}

#[test]
fn linux_allows_game_folders() {
    let c = &linux();
    for path in [
        "/home/user/Documents/My Games/Game",
        "/home/user/Documents/Game/",
        "/home/user/./.local/share/Game",
        "/home/user/.config/unity3d/Studio/Game",
        "/home/user/Games/Game",
        "/mnt/games/Game",
        "/media/user/drive/Game",
        "/opt/game/saves",
        "/tmp/game",
        "/home/other/Game",
        "/home/user/.wine/drive_c/users/steamuser/Documents/My Games/Game",
        "/home/user/.wine/drive_c/users/steamuser/AppData/Local/Game",
        "/home/user/.wine/drive_c/Program Files/Game/save",
        // Case matters on Linux.
        "/home/user/documents",
        "/home/user/.local/share/gameplaytimetracker",
    ] {
        allowed(c, path);
    }
}

#[test]
fn linux_refuses_paths_that_are_not_absolute_or_climb() {
    let c = &linux();
    for path in [
        "",
        "home/user/Game",
        "./Game",
        "/home/user/Games/../Documents",
        "/home/user/..",
        "/..",
        r"C:\Games",
    ] {
        invalid(c, path);
    }
}

#[test]
fn a_home_under_var_is_no_system_folder() {
    let c = &silverblue();
    allowed(c, "/var/home/user/Games/Game");
    allowed(c, "/var/home/user/.local/share/Steam/userdata/1/2");
    // The other rules still apply inside the home folder.
    rejected(c, "/var/home/user", SavePathReason::Home);
    rejected(c, "/var/home", SavePathReason::Home);
    rejected(c, "/var", SavePathReason::Home);
    rejected(c, "/var/home/user/Documents", SavePathReason::UserFolder);
    rejected(c, "/var/home/user/.config", SavePathReason::UserFolder);
    rejected(
        c,
        "/var/home/user/.local/share/GameplayTimeTracker/backups",
        SavePathReason::GttData,
    );
    // Outside the home folder, /var is still a system folder.
    rejected(c, "/var/lib/game", SavePathReason::SystemFolder);
    rejected(c, "/var/home/other/Game", SavePathReason::SystemFolder);
}

#[test]
fn windows_refuses_each_reason() {
    let c = &windows();
    for path in [r"C:\", "C:/", r"D:\", r"c:\.", r"E:\\"] {
        rejected(c, path, SavePathReason::Root);
    }
    for path in [
        r"C:\Users\User",
        r"c:\users\user\",
        r"C:\Users",
        "C:/USERS/USER",
    ] {
        rejected(c, path, SavePathReason::Home);
    }
    for path in [
        r"C:\Users\User\Documents",
        r"C:\Users\User\Desktop",
        r"C:\Users\User\Downloads",
        r"C:\Users\User\Music",
        r"C:\Users\User\Pictures",
        r"C:\Users\User\Videos",
        r"C:\Users\User\Saved Games",
        r"C:\Users\User\AppData",
        r"C:\Users\User\AppData\Roaming",
        r"c:\users\user\appdata\local",
        r"C:\Users\User\AppData\LocalLow\",
        r"D:\Docs",
        r"d:\DOCS\",
    ] {
        rejected(c, path, SavePathReason::UserFolder);
    }
    for path in [r"C:\Windows", r"c:\windows\system32", r"C:\WINDOWS\Temp\x"] {
        rejected(c, path, SavePathReason::SystemFolder);
    }
    for path in [
        r"C:\Program Files",
        r"c:\program files (x86)",
        r"C:\ProgramData",
        r"C:\Users\Public",
    ] {
        rejected(c, path, SavePathReason::SharedFolder);
    }
    rejected(
        c,
        r"C:\Users\User\AppData\Roaming\GameplayTimeTracker",
        SavePathReason::GttData,
    );
    rejected(c, r"e:\gtt backups\blobs", SavePathReason::GttData);
}

#[test]
fn windows_allows_game_folders() {
    let c = &windows();
    for path in [
        r"C:\Users\User\Documents\My Games\Game",
        r"C:\Users\User\Saved Games\Game",
        r"C:\Users\User\AppData\Roaming\Game",
        r"C:\Users\User\AppData\LocalLow\Studio\Game",
        r"C:\Program Files\Game\save",
        r"C:\Program Files (x86)\Steam\userdata\1\2",
        r"C:\ProgramData\Game",
        r"C:\Users\Public\Documents\Game",
        r"D:\Docs\Game",
        r"D:\Games\Game\saves",
        "C:/Games/Game/./saves/",
    ] {
        allowed(c, path);
    }
}

#[test]
fn windows_refuses_paths_without_a_drive_or_with_dot_dot() {
    let c = &windows();
    for path in [
        "",
        r"Games\Game",
        r"C:Games",
        r"\Games",
        r"\\server\share\Game",
        r"C:\Games\..\Windows",
        "/home/user/Game",
    ] {
        invalid(c, path);
    }
}

/// Windows drops a trailing dot or space (`Documents.` is `Documents`, `C:\ ` is `C:\`), and an
/// 8.3 short name (`DOCUME~1`) can name any folder: such a segment is refused as invalid.
#[test]
fn windows_refuses_segments_that_windows_reads_as_other_names() {
    let c = &windows();
    for path in [
        r"C:\Users\User\Documents.",
        r"C:\Users\User\Documents..\Game",
        r"C:\Users.",
        r"C:\Users. \User",
        r"C:\ ",
        r"C:\Windows \System32",
        r"C:\Users\User\DOCUME~1",
        r"C:\PROGRA~1\Game",
        r"C:\Users\USER~1\Saved Games\Game",
        r"C:\Users\User\Saved Games\LONGNA~2.DIR",
        r"C:\Games\AB12~1",
    ] {
        invalid(c, path);
        assert!(has_ambiguous_windows_segment(path), "{path}");
        assert_eq!(
            root_or_system_folder(path, &c.known),
            Err(SavePathError::Invalid),
            "{path}"
        );
    }
    // A `~` that cannot be a short name, and dots inside a name, are fine.
    for path in [
        r"C:\Games\Backup~2024 copy",
        r"C:\Games\~saves",
        r"C:\Games\save~",
        r"C:\Games\a~b",
        r"C:\Games\v1.2\saves",
        r"C:\Games\.hidden",
        r"C:\Games\SAVE~1.LONGEXT",
        "C:/Games/./saves/",
    ] {
        allowed(c, path);
        assert!(!has_ambiguous_windows_segment(path), "{path}");
    }
    // The Unix rules keep such names: Linux stores them as they are.
    allowed(&linux(), "/home/user/Games/Documents.");
    allowed(&linux(), "/home/user/Games/DOCUME~1");
}

/// A link in a parent can make a harmless text path the home folder: the resolved form is
/// checked too, against the known folders resolved in the same way.
#[cfg(unix)]
#[test]
fn the_resolved_form_is_checked_when_the_folder_exists() {
    use super::super::save_path::check_save_path_on_disk;
    let dir = super::tempdir().expect("tempdir");
    let base = std::fs::canonicalize(dir.path()).expect("canonicalize");
    let home = base.join("home");
    let documents = home.join("Documents");
    std::fs::create_dir_all(&documents).expect("mkdir");
    let data = base.join("data");
    std::fs::create_dir_all(&data).expect("mkdir");
    // `<base>/games/z:` points at `/`, as a Wine prefix's `dosdevices/z:` does.
    let games = base.join("games");
    std::fs::create_dir_all(&games).expect("mkdir");
    std::os::unix::fs::symlink("/", games.join("z:")).expect("symlink");
    std::os::unix::fs::symlink(&documents, games.join("docs")).expect("symlink");
    std::os::unix::fs::symlink(&data, games.join("data")).expect("symlink");
    std::fs::create_dir_all(games.join("real")).expect("mkdir");

    let text = |path: &std::path::Path| path.to_str().expect("utf-8").to_owned();
    let context = SavePathContext::new(
        KnownFolders {
            platform: Platform::Unix,
            home: Some(text(&home)),
            user_folders: Vec::new(),
            windows_folder: None,
            shared_folders: Vec::new(),
        },
        text(&data),
        text(&base.join("backups")),
    );
    let through_z = format!("{}/z:{}", text(&games), text(&home));
    // As text, every one of these is a harmless folder.
    for path in [
        through_z.clone(),
        text(&games.join("docs")),
        text(&games.join("data")),
    ] {
        assert_eq!(check_save_path(&path, &context), Ok(()), "{path}");
    }
    let resolved = context.with_resolved();
    for (path, reason) in [
        (through_z, SavePathReason::Home),
        (text(&games.join("docs")), SavePathReason::UserFolder),
        (text(&games.join("data")), SavePathReason::GttData),
    ] {
        assert_eq!(
            check_save_path_on_disk(&path, &resolved),
            Err(SavePathError::Rejected(reason)),
            "{path}"
        );
    }
    assert_eq!(
        check_save_path_on_disk(&text(&games.join("real")), &resolved),
        Ok(())
    );
    // A missing folder is checked as text only.
    assert_eq!(
        check_save_path_on_disk(&text(&games.join("docs").join("missing")), &resolved),
        Ok(())
    );
    // The text is still checked first.
    assert_eq!(
        check_save_path_on_disk(&text(&home), &resolved),
        Err(SavePathError::Rejected(SavePathReason::Home))
    );
}

#[test]
fn windows_shared_folders_are_known_without_the_os() {
    // The OS reported none of them: the usual names on the system drive are still refused.
    let mut c = windows();
    c.known.shared_folders.clear();
    for path in [
        r"C:\Program Files",
        r"C:\Program Files (x86)",
        r"C:\ProgramData",
        r"C:\Users\Public",
    ] {
        rejected(&c, path, SavePathReason::SharedFolder);
    }
    allowed(&c, r"D:\Program Files\Game");
}

#[test]
fn without_a_home_folder_the_other_rules_still_hold() {
    let mut c = linux();
    c.known.home = None;
    c.known.user_folders.clear();
    rejected(&c, "/", SavePathReason::Root);
    rejected(&c, "/usr/games", SavePathReason::SystemFolder);
    rejected(&c, "/mnt", SavePathReason::SharedFolder);
    rejected(
        &c,
        "/home/user/.local/share/GameplayTimeTracker",
        SavePathReason::GttData,
    );
    allowed(&c, "/home/user/Documents/Game");
}

#[test]
fn reason_codes_are_stable() {
    let codes: Vec<&str> = [
        SavePathReason::Root,
        SavePathReason::Home,
        SavePathReason::UserFolder,
        SavePathReason::SystemFolder,
        SavePathReason::SharedFolder,
        SavePathReason::WinePrefix,
        SavePathReason::GttData,
    ]
    .iter()
    .map(|r| r.as_str())
    .collect();
    assert_eq!(
        codes,
        [
            "root",
            "home",
            "user_folder",
            "system_folder",
            "shared_folder",
            "wine_prefix",
            "gtt_data"
        ]
    );
    for reason in [SavePathReason::Home, SavePathReason::GttData] {
        assert_eq!(
            serde_json::to_value(reason).unwrap_or_default(),
            reason.as_str()
        );
        assert!(!reason.message().contains('/'));
    }
}
