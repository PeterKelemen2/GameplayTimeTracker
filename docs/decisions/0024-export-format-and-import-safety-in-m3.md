# 0024: The export format, and what an import may do before the M4 review

**Status:** Accepted (2026-12-16)

## Context

M3 adds the JSON export and import ([desktop.md § Export, import and database backup](../architecture/desktop.md#export-import-and-database-backup)).
desktop.md gives the top-level shape of the file and two import modes, *merge* and *replace*. It also asks for an
import review of every launch target, URI and save path, which is an M4 item ([roadmap](../roadmap.md)).

An export file can come from someone else, and a script in the webview can call every IPC command
([ADR 0014]). The import must therefore be safe in M3, without the M4 review. Several questions are open:

- the exact fields of each array, and how IDs and timestamps are written
- how a later version of the format relates to this one
- what is never exported
- what merge does to a row that already exists, and in particular to a launch config that the user confirmed
  ([ADR 0018])
- what replace deletes
- what limits the reader puts on a file

`game_backup_config` has no table before M4.

## Decision

### The file

```jsonc
{
  "format": "gtt-export",
  "version": 1,
  "exported_at": 1765900800000,
  "app_version": "3.0.0-dev",
  "games": [...],
  "launch_configs": [...],
  "processes": [...],
  "sessions": [...],
  "backup_configs": [],
  "themes": [...],
  "settings": { "ui.layout": "compact", ... }
}
```

- UTF-8 JSON, no BOM. The writer writes a temporary file next to the target, flushes it and renames it, like the
  theme export. On Unix the temporary file is created with mode `0600`, whatever the umask, so the export is readable
  by the user only, like the database and its backups ([ADR 0026]). The file name offered in the save dialog is
  `gtt-export-<UTC date>.json`.
- **IDs** are UUID strings in the canonical lower-case hyphenated form. The reader refuses any other spelling.
- **Timestamps** are integers: UTC epoch milliseconds, the same values as in the database and over IPC. They round
  trip exactly, with no time zone, offset or precision variant to check. A person reading the file sees numbers, which
  is acceptable for a backup format; `exported_at` uses the same form, so the file has one rule.
- **`app_version`** is informational only. The reader never branches on it.

| Array            | Fields of each entry                                                                                     |
|------------------|----------------------------------------------------------------------------------------------------------|
| `games`          | `id`, `name`, `sgdb_id` (integer or `null`), `imported_seconds`, `legacy_key` (UUID or `null`), `is_deleted`, `created_at`, `updated_at` (or `null`) |
| `launch_configs` | `id`, `game_id`, `name`, `kind` (`executable` or `uri`), `target`, `launch_arguments` (or `null`), `working_directory` (or `null`), `is_default`, `created_at`, `updated_at` (or `null`) |
| `processes`      | `id`, `game_id`, `match_kind`, `value`                                                                   |
| `sessions`       | `id`, `game_id`, `started_at`, `ended_at`, `source` (`tracked`, `manual` or `imported`), `visibility`, `created_at`, `updated_at` (or `null`) |
| `backup_configs` | always `[]` in version 1                                                                                 |
| `themes`         | `id`, `name`, `document` (the theme document as a JSON object), `created_at`, `updated_at` (or `null`). Custom themes only |
| `settings`       | an object from setting key to JSON value                                                                 |

- Soft-deleted games are exported with `is_deleted: true`, with their sessions, so history survives a move.
- Only ended sessions are exported. A running session is left out, and the text of the Data section says so. On import,
  `last_activity_at` is set to `ended_at`.
- **Never exported, never imported:** `game_launch_config.confirmed_hash`, `target_key` (the core computes it again),
  `game.icon_path`, `hero_path` and `icon_source`, image files, `added_by_id` and `local_user_id`, the built-in
  themes, the active theme, and secrets. An imported game has no images; the core runs its automatic image choice
  for each new game in the background, one game at a time, as after **Add game** ([ADR 0020]).
- **Settings:** the keys of the settings registry only, with their current values. `startup.launch_on_login` is
  left out: it registers a program with the OS of one machine. Internal state (`legacy.imported_at`,
  `legacy.offer_dismissed_at`) is not in the registry, so it is never exported.

### Versions

- The reader accepts every version up to its own, and converts an older file to the current form before it
  validates it. A newer version is refused with `transfer.unsupported_version`, whose message names both versions
  and says to update GTT.
- Within a version, the reader refuses unknown fields at every level (`transfer.invalid_file`). Every new field
  therefore bumps the version. A file is never read half-understood.
- The `settings` object is data, not format: its keys are setting keys, and a newer GTT has more of them. An unknown
  setting key is skipped and listed in the summary, not refused.
- In version 1, `backup_configs` must be empty. M4 adds the backup config fields as **version 2**. An M3 build then
  refuses an M4 export with save paths, instead of dropping them without a word.

### Limits and validation

- The file comes from a native picker in Rust (`transfer_import_via_picker(mode)`); the page sends no path
  ([ADR 0014]). The picked path gets the typed-path text checks of [ADR 0014] (absolute; on Windows no UNC or device
  path). The core refuses anything that is not a plain regular file, before it opens it: a symbolic link, a junction
  or another reparse point (which could point at a network share), a folder, a FIFO or a device. It opens the file
  without following a link, the same way as the v2 importer ([ADR 0027]), and checks the type again on the open
  handle. It reads at most **32 MiB** + 1 byte; a larger file is refused with `transfer.too_large`.
- Counts: at most 5 000 games, 200 themes, 1 000 000 sessions and 1 000 setting keys. Launch configs and matchers keep
  their per-game limits (16 and 32), and `cmdline_contains` its total limit (64), counted over the database and the
  file together.
- The caps bound memory too. The reader keeps each entry as a slice of the file until its record is parsed, and
  stops an array at its cap + 1 entries, so a file of millions of tiny entries is refused before they are all kept.
  A setting value stays a slice of the file: a value is built only for a registry key, and only from a JSON scalar of
  at most 256 bytes (every registry value is a boolean, a whole number or a short choice). A skipped key's value is
  never built. Deep nesting is skipped without recursion, or refused by the parser's depth limit where a value is
  built.
- Every value gets the checks of the IPC command that would create it, with the same code:
  - game, launch config and theme names: the name checks of `games_update`, `launch_configs_create` and
    `themes_create`
  - launch targets, working directories and `exe_path` and `exe_folder` matchers: the typed-path text checks of
    [ADR 0014] (absolute, no UNC or device path, no control or format characters); URIs: the URI checks of
    `launch_configs_create`, including the refused schemes of [ADR 0018]
  - matcher values: the matcher checks (length, at least 3 characters for `cmdline_contains`, no root folder)
  - theme documents: the theme validator, as for `themes_import_via_picker`. Repaired values are listed in the
    summary, at most 20.
  - settings: the registry's type and range checks
  - `imported_seconds`: 0 to 360 000 000, the cloud's limit ([sync.md § Sessions](../architecture/sync.md#sessions))
  - references: every `game_id` names a game in the file or in the database; IDs are unique within each array; each
    game has at most one default launch config
- Session bounds are the cloud's: `ended_at >= started_at`, at most 7 days long, `started_at` not before
  2000-01-01, `ended_at` not after now (stricter than the cloud's 5 minutes of slack: the
  overlap rule of [ADR 0025] needs it). The tracker can write a session that breaks them (a game left
  running for 8 days), so a session out of bounds is **skipped and listed**, not refused.
- Any other failure refuses the whole file with `transfer.invalid_file`. The details name the array, the index and
  the field, never the value. Nothing has been written at that point.

### Confirmation and backup

After the file passes validation and before anything is written, the core shows a **native** message dialog from
Rust, modal to the main window, like the launch confirmation of [ADR 0018]. It shows the mode and the counts:

- games, launch configs, matchers, sessions and themes that are new, changed or skipped
- the number of launch configs that are new or changed and will therefore ask before their first start
- the settings that will change, by their registry keys (for example `data.backup_db_on_exit`). The keys come from
  the fixed registry, so they are safe to show. Their values and the skipped keys are not shown.
- for replace: what is deleted, in counts, and that a database backup is made first

Only the approve button (**Import** or **Replace**) approves; anything else returns `declined`. Then the core makes a
pre-import database backup ([ADR 0026]), in both modes, and imports everything in **one transaction**. A failure
rolls everything back. After the commit it emits `games-changed` for every game touched, `settings-changed` for the
keys changed, and `theme-changed` when the active theme changed.

### Merge

Merge matches rows by ID. The file wins for the fields it carries:

- **Games**: a new ID is inserted. An existing ID gets the file's `name`, `sgdb_id`, `imported_seconds`,
  `legacy_key` and `is_deleted`; its images stay. A file game whose `legacy_key` or `sgdb_id` belongs to another
  game in the database is skipped with everything under it, and listed: a second copy of the same v2 data must not
  count twice ([ADR 0010]), and an SGDB ID is one game's identity ([ADR 0005]).
- **Launch configs and matchers**: a new ID is inserted. An existing ID with the same fields is left as it is, so its
  confirmation stays. An existing ID with any field changed is updated and **its `confirmed_hash` is cleared**, as
  `launch_configs_update` does. An ID that exists under another game is skipped and listed. If the file sets a
  default config for a game, it becomes the default.
- **Sessions**: an ID that exists is skipped, whatever its values. A new session that overlaps an existing session of
  the same game (half-open, any source, the running one and the tracker's unwritten one included, [ADR 0025]) is
  skipped and listed. Sessions in the file are not checked against each other: they came from one database, where
  an imported last session may overlap a tracked one.
- **Themes**: by ID, like games. A name that another theme has gets a number, as in the theme import. A built-in
  theme's ID is skipped.
- **Settings**: each registry key in the file is set. `startup.launch_on_login` and internal keys in a file are
  skipped and listed, like unknown keys.

### Replace

- Replace is refused with `transfer.session_running` while a game runs (a running row or the tracker's unwritten
  session), because it would delete the game under the tracker.
- In the transaction, before the inserts, it deletes: every game (soft-deleted ones too) with its sessions, launch
  configs and matchers; every custom theme; and the rows of every exported setting key. It keeps the local user, the
  built-in themes, `startup.launch_on_login`, the internal state and the secrets. If the active theme was a custom
  theme, the user is back in System mode unless the file has a theme with the same ID.
- After the commit, the image folders of the deleted games are removed, best effort. An imported game whose ID
  matches a deleted one starts with no images, like any imported game.

### What a hostile file can still do in M3

Someone who gets the user to import a file, or a script in the webview that calls the import command, can:

- **Plant launch configs**, or change existing ones. Each new or changed config is unconfirmed, so Play asks in the
  native dialog before it starts a program or a URI. The exception is a game launcher's strict "start this game"
  URI ([ADR 0018]): Play on a planted `steam://rungameid/<n>` starts that Steam game without asking.
- **Change matchers**, so that the tracker counts another program as a game, within the matcher checks (no root
  folder, at most 64 command-line matchers).
- **Add playtime**: sessions within the bounds and offsets up to 100 000 h. Rankings label every source, and lying
  is the user's own choice ([ADR 0010]); a file from someone else can still make it.
- **Set `sgdb_id` and `legacy_key`**. A wrong SGDB ID fetches wrong images and, from M6, attaches the game to the
  wrong shared stats. A planted `legacy_key` makes a later v2 import skip the real entry as a duplicate.
- **Change settings** within their ranges: slow polling, a long minimum session, no database backup on exit.
- **Add themes**, including ones that fail the contrast pairs (the editor shows the warning).
- **In replace mode, delete the user's data**, after the native confirmation, and with a database backup made first.
- **Use CPU and memory** for up to a 32 MiB file: about a few times the file size at most.

It cannot set a launch confirmation, a save path, an image path, a secret or the autostart entry, and it cannot make
the core read or write any other file.

### M4

The M4 import review (every executable with its arguments, every URI with its scheme, every save path) lists what
the import adds or changes, in a native dialog. It replaces the count-only confirmation. It must land before any
import accepts save paths: version 2 of the format, and the v2 importer's save path fields ([ADR 0027]).

## Consequences

- An M3 export imports into every later version. An M4 file with backup configs is refused by M3 with a clear message.
- A file never carries anything that bypasses a launch confirmation, and an import never keeps a confirmation for a
  config whose fields it changed.
- A game moved to another PC arrives without images and gets them again from the pipeline. Without a stored SGDB key
  and with an unconfirmed launch config, it shows the default images until the first confirmed Play and a refresh.
- The active theme does not travel with the file. It would need a field that names a built-in theme or System, and
  the user sets it again in one click.
- Every import, merge too, costs one database backup, and the backup folder keeps only the last few.

[ADR 0005]: 0005-sgdb-game-identity.md
[ADR 0010]: 0010-rankings-count-every-source.md
[ADR 0014]: 0014-file-paths-from-native-pickers.md
[ADR 0018]: 0018-launch-confirmations.md
[ADR 0020]: 0020-sgdb-images-and-game-identity.md
[ADR 0025]: 0025-manual-sessions-and-session-deletion.md
[ADR 0026]: 0026-database-backup.md
[ADR 0027]: 0027-v2-importer-in-m3.md
