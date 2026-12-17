# 0031: Export format version 2 carries save backup configs, and every import shows a native review of what it would run or write

**Status:** Accepted (2026-12-17)

## Context

[ADR 0024] defined export format version 1 with an empty `backup_configs` array, and planned version 2 for M4, so that
an M3 build refuses a file with save paths instead of dropping them. It also planned the **import review**: before an
import writes, a native dialog lists every executable with its arguments, every URI with its scheme and every save
path that the import adds or changes. The review must exist before any import accepts save paths.

A save path is more dangerous than a launch config. A launch config that an import adds or changes is unconfirmed,
and Play asks before it starts it ([ADR 0018]). A save path asks nothing later: an exact restore deletes files in it,
and a snapshot reads it. The review is therefore the only place where the user sees a save path from a file before it
is used.

The M3 confirmation shows counts only, on purpose: no text from the file can reach the dialog
([desktop.md § Export, import and database backup](../architecture/desktop.md#export-import-and-database-backup)). The
review shows values from the file, so it needs its own rules for that text.

## Decision

### Version 2

Version 2 is version 1 plus the entries of `backup_configs`. Each entry has the columns of `game_backup_config`
([desktop-schema.md](../data/desktop-schema.md)), with the conventions of [ADR 0024] (UUID strings, epoch
milliseconds):

| Field                                                   | Value                                                     |
|---------------------------------------------------------|-----------------------------------------------------------|
| `game_id`                                               | a game in the file or in the database                     |
| `save_path`                                             | an absolute path                                          |
| `include_globs`, `exclude_globs`                        | an array of strings, or `null`                            |
| `auto_enabled`                                          | boolean                                                   |
| `min_session_minutes`                                   | whole number                                              |
| `auto_keep_last`, `auto_keep_days`, `manual_keep_last`, `manual_keep_days` | whole number or `null`                 |
| `auto_keep_rule`, `manual_keep_rule`                    | `and` or `or`                                             |
| `created_at`                                            | timestamp                                                 |
| `updated_at`                                            | timestamp or `null`                                       |

- The writer always writes version 2. The reader accepts versions 1 and 2, and converts a version 1 file to version
  2 with an empty `backup_configs`. An M3 build refuses version 2 with `transfer.unsupported_version`, as planned.
- At most one entry for each `game_id` (`transfer.invalid_file` otherwise). At most 5 000 entries, the game limit.
- **Never exported:** snapshots, blobs, the backups root ([ADR 0030]) and anything else of the save backups.

### Checks of a config

Each entry gets the checks of `backups_config_update`: glob syntax and limits, the ranges of [ADR 0028] and
[ADR 0029]. A value out of range or of the wrong type refuses the file (`transfer.invalid_file`), like any other
field.

The save path gets the typed-path text checks of [ADR 0014] and the save path check of [ADR 0028]. Both work on the
text, and neither touches the file system. **A save path that fails is not a reason to refuse the file:** the whole
config entry is dropped and listed with the reason code, and the game imports without it. A config has no use without
its save path, and a config with other values and no path would only confuse. A save path that names a folder that
does not exist is kept: it may be on a drive that is not plugged in, and a snapshot reports `backups.save_path_missing`.

### Merge and replace

- **Merge** matches configs by `game_id`. The file wins for every field. A config of a game that the import skips is
  skipped with it. A config that the file leaves unchanged is listed as unchanged.
- **Replace** deletes the configs with their games and imports the file's. A game kept for its snapshots
  ([ADR 0028] § Deleted games and the replace import) keeps its config unless the file has its ID.

### The import review

The review replaces the count-only confirmation of [ADR 0024] for both imports: the JSON import and the v2 import
([ADR 0032]). It is still one native message dialog from Rust, modal to the main window, in the shell's one
native-dialog slot. Its text, in this order:

1. The counts and the changed setting keys, as in M3.
2. **Programs**: each executable launch config that the import adds, or changes in its target or arguments. One line
   each: the target, then the arguments if there are any.
3. **Addresses**: each URI launch config that the import adds or changes. One line each: the scheme, then the full
   URI.
4. **Save folders**: each save path that the import adds or changes. One line each: the path.

- An unchanged entry is not listed. An empty section is left out.
- Each section shows at most **15** entries, then "and N more".
- Each line is cut in the middle to at most 120 characters, with `…` where text is left out, so both the start (the
  drive or scheme) and the end (the file name) stay visible.
- Game names are not shown. A name has fewer rules than a path ([ADR 0018]), and in a list it could pose as a line of
  another section. The paths and URIs say enough on their own, and the launch confirmation names the game later.
- **The text is safe to show.** Every value in the review has passed checks that refuse control characters, line
  breaks and Unicode format characters (bidi overrides, zero-width characters): the typed-path checks and the URI
  checks of `launch_configs_create`, and the argument checks. A value cannot start a line of its own, or reorder the
  text around it. The section headings and the counts are fixed words.
- The approve button stays **Import** or **Replace** (**Import** for the v2 import). Anything else returns `declined`.
- The core builds the text in a pure function (`transfer::confirm_request`, and the legacy importer's equivalent, with
  one shared function for the sections), and the shell shows it. Tests cover the caps, the cut and the empty sections.
- As in M3, the core plans the import again inside the write transaction. The database can change while the dialog
  is open (a script can delete a config, so that an unchanged entry becomes new). The core keeps the full set of
  reviewed entries, also those behind "and N more". A program, address or save path that the second plan would add
  or change and that is not in that set is skipped and listed. The import never writes one of them that was not
  in the review.

## Consequences

- An M3 export imports into M4. An M4 export is refused by M3 with a clear message.
- No save path reaches the database from a file without the user seeing it in a native dialog, and every save path
  from a file passed the same checks as a picked one.
- A file from someone else shows what it would run and where it would write before anything is written. Launch
  configs still ask again at Play ([ADR 0018]).
- A file with many launch configs shows only the first 15 of each kind. The user sees that there are more and can
  decline.
- The review shows values from the file. This relies on the character checks, which every one of these values
  already had to pass.

[ADR 0014]: 0014-file-paths-from-native-pickers.md
[ADR 0018]: 0018-launch-confirmations.md
[ADR 0024]: 0024-export-format-and-import-safety-in-m3.md
[ADR 0028]: 0028-save-snapshots-and-restore.md
[ADR 0029]: 0029-retention-and-blob-garbage-collection.md
[ADR 0030]: 0030-the-backups-root-and-moving-it.md
[ADR 0032]: 0032-v2-import-re-run-fills-save-backup-settings.md
