# Importing data from v2.0.0

The new desktop app imports data from the old WPF app's last release, v2.0.0, once ([ADR 0009]). The old app ran
only on Windows, so the importer runs only on Windows by default. On Linux, the user can import by choosing the files
by hand, for example files copied from a Windows install.

## Supported versions

Only data written by **v2.0.0** is supported. As of December 2026, the GitHub release downloads are:

| Release(s)       | Published       | Downloads |
|------------------|-----------------|-----------|
| v2.0.0           | 2025-02-17      | 1152      |
| v1.3.5           | 2024-12-26      | 46        |
| v1.0.0 – v1.3.4  | 2024-12-06 – 25 | 42 in total, 9 or fewer each |

GitHub does not record when a release was last downloaded, only the total count. Every 1.x release is about two
years old, and v2.0.0 replaced them all within two months. Supporting the three 1.x playtime formats (minutes,
hours, and an undetectable mix in v1.3.1) is not worth it for so few users.

The importer does not try to recognize 1.x data. It only checks whether `data.json` matches the v2.0.0 format:

- the file is a JSON array
- every entry has a string `gameName`, a string `exePath`, and a `TotalPlay` array of exactly three non-negative
  integers

If the file does not match, the importer imports nothing and shows: "This data was not created by Gameplay Time
Tracker 2.0.0. Download v2.0.0 from the releases page, open it once so it converts your data, then run the import
again." The message links to the v2.0.0 release.

If `settings.json` does not match the v2.0.0 format (for example, it has no `"Theme List"` array), the importer skips
the settings, imports the games anyway, and says so in the summary.

If users ask for 1.x support later, it can be a separate web page that converts the old files, so the desktop app
never has to carry it (see the [roadmap backlog](roadmap.md#backlog)).

## Detection

On first run, and whenever the user starts it from Settings → Data, the importer looks for
`%USERPROFILE%\Documents\Gameplay Time Tracker\data.json` and `settings.json`. The folder name is the old assembly
name, `Gameplay Time Tracker`, with spaces. The importer resolves `Documents` through the Known Folders API, because
users can move that folder.

If the files are found, the first-run wizard offers the import and shows how many games and how much total playtime
it found.

The importer only reads the old files. It never changes, moves or deletes them. It records the time of the import in
`application_settings` (`legacy.imported_at`) and does not offer the import again. The user can still run it by hand.

## `data.json` → games

`data.json` is a JSON array of entries.

| v2 field                  | Target                                                    | Notes                                                                                                  |
|---------------------------|-----------------------------------------------------------|--------------------------------------------------------------------------------------------------------|
| `gameName`                | `game.name`                                               | Trimmed                                                                                                |
| `exePath`                 | `game_launch_config` (`kind = executable`, `is_default`)  | Imported even if the file is missing; the UI then marks the game as not launchable                      |
| `exePath` (file name)     | `game_processes` (`exe_name` = file name with extension)  | v2 matched `ProcessName`, the file name without `.exe`. The new matcher compares the full file name.    |
| `arguments`               | `game_launch_config.launch_arguments`                     |                                                                                                        |
| `TotalPlay` `[h, m, s]`   | the last session plus `game.imported_seconds`             | See [Playtime](#playtime). The key is literally `TotalPlay`, because the field has no `JsonPropertyName`. |
| `lastPlay` `[h, m, s]`, `lastPlayDate` | one `game_session` row                       | See [Playtime](#playtime)                                                                              |
| `totalTime`, `lastPlayedTime` (doubles) | ignored                                     | Older fields that v2.0.0 still writes. `TotalPlay` and `lastPlay` replace them.                      |
| `iconPath`, `heroPath`    | copied into `images/<game_id>/`                           | Skipped when the value is the bundled `Assets/Default*.png`. If the file is missing, the importer regenerates the image from the executable or SGDB. |
| `localSavePath`           | `game_backup_config.save_path`                            | No config row is created if the value is empty                                                         |
| `isRemoteSaveEnabled`     | `game_backup_config.auto_enabled`                         | Now means *local* auto backup. The UI says so in the import summary.                                   |
| `remoteSaveAfterMinutes`  | `game_backup_config.min_session_minutes`                  |                                                                                                        |
| `retainSaveForDays`       | `game_backup_config.auto_keep_days`                       | `auto_keep_last` stays empty, so the old behavior is unchanged                                        |
| `playtimeHistory`         | dropped                                                   | At most 7 daily totals with no times. They are already counted in `TotalPlay`.                         |

### Playtime

The last session is real data, with a known duration and a known time, so the importer stores it as a real session:

- `ended_at = lastPlayDate` and `started_at = lastPlayDate − lastPlay`, with `source = 'imported'`. The session
  appears in daily charts like any other.
- `game.imported_seconds = TotalPlay − lastPlay`. The last session is already a session row, so it is subtracted from
  the offset. Otherwise it would count twice.

v2 set `lastPlayDate` both when a game started and when it stopped, and saved after each stop. The value is therefore
normally the session's end. If v2 was closed while the game was still running, it is the start, and the imported
session is shifted earlier by its own length. The importer cannot detect this case and accepts the small error.

`lastPlayDate` is written with a UTC offset. If a value has no offset, the importer reads it as local time on the
importing PC.

### Stable IDs

The same `data.json` can be imported on more than one PC, for example when a user copies it to a Linux machine. Its
playtime must still count only once in the cloud ([ADR 0010]). The importer therefore derives IDs from the v2 entry
instead of making random ones:

- `legacy_key = UUIDv5(GTT_LEGACY_NAMESPACE, name)`. `GTT_LEGACY_NAMESPACE` is a fixed UUID in the code. `name` joins
  these values with `\n`:
  - `gameName`, trimmed
  - `TotalPlay` in seconds
  - `lastPlay` in seconds
  - `lastPlayDate` exactly as written in the file

  The raw `lastPlayDate` string is used, not the parsed time. A value with no UTC offset is read as local time, and
  would give a different key on two PCs in different time zones.
- The game stores the key in `game.legacy_key`.
- The imported session's ID is `UUIDv5(legacy_key, "last-session")`. The ID of the session is also its
  `local_session_id` in sync.

The cloud deduplicates imported sessions and offsets by these IDs, per user and not per device
([sync.md § Sessions](architecture/sync.md#sessions)). Two v2 installs with different data still give different keys,
so their playtime adds up.

The importer creates no session, and puts all of `TotalPlay` into `imported_seconds`, when any of these is true:

- `lastPlay` is `[0, 0, 0]`
- `lastPlayDate` is missing or `0001-01-01` (the .NET default value)
- `lastPlay` is longer than `TotalPlay`, which means the data is inconsistent

**Duplicates.** The importer skips an entry and reports it when an existing game has the same `legacy_key`, or when
the entry's `exePath` matches an existing launch config. Running the import twice therefore does not double playtime.

## `settings.json` → settings and themes

| v2 key                         | Target                                    | Notes                                                                 |
|--------------------------------|-------------------------------------------|-----------------------------------------------------------------------|
| `Start with System`            | `startup.launch_on_login`                 | The importer also offers to delete the old `Startup\Gameplay Time Tracker.lnk`, which would otherwise start the old app |
| `SteamGridDB API key`          | OS credential store                       | Never written to the database                                         |
| `Dont Show API Key prompt`     | dropped                                   |                                                                       |
| `Prefer SteamGridDB Image`     | `assets.prefer_sgdb`                      |                                                                       |
| `Quick Add`                    | `games.quick_add`                         |                                                                       |
| `Performance Mode`             | `ui.reduced_motion`                       |                                                                       |
| `Backup On Exit`               | `data.backup_db_on_exit`                  |                                                                       |
| `Display Type`                 | `ui.layout`                               | Serialized as a number: `0` horizontal, `1` vertical, `2` compact      |
| `Saving Frequency`             | dropped                                   | Every change is now written as it happens                             |
| `Remote Saving Enabled`, `Remote Machine` | **not imported**               | The SFTP remote is replaced by GTT Cloud. The importer never copies the stored password; the summary tells the user it was left behind in `settings.json`. |
| `Theme List`                   | one `theme_profile` per theme             | Themes named `Dark` or `Light` are imported as `Dark (v2)` and `Light (v2)`, so they do not clash with the built-in themes. `Pink` keeps its name ([ADR 0017]) |
| `Current Theme`                | `local_users.active_theme_profile_id`     | Matched by `Theme Name`. This pins the theme and ends System mode     |

### Theme colors

v2 stores colors in WPF format: `#RRGGBB` or `#AARRGGBB`, with alpha first. CSS uses `#RRGGBBAA`, with alpha last.
The importer must move the alpha byte from the front to the back.

| v2 color key      | New token        |
|-------------------|------------------|
| `Background`      | `background`     |
| `Card 1`          | `cardStart`      |
| `Card 2`          | `cardEnd`        |
| `Progress Bar 1`  | `progressStart`  |
| `Progress Bar 2`  | `progressEnd`    |
| `Font`            | `text`           |
| `Running`         | `running`        |
| `Footer`          | `footer`         |
| `Footer Font`     | `footerText`     |
| `Button`          | `button`         |
| `Positive Button` | `buttonPositive` |
| `Negative Button` | `buttonNegative` |
| `Shadow`          | `shadow`         |
| `Transparent`     | dropped          |

New tokens with no v2 equivalent take their values from the built-in theme with the same color scheme: `Light` for a
theme with a light background, `Dark` otherwise ([desktop.md § Themes](architecture/desktop.md#themes)).

## Testing

Keep anonymized real v2.0.0 `data.json` and `settings.json` files in `crates/desktop-core/tests/fixtures/legacy/`,
and test the importer against each of them. The fixtures should include:

- an empty file
- an ordinary v2.0.0 file
- an entry with `lastPlay` set to `[0, 0, 0]`
- an entry where `lastPlay` is longer than `TotalPlay`
- an entry whose `lastPlayDate` has no UTC offset
- custom themes
- an entry with a missing `exePath`
- the same file imported twice, and a copy with a `lastPlayDate` that has no UTC offset imported under two time
  zones, both of which must give the same `legacy_key`
- a `data.json` with no `TotalPlay`, to test the "download v2.0.0" message
- a `settings.json` that does not match the v2.0.0 format, to test that the games still import

[ADR 0009]: decisions/0009-legacy-import-v2-only-with-last-session.md
[ADR 0010]: decisions/0010-rankings-count-every-source.md
[ADR 0017]: decisions/0017-built-in-dark-and-light-themes.md
