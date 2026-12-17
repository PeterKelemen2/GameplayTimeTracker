# 0027: The v2 importer in M3: no save paths, no images, checked paths, and a library banner instead of a wizard

**Status:** Accepted (2026-12-16)

## Context

[legacy-import.md](../legacy-import.md) describes the v2.0.0 importer ([ADR 0009]). It was written before the
security rules of M1 and M2 and before the M3 plan. Some of it cannot be built in M3 as written:

- It maps v2's save backup fields to `game_backup_config`, a table that M4 adds. Save paths also need the M4 import
  review: an exact restore into a wrong path empties it.
- It copies `iconPath` and `heroPath` files into the image store. Those are paths from a file, and reading them is a
  file read that no native pick approved ([ADR 0014]).
- It imports `exePath` as a launch config with no check. A typed path gets text checks, and a UNC path makes Windows
  connect to another host ([ADR 0014]).
- It writes the SGDB key into the credential store, and could replace a key the user stored in the new app.
- It maps `Quick Add` to `games.quick_add`. The new add flow has no edit step, so the setting has nothing to do.
- It offers the import in a first-run wizard. The app has no wizard.
- It finds the files on Windows only, and on Linux lets the user "choose the files by hand".

## Decision

### What M3 imports differently

1. **Save backup fields are deferred.** `localSavePath`, `isRemoteSaveEnabled`, `remoteSaveAfterMinutes` and
   `retainSaveForDays` are not imported in M3. The summary says so and counts the games that had a save path. In M4,
   running the import again matches each entry to its game by `legacy_key` and fills only the save backup config,
   through the M4 import review. It creates no game, session or offset a second time.
2. **No images.** `iconPath` and `heroPath` are ignored, and no image file is read or copied. Each new game gets its
   images from the asset pipeline in the background, as after **Add game** ([ADR 0020]): SGDB when a key is stored,
   else the default images. The local icon of the program is read only once its launch config is confirmed
   ([ADR 0018]).
3. **`exePath` gets the typed-path checks** of [ADR 0014]: absolute, no UNC or device path, no `:` after the drive,
   ends in `.exe`, no control or Unicode format characters. A path that fails is dropped and listed; the game still
   imports, with no launch config. The `exe_name` matcher comes from the path's file name when that name passes the
   matcher checks, so a game on a network share is still tracked. `arguments` get the checks of
   `launch_configs_create`; if they fail, the launch config is dropped (not imported without its arguments, which
   would start the program differently) and listed, and the matcher stays.
   Every imported launch config is **unconfirmed** (no `confirmed_hash`), so the first Play of each game asks once in
   the native dialog.
   On Linux, `exePath` is always a Windows path, which could not start there. The importer creates no launch config
   on Linux, only the `exe_name` matcher (a Wine or Proton process of the game matches it). The file name is taken
   with Windows path rules, in a pure function that runs on both platforms.
4. **The SGDB key** is imported only if no key is stored yet, after the format check of `secrets_sgdb_key_set`
   (1 to 128 ASCII letters and digits, trimmed). The summary says whether it was imported, skipped because a key
   exists, or refused. The key never reaches the page, a log or the summary.
5. **`Quick Add` is dropped**, like `Saving Frequency`. `games.quick_add` does not exist.
6. **`Start with System`** maps to `startup.launch_on_login` only when the files come from the default location on
   Windows: it is a choice about this PC. From a picked folder (another PC's copy, or Linux) it is skipped and listed.

### Where the files come from

- **Default location (Windows only).** `<Documents>\Gameplay Time Tracker\`, with `Documents` from the Known Folders
  API. The OS gives this path, not the page, so it is trusted like a picked one.
- **A folder picker, on both platforms.** `legacy_import_via_picker` opens a native folder picker from Rust
  ([ADR 0014]). The user picks the folder that holds `data.json` and `settings.json`. On Windows the picker starts in
  the default location. A folder, not two file picks: the two files belong together, and one pick cannot mix them up.
- A picked folder that is itself a link (a symbolic link, or on Windows a junction or another reparse point) is
  refused with `validation.invalid` (field `folder`): it could point at a network share.
- The core opens only `data.json` and `settings.json` in that folder, refuses anything that is not a regular file
  (no symlink is followed on Unix), and reads at most **16 MiB** + 1 byte of each. A v2 `data.json` with a thousand
  games is about 1 MiB. A larger file is refused with `legacy.too_large`. A missing `settings.json` skips the settings,
  as an invalid one does.
- Memory stays near the file size. The entries of `data.json` are counted before any is built, and the count stops at
  the limit + 1. `settings.json` is read into the keys the importer uses only; every other key is skipped while it is
  read, never kept. A value is built only from a short scalar, and `"Theme List"` stops at 10 000 entries (more is not
  the v2.0.0 format).
- Strict parsing and the v2.0.0 format check stay as legacy-import.md describes them. Values outside the cloud's
  bounds do not fail the file: an entry with `TotalPlay` over 100 000 h is skipped and listed; an entry whose last
  session is longer than 7 days, starts before 2000-01-01 or ends after the time of the import (no
  window into the future: a tracked session of the new game could overlap it, [ADR 0025]) gets no session,
  and all of `TotalPlay` goes into `imported_seconds`, as for the other cases where no session is created.

### Confirmation, backup, transaction

As for the JSON import ([ADR 0024]): the core parses and validates everything, shows a native confirmation from Rust
with the counts (games, total playtime, skipped duplicates, dropped paths, themes, whether the key is imported), makes
a pre-import database backup ([ADR 0026]), and writes everything in one transaction, with `legacy.imported_at` as its
last write. After the commit it emits `games-changed`, `settings-changed` and, if the import pinned a theme,
`theme-changed`.

### Offering the import without a wizard

- `legacy_detect()` looks at the default location (Windows only; on Linux it always reports nothing). It writes
  nothing. The library calls it on every load, so it reads `legacy.imported_at` and `legacy.offer_dismissed_at` first:
  when either is set, the offer never shows, and it returns `show_offer: false` with no counts, without reading the
  files. Otherwise it returns `null` when `data.json` is not there. If it is, the result says whether `data.json` is in
  the v2.0.0 format, the number of games and the total playtime (from a bounded parse of `data.json`), whether
  `settings.json` is there, `imported_at`, `offer_dismissed_at` and `show_offer`.
- When the files are found, `legacy.imported_at` is unset and the offer was not dismissed, the **library shows a
  banner** that says how many games and how much playtime were found, with **Import…** and **Not now**. When
  `data.json` is not in the v2.0.0 format, the banner says so, and **Import…** shows what to do.
  **Import…** calls `legacy_import_detected()`. **Not now** calls `legacy_offer_dismiss()`, which stores
  `legacy.offer_dismissed_at`.
- `legacy.imported_at` and `legacy.offer_dismissed_at` are internal state in `application_settings`. They are not in
  the settings registry: `settings_get_all` does not return them, `settings_set` refuses them as unknown keys, and the
  export leaves them out.
- Settings → Data always has **Import from Gameplay Time Tracker 2…** (the folder picker), so the import can run by
  hand at any time.

### The old Startup shortcut

v2 started itself at login through `Startup\Gameplay Time Tracker.lnk`. Left in place, it starts the old app next to
the new one. The importer offers to delete it, **on Windows only**:

- After a successful import, if the Startup folder (Known Folders API) holds a regular file named exactly
  `Gameplay Time Tracker.lnk`, the core asks in a second native dialog: "Delete the shortcut that starts Gameplay Time
  Tracker 2 at login?" with **Delete** and **Keep**. Only **Delete** deletes it.
- The core builds the path itself and never follows a reparse point. The page cannot trigger the dialog on its own;
  it comes only at the end of an import.
- The import commands hold the shell's one native-dialog slot from start to end (the picker, the confirmation and
  this dialog). While a picker, a launch confirmation or the JSON import confirmation is open, an import command is
  `declined` without a dialog, and the reverse.
- The old app itself stays installed; the summary says the user can uninstall it.

### Duplicates and overlaps

- Duplicates are skipped as legacy-import.md says: an existing game with the same `legacy_key`, or an existing
  launch config with the same `target_key` as the entry's `exePath`. On Linux, where no launch config is created,
  only the `legacy_key` counts.
- **The imported last session cannot overlap an existing session.** It always belongs to a game that this import
  creates, and a new game has no sessions. The rule for that case is still fixed, for a later importer that adds to an
  existing game: such a session is not created, and its length is added to `imported_seconds` instead. The total stays
  `TotalPlay`, the day chart shows no time twice, and only the session's date is lost.

## Consequences

- An M3 import gives each v2 game its name, launch config (when the path passes the checks), matcher, total playtime
  and last session, the themes and the settings. Save backup settings arrive with M4.
- Games come without their v2 icons. Users with an SGDB key get SGDB images at once; others see the default images
  until they confirm the first Play and refresh, or set an image. This is the price of not reading paths from a file.
- The first Play of every imported game asks once. That is the rule for any launch config the user did not pick in
  the new app.
- A user on Linux imports a copied folder through the picker, the same way as a Windows user whose files moved.
- The importer stays a single step: there is no wizard to build, and the banner disappears for good after an import
  or a dismissal.

[ADR 0009]: 0009-legacy-import-v2-only-with-last-session.md
[ADR 0014]: 0014-file-paths-from-native-pickers.md
[ADR 0018]: 0018-launch-confirmations.md
[ADR 0020]: 0020-sgdb-images-and-game-identity.md
[ADR 0024]: 0024-export-format-and-import-safety-in-m3.md
[ADR 0025]: 0025-manual-sessions-and-session-deletion.md
[ADR 0026]: 0026-database-backup.md
