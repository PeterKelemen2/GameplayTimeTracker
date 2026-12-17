# Importing data from v2.0.0

The new desktop app imports data from the old WPF app's last release, v2.0.0, once ([ADR 0009]). The old app ran
only on Windows, so the importer finds the files on its own only on Windows. On both platforms, the user can import by
choosing the folder that holds the files, for example a folder copied from a Windows install.

The importer imports less than this page once described: no image files, and only launch and save paths that pass
the checks of the new app. [ADR 0027] records the M3 differences. M4 adds the save backup settings, and a second run
that fills them for games that are already imported ([ADR 0032]).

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
- the other fields that the importer reads have v2's types when they are present: `lastPlay` three non-negative
  integers, `lastPlayDate`, `arguments` and `localSavePath` strings (each may be missing or `null`)

An empty `data.json` has no games, as in v2. Fields that the importer does not read (`iconPath`, `playtimeHistory`,
…) are skipped without being read into memory. v2 writes minutes and seconds below 60; a larger value still counts
as what it says (`[1, 90, 0]` is 2.5 hours). The importer takes at most 10 000 entries.

If the file does not match, the importer imports nothing and shows: "This data was not created by Gameplay Time
Tracker 2.0.0. Download v2.0.0 from the releases page, open it once so it converts your data, then run the import
again." The message names the v2.0.0 release (error `legacy.unsupported_version`, with `release_url` in the
details). The page shows the address as text, and a button that opens the release page in the browser through
`links_open("release_v2")`. The page sends only that ID; Rust holds the address ([ADR 0033]). It never makes a link
from the details. A `data.json` that is not
valid JSON is `legacy.damaged`, one larger than 16 MiB or with more entries is `legacy.too_large`, one that is not a
regular file is `legacy.file_rejected`, and a folder without it is `legacy.not_found`.

If `settings.json` does not match the v2.0.0 format (for example, it has no `"Theme List"` array), is not valid JSON,
is too large or is missing, the importer skips the settings, imports the games anyway, and says so in the summary.
Within a valid file, each setting is checked on its own: a value of the wrong type is skipped and listed. The importer
keeps only the keys it reads; any other key is skipped while the file is read, whatever it holds.

If users ask for 1.x support later, it can be a separate web page that converts the old files, so the desktop app
never has to carry it (see the [roadmap backlog](roadmap.md#backlog)).

## Detection

On Windows, `legacy_detect` looks for `%USERPROFILE%\Documents\Gameplay Time Tracker\data.json` and
`settings.json`. The folder name is the old assembly name, `Gameplay Time Tracker`, with spaces. The importer resolves
`Documents` through the Known Folders API, because users can move that folder. The OS gives this location, not the
page, so the importer trusts it like a picked folder. On Linux, `legacy_detect` finds nothing.

If the files are found, the import has not run and the offer was not dismissed, the library shows a banner with how
many games and how much total playtime it found, and **Import…** and **Not now**. There is no first-run wizard.
**Not now** records `legacy.offer_dismissed_at` and the banner does not come back.

Settings → Data always has **Import from Gameplay Time Tracker 2…**. It opens a native **folder** picker from Rust, on
both platforms ([ADR 0014]); on Windows it starts in the default location. The user picks the folder that holds
`data.json` and `settings.json`. The core opens only those two names in it, refuses anything that is not a regular
file (a symbolic link or junction is refused, not followed; another reparse point, such as a OneDrive placeholder,
is a plain file), and reads at most 16 MiB of each. The picked folder's
path gets the text checks of [ADR 0014] first, so a network (UNC) path is refused on Windows. A picked folder that is
itself a link (a symbolic link, or a junction on Windows) is refused too.

`legacy_detect` returns `null` on Linux and when the default location has no `data.json`. Otherwise it returns
whether `data.json` is in the v2.0.0 format, the number of games and their total playtime, whether `settings.json` is
there, `imported_at`, `offer_dismissed_at`, and `show_offer` (no import ran and the offer was not dismissed). After an
import or **Not now** the offer never shows, so `legacy_detect` reads no file then: it returns `show_offer: false` with
no counts. The import commands return the summary (`imported`) or `declined`; the picker
command returns `null` when the user cancels the picker. One import runs at a time, and no other native dialog (a
picker or a confirmation) opens while it runs: a command that would open one gets its "nothing happened" result.

Before it writes anything, the importer shows the native import review ([ADR 0031]), titled "Import Gameplay Time
Tracker 2 data?", with the buttons **Import** and **Cancel**. It shows the counts, then each program with its
arguments and each save folder that the import adds. It shows no game name. Only **Import** goes on. Then it makes a
pre-import database backup
([desktop.md § Export, import and database backup](architecture/desktop.md#export-import-and-database-backup)) and
imports in one transaction.

The importer only reads the old files. It never changes, moves or deletes them. It records the time of the import in
`application_settings` (`legacy.imported_at`, internal state that is not a setting) and does not offer the import
again. The user can still run it by hand, and a second run sets `legacy.imported_at` again.

## `data.json` → games

`data.json` is a JSON array of entries.

| v2 field                  | Target                                                    | Notes                                                                                                  |
|---------------------------|-----------------------------------------------------------|--------------------------------------------------------------------------------------------------------|
| `gameName`                | `game.name`                                               | Trimmed                                                                                                |
| `exePath`                 | `game_launch_config` (`kind = executable`, `is_default`)  | Windows only. Gets the typed-path checks of [ADR 0014]; a path that fails is dropped and listed, and the game imports with no launch config. The core never looks at the file, so a missing program imports as it is; Play then offers **Locate…** ([desktop.md § Missing executable](architecture/desktop.md#missing-executable)). Never confirmed: the first Play asks ([ADR 0018]) |
| `exePath` (file name)     | `game_processes` (`exe_name` = file name with extension)  | v2 matched `ProcessName`, the file name without `.exe`. The new matcher compares the full file name. Taken by Windows path rules on both platforms, and kept when the path itself was dropped |
| `arguments`               | `game_launch_config.launch_arguments`                     | Gets the checks of `launch_configs_create`. If they fail, the launch config is dropped and listed      |
| `TotalPlay` `[h, m, s]`   | the last session plus `game.imported_seconds`             | See [Playtime](#playtime). The key is literally `TotalPlay`, because the field has no `JsonPropertyName`. |
| `lastPlay` `[h, m, s]`, `lastPlayDate` | one `game_session` row                       | See [Playtime](#playtime)                                                                              |
| `totalTime`, `lastPlayedTime` (doubles) | ignored                                     | Older fields that v2.0.0 still writes. `TotalPlay` and `lastPlay` replace them.                      |
| `iconPath`, `heroPath`    | ignored                                                   | No image file is read or copied. The asset pipeline gets the images, as for a new game ([ADR 0020]): SGDB with a stored key, the program's icon once its launch config is confirmed |
| `localSavePath`           | `game_backup_config.save_path`                            | Windows only. Trimmed; no config row if it is empty. Gets the typed-path checks of [ADR 0014] and the save path check of [ADR 0028], on the text and, when the folder exists, on its resolved form; a path that fails drops the config and is listed, and the game imports without it. Shown in the import review |
| `isRemoteSaveEnabled`     | `game_backup_config.auto_enabled`                         | Missing: `false`. Now means *local* auto backup. The summary says so                                    |
| `remoteSaveAfterMinutes`  | `game_backup_config.min_session_minutes`                  | Missing: 60. Clamped to 0–1440 (v2 itself set a value below 0 to 0). v2's 5 minutes of slack are not kept |
| `retainSaveForDays`       | `game_backup_config.auto_keep_days`                       | Missing: 30. Clamped to 7–3650 (v2 itself set a value below 7 to 7). `auto_keep_last` stays empty and the rule is `or`, so the old behavior is unchanged |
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
  - `lastPlayDate` exactly as written in the file: the JSON string, decoded (v2 writes `+` as `\u002B`), or an empty
    string when it is missing or `null`

  The raw `lastPlayDate` string is used, not the parsed time. A value with no UTC offset is read as local time, and
  would give a different key on two PCs in different time zones. In a DST gap the later time is taken, in a fold the
  earlier one. A value that is not a date as .NET writes it (`YYYY-MM-DDTHH:MM:SS`, an optional fraction of up to 9
  digits, an optional `Z` or `±HH:MM`) gives no session.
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
- the session would break the cloud's bounds ([sync.md § Sessions](architecture/sync.md#sessions)): longer than
  7 days, or starting before 2000-01-01
- the session would end after the time of the import. The cloud allows 5 minutes into the future, but the new game
  gets a matcher, and a tracked session that starts right after the import must not overlap the imported one
  ([ADR 0025]). The importer reads this time from the same clock as the tracker and manual sessions
- a session with the same ID exists already. This is a safety check, and it should not happen

An entry whose `TotalPlay` is over 100 000 h (the cloud's limit for an offset) is skipped and reported. So is an
entry whose name is empty or holds control, bidi or line-separator characters after trimming; a name longer than
200 characters is cut.

**Duplicates.** The importer skips an entry and reports it when an existing game has the same `legacy_key`, or when
the entry's `exePath` matches an existing launch config. Running the import twice therefore does not double playtime.
On Linux, where no launch config is created, only the `legacy_key` counts. A game that was deleted keeps its key, so
its entry is skipped too. Within one file, a later entry with the same key or the same program as an earlier one is
skipped. An entry skipped for its `legacy_key` can still add a save backup config to its game
([Running the import again](#running-the-import-again)).

**The `exe_name` matcher** is the file name of `exePath` by Windows rules. It is made only when the name ends in
`.exe`, has no `:` (an alternate data stream) or reserved character, and passes the matcher check unchanged. A path
that fails the typed-path checks for another reason (a UNC, device or relative path) keeps its matcher.

**Overlaps.** The imported session belongs to a game that the import creates, so it never overlaps an existing
session. If a later importer adds to an existing game, an overlapping last session is not created and its length goes
into `imported_seconds` instead, so the total stays `TotalPlay` ([ADR 0027]).

### Running the import again

A user who imported in M3 has the games but no save backup settings. Running the import again (Settings → Data,
**Import from Gameplay Time Tracker 2…**; the library banner does not come back) fills them ([ADR 0032]):

- An entry whose `legacy_key` belongs to an existing game, a soft-deleted one too, creates no game, session, offset,
  launch config, matcher or image. It adds the save backup config only when the game has none yet; a game with a
  config is listed as "already set" and keeps it.
- An entry skipped because its `exePath` matches another game's launch config adds nothing.
- New entries import as on the first run, with their configs.
- A value of the wrong JSON type in `isRemoteSaveEnabled`, `remoteSaveAfterMinutes` or `retainSaveForDays` drops
  that entry's config and lists it (`invalid_value`). A number that is not whole, such as `60.5`, has the wrong type
  too. The file is not refused, as M3 accepted it.
- On Linux every save path is dropped and listed, because it is a Windows path.
- The review lists every save folder that the run adds. The summary counts the configs added, already set and
  dropped, each dropped one with its reason.
- The write checks the duplicates again. A program or save folder that it would add and that the review did not show
  (the library changed while the dialog was open) is left out: the game comes without its launch config (path issue
  `not_reviewed`), or the config is dropped with the reason `not_reviewed`.

## `settings.json` → settings and themes

| v2 key                         | Target                                    | Notes                                                                 |
|--------------------------------|-------------------------------------------|-----------------------------------------------------------------------|
| `Start with System`            | `startup.launch_on_login`                 | Only from the default location on Windows; skipped from a picked folder. After the import, on Windows, a native dialog offers to delete the old `Startup\Gameplay Time Tracker.lnk`, which would otherwise start the old app |
| `SteamGridDB API key`          | OS credential store                       | Only if no key is stored yet, and only after the format check of `secrets_sgdb_key_set`. Never written to the database, a log or the summary |
| `Dont Show API Key prompt`     | dropped                                   |                                                                       |
| `Prefer SteamGridDB Image`     | `assets.prefer_sgdb`                      |                                                                       |
| `Quick Add`                    | dropped                                   | The add flow has no edit step, so the setting has nothing to do       |
| `Performance Mode`             | `ui.reduced_motion`                       |                                                                       |
| `Backup On Exit`               | `data.backup_db_on_exit`                  |                                                                       |
| `Display Type`                 | `ui.layout`                               | Serialized as a number: `0` horizontal, `1` vertical, `2` compact      |
| `Saving Frequency`             | dropped                                   | Every change is now written as it happens                             |
| `Remote Saving Enabled`, `Remote Machine` | **not imported**               | The SFTP remote is replaced by GTT Cloud. The importer never copies the stored password; the summary tells the user it was left behind in `settings.json`. |
| `Theme List`                   | one `theme_profile` per theme             | Themes named `Dark` or `Light` are imported as `Dark (v2)` and `Light (v2)`, so they do not clash with the built-in themes. `Pink` keeps its name ([ADR 0017]) |
| `Current Theme`                | `local_users.active_theme_profile_id`     | Matched by `Theme Name` among the themes this import created. This pins the theme and ends System mode |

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

The short forms `#RGB` and `#ARGB` are written out. A value that is not a WPF hex color (a named color such as `Red`,
or any other text) takes the built-in value, and the summary counts it. A theme whose name is taken (by an earlier
import or by one of the user's themes) is skipped and listed; a name that fails the theme name checks too, and so does
a theme with no `Colors` object. The user has at most 500 custom themes, so later themes are skipped and listed
(`too_many`). A `"Theme List"` of more than 10 000 entries is not the v2.0.0 format.

New tokens with no v2 equivalent take their values from the built-in theme with the same color scheme: `Light` for a
theme with a light background, `Dark` otherwise ([desktop.md § Themes](architecture/desktop.md#themes)).

## Testing

The fixtures in `crates/desktop-core/tests/fixtures/legacy/` are invented files in the form that v2.0.0 writes
(`System.Text.Json` with its defaults: `TotalPlay` is the one key with no name, and `+` is written as `\u002B`). They
hold no real user data. Each folder is one case, with a `data.json` and sometimes a `settings.json`. The tests are in
`crates/desktop-core/src/legacy/tests/`. A test builds a hostile file in code when a fixture would be too large.

| Fixture                | What it holds                                                                                |
|------------------------|----------------------------------------------------------------------------------------------|
| `ordinary`             | Three games, and a `settings.json` with themes, a current theme, an SGDB key and settings    |
| `edges`                | Playtime edges: no last session, a last session longer than the total, no date, the default date, a date in the future or before 2000, an 8-day session, minutes over 60, 100 000 h and one hour more, an overflowing `TotalPlay`, text that is no date, an empty `exePath` |
| `no-offset`            | A `lastPlayDate` with no UTC offset, imported under two time zones                           |
| `hostile-paths`        | An `exePath` that is a UNC, device, relative, `..`, stream, bidi or non-`.exe` path, `arguments` with a line break, bad names, duplicates |
| `hostile`              | One small file for each way to break the format, such as truncated, wrong types, negative values, deep nesting |
| `empty`, `empty-array` | An empty file and `[]`: no games, as in v2                                                   |
| `v1`                   | The v1 form: imports nothing and shows the "download v2.0.0" message                         |
| `bad-settings`         | A `settings.json` in another format: the games still import                                  |
| `hostile-settings`     | A `settings.json` with wrong types, a bad SGDB key, bad theme names and bad colors           |
| `save-paths`           | The four save fields: clamped values, a padded path, a broad folder, a network path, a wrong type, a number that is not whole, an empty path and the missing fields |

The tests also cover, among others:

- the size limit (16 MiB is read, one more byte is refused), a folder, a link and a FIFO in place of a file, a picked
  folder that is relative or a link, and an oversized `settings.json` (skipped; the games still import)
- the same file imported twice, a deleted imported game, and a game that already starts the same program: nothing is
  imported twice
- a stored SGDB key is kept, and a key is imported when none is stored
- `Start with System` from the default location and from a picked folder
- no image is read, copied or referenced, and every launch config is unconfirmed
- on Linux rules, no launch config is made and the matcher stays
- the pre-import backup, and `legacy.imported_at`
- save paths: the mapping and clamping of the four fields, a path that fails the save path check, a Linux run that
  drops every path, and a second run that adds configs only to games that have none and creates nothing else
- the detection: the offer, **Not now**, and a hidden offer that reads no file
- the memory use of a huge unused key in `settings.json` (Linux only)

The rules for launch configs run with both platforms' rules on every platform. The code that finds v2's folders and
Startup shortcut through the Known Folders API (Windows only) is small, and CI is the only place that builds it.

[ADR 0009]: decisions/0009-legacy-import-v2-only-with-last-session.md
[ADR 0010]: decisions/0010-rankings-count-every-source.md
[ADR 0014]: decisions/0014-file-paths-from-native-pickers.md
[ADR 0017]: decisions/0017-built-in-dark-and-light-themes.md
[ADR 0018]: decisions/0018-launch-confirmations.md
[ADR 0020]: decisions/0020-sgdb-images-and-game-identity.md
[ADR 0025]: decisions/0025-manual-sessions-and-session-deletion.md
[ADR 0027]: decisions/0027-v2-importer-in-m3.md
[ADR 0028]: decisions/0028-save-snapshots-and-restore.md
[ADR 0031]: decisions/0031-export-format-version-2-and-the-import-review.md
[ADR 0032]: decisions/0032-v2-import-re-run-fills-save-backup-settings.md
[ADR 0033]: decisions/0033-external-links-through-fixed-link-ids.md
