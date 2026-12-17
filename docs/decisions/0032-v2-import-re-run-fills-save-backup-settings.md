# 0032: The v2 import, run again, fills the save backup settings of the games it matches by `legacy_key`

**Status:** Accepted (2026-12-17)

## Context

[ADR 0027] deferred v2's save backup fields to M4: `localSavePath`, `isRemoteSaveEnabled`, `remoteSaveAfterMinutes`
and `retainSaveForDays`. A user who imported in M3 already has the games. Running the import again must fill only
the save backup settings, through the import review ([ADR 0031]), and must create no game, session or offset a second
time.

What v2 did with the fields (v2.0.0, `Entry.cs` and `Common.cs`):

- `localSavePath`: a folder, empty by default.
- `isRemoteSaveEnabled`: after a session, copy the save folder to the SFTP host. Default `false`.
- `remoteSaveAfterMinutes`: only after a session at least this long, with 5 minutes of slack. Default 60. v2 set a
  value below 0 to 0.
- `retainSaveForDays`: delete remote copies older than this. Default 30. v2 set a value below 7 to 7.

The fixtures of `crates/desktop-core/tests/fixtures/legacy/` have the defaults: `""`, `false`, 60 and 30.

## Decision

### Mapping

An entry gets a backup config only when its `localSavePath` is a non-empty string after trimming.

| v2 field                 | Config field          | Rule                                                                          |
|--------------------------|-----------------------|-------------------------------------------------------------------------------|
| `localSavePath`          | `save_path`           | The typed-path checks of [ADR 0014] and the save path check of [ADR 0028]. A path that fails drops the config, and it is listed with the reason |
| `isRemoteSaveEnabled`    | `auto_enabled`        | Missing: `false`. It now means a **local** auto snapshot; the summary says so |
| `remoteSaveAfterMinutes` | `min_session_minutes` | Missing: 60. Below 0: 0, as in v2. Above 1440: 1440                           |
| `retainSaveForDays`      | `auto_keep_days`      | Missing: 30. Below 7: 7, as in v2. Above 3650: 3650                           |

- The other fields take the defaults of [ADR 0028] and [ADR 0029]: no globs, `auto_keep_last` `null` with the rule
  `or` (so auto snapshots are kept by age only, as in v2), and no manual limits. The 5 minutes of slack are not
  kept.
- Out-of-range numbers are clamped, not dropped. v2 itself clamped the low end, and a clamped value is closer to what
  the user set than a dropped config.
- A value of the wrong JSON type in one of the three non-path fields drops the entry's config, and it is listed
  (`invalid_value`). It does not refuse the file: the file imported in M3, and these fields were not part of its
  format check then.
- **On Linux** a v2 save path is a Windows path, as `exePath` is. The config is dropped and listed (`windows_path`),
  and the game imports without it.

### New games and games that exist

- **A new game** (its `legacy_key` matches no game) gets its config together with the game, in the same transaction.
- **A game that exists** (an existing game, soft-deleted ones too, has the entry's `legacy_key`) is not created again:
  no game, session, offset, launch config, matcher or image. The import adds only the backup config, and only if the
  game has none. A game that has a config already is listed as "already set" and keeps its own. The user may have
  chosen a better folder in the new app.
- An entry skipped as a duplicate for another reason (its `exePath` matches a launch config of a game with another
  `legacy_key`) gets no config. Only the `legacy_key` ties an entry to a game.

### Review, summary and state

- The import shows the review of [ADR 0031]: the counts, the programs and addresses of new games, and the **Save
  folders** of every config it adds.
- The summary counts the configs added, the configs already set and the configs dropped (each dropped one with its
  reason). It replaces the M3 count of deferred save paths.
- The settings in `settings.json` are imported again by the M3 rules: a theme whose name exists is skipped, a stored
  SGDB key is kept.
- `legacy.imported_at` is set to the time of the new import.
- The library banner stays hidden after the first import. The re-run starts from Settings → Data
  (**Import from Gameplay Time Tracker 2…**). The text there says that running it again adds the save backup
  settings and nothing else for games that are already imported.

## Consequences

- A user who imported in M3 gets v2's save folders by running the import again, after a native review of the folders.
- Nothing counts twice: the re-run cannot add playtime to a game it matches.
- A save folder that v2 accepted and the new app refuses (the user's `Documents` itself, a network share) is not
  imported. The summary says why, and the user picks a narrower folder.
- On Linux no save path is imported. A user who moved from Windows sets the folders by hand.

[ADR 0014]: 0014-file-paths-from-native-pickers.md
[ADR 0027]: 0027-v2-importer-in-m3.md
[ADR 0028]: 0028-save-snapshots-and-restore.md
[ADR 0029]: 0029-retention-and-blob-garbage-collection.md
[ADR 0031]: 0031-export-format-version-2-and-the-import-review.md
