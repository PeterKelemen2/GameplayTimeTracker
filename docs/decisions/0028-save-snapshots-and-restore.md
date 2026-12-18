# 0028: Save snapshots and restore: picked save folders, a shared save path check, and native restore confirmations

**Status:** Accepted (2026-12-17), amended by [ADR 0050](0050-the-deleted-games-view-on-the-desktop.md)

## Context

M4 adds local save backups ([roadmap](../roadmap.md#m4-local-backups-then-the-first-public-release-desktop-300)).
[ADR 0006] fixes the model: a snapshot is a manifest of `(relative_path, sha256, size, mtime)`, and each unique content
is stored once as a blob. [desktop.md § Local save backups](../architecture/desktop.md#local-save-backups) gives the
outline: a walk that does not follow links, a hash cache, `.tmp` then rename, a lock for each backups root, three
triggers and a restore that checks every path.

A restore writes into a folder and an exact restore deletes files in it. Both are more dangerous than anything the app
did before M4. The webview is possibly hostile ([ADR 0014]): a script in the page can call every IPC command. It must
not be able to:

- set a save path of its own choice, for example the user's home folder, and then empty it with an exact restore
- restore an old snapshot over the user's current saves without the user knowing
- delete the user's snapshots
- make a snapshot read the blob store, the database or a system folder

The outline left these points open: where a save path comes from, which folders are refused, what a snapshot does
with links, special files and names that Windows cannot store, how a restore is confirmed, what happens to the backups
of a deleted game, and the IPC commands and events.

## Decision

### The config

Migration 0007 creates `game_backup_config`, `backup_blob`, `backup_snapshot` and `backup_snapshot_file`
([desktop-schema.md](../data/desktop-schema.md)). It has no cloud columns: `game_backup_config.cloud_sync` and
`backup_snapshot.cloud_synced_at` come with M7 (save sync), the first milestone that uses them. The `cloud_restore`
trigger also comes with M7.

- A game has zero or one config. `backups_config_clear(game_id)` deletes it. The game's snapshots stay.
- **The save path comes from a native folder picker only:** `backups_config_set_save_path_via_picker(game_id)`
  ([ADR 0014]). The page sends no path. The only other source is an import, after the import review
  ([ADR 0031], [ADR 0032]). The first pick creates the config with the defaults below.
- The picked folder gets the typed-path text checks of [ADR 0014]: absolute, on Windows no UNC or device path, no
  control or Unicode format characters. A picked folder that is itself a symbolic link, a junction or another reparse
  point is refused (`validation.invalid`, field `save_path`). Then the save path check below runs.
- `backups_config_update(game_id, patch)` changes the other fields:

| Field                                  | Values                                                                 | Default |
|----------------------------------------|------------------------------------------------------------------------|---------|
| `include_globs`, `exclude_globs`       | `null` or a list of at most 32 globs; each 1 to 256 bytes              | `null`  |
| `auto_enabled`                         | boolean                                                                | `false` |
| `min_session_minutes`                  | 0 to 1440                                                              | 60      |
| `auto_keep_last`, `manual_keep_last`   | `null` or 1 to 1000                                                    | `null`  |
| `auto_keep_days`, `manual_keep_days`   | `null` or 1 to 3650                                                    | 30 (auto), `null` (manual) |
| `auto_keep_rule`, `manual_keep_rule`   | `and` or `or`                                                          | `or`    |

- **Globs** use the `globset` syntax. They match the relative path of a file, with `/` as the separator. A glob must
  be relative: no leading `/`, no drive, no `\`, no `..` segment, no control or format characters. A file is in the
  scope when it matches an include glob (or there are no include globs) and matches no exclude glob. Globs compare
  without regard to case on Windows and exactly on Linux.
- The retention fields are [ADR 0029]'s.
- Every change emits `backups-changed { game_id }`. A config of a soft-deleted game cannot be changed
  (`game.not_found`).

### The save path check

One pure function checks a save path. The picker, both imports and an exact restore call it. It compares paths as
text, after it removes `.` segments and trailing separators (a `..` segment is refused). On Windows it ignores case.
It refuses, with `backups.save_path_rejected` and a reason code in the details:

| Reason           | Refused path                                                                                     |
|------------------|--------------------------------------------------------------------------------------------------|
| `root`           | a file-system root or a drive root                                                               |
| `home`           | the user's home folder, or a folder that contains it (`C:\Users`, `/home`, `/var/home`, …)       |
| `user_folder`    | a well-known user folder itself (see below). A folder inside it is allowed                       |
| `system_folder`  | an OS folder or any folder inside it (see below)                                                 |
| `shared_folder`  | a shared top-level folder itself (see below). A folder inside it is allowed                      |
| `wine_prefix`    | a Wine prefix's `drive_c`, `drive_c/users`, `drive_c/users/<name>`, or one of that user's well-known folders |
| `gtt_data`       | GTT's data folder or the backups root: the path is equal to it, inside it, or contains it         |

- **Well-known user folders** (equal only). Windows: Desktop, Documents, Downloads, Music, Pictures, Videos,
  Saved Games, `AppData`, `AppData\Roaming`, `AppData\Local` and `AppData\LocalLow`, from the Known Folders API.
  Linux: the XDG user folders (`~/Desktop`, `~/Documents`, `~/Downloads`, …, as `xdg-user-dirs` names them),
  `~/.config`, `~/.local`, `~/.local/share`, `~/.local/state` and `~/.cache`, with the `XDG_*_HOME` values when set.
- **OS folders** (equal or inside). Windows: the Windows folder (`C:\Windows`, from the OS). Linux: `/usr`, `/etc`,
  `/bin`, `/sbin`, `/lib`, `/lib32`, `/lib64`, `/libx32`, `/boot`, `/dev`, `/proc`, `/sys`, `/run` and `/var`.
- **Shared top-level folders** (equal only). Windows: `Program Files`, `Program Files (x86)`, `ProgramData` and the
  folder of all user profiles (`C:\Users`, which is also caught by `home`), and `C:\Users\Public`. Linux: `/home`,
  `/opt`, `/srv`, `/media`, `/mnt` and `/tmp`. Old games keep saves inside `Program Files` or `ProgramData`, and
  Linux users keep games on drives under `/mnt` and `/media`, so a folder inside them is allowed.
- **A path inside the user's home is never an OS folder.** On Fedora Silverblue and similar systems the home folder is
  `/var/home/<user>`; without this rule every save path there would be refused as inside `/var`. The other rules
  still apply inside the home folder.
- The home folder, the known folders, the data folder and the backups root come from the OS and from the core, never
  from the page.

### Creating a snapshot

1. **Checks.** The game has a config (`backups.no_config`). The save path exists and is a folder
   (`backups.save_path_missing`). It is not a link, a junction or another reparse point (`backups.unsafe_path`). Its
   resolved form (with every link in its parents resolved) passes the `gtt_data` rule of the save path check, so a
   link above the save folder cannot make a snapshot read the blob store or the database. The backups root is
   available ([ADR 0030]).
2. **Walk.** The core walks the save folder without following links. It opens each folder relative to the handle of
   its parent and never by a path string, as the restore does (below). It keeps the files in the scope of the globs.
   It skips, counts and lists (at most 100 listed, with a reason code):
   - `link`: symbolic links, junctions and other reparse points. A link to a folder is not entered.
   - `special`: FIFOs, sockets and devices
   - `invalid_path`: a relative path that fails the path rules of the cloud
     ([cloud.md § Snapshots](../architecture/cloud.md#snapshots)): on Linux a name can hold `:`, `\`, a trailing dot or
     space, or be a Windows device name. A snapshot must restore on Windows, so these files are skipped.
   - `case_clash`: of two paths that differ only in case (possible on Linux), the later one in sorted order
   - `unreadable`: a file that the core cannot open (a permission error, a file that the OS locks)

   A walk that finds more than **100 000** files stops with `backups.too_many_files`, the cloud's limit. A walk that
   finds no file in the scope stops with `backups.nothing_to_back_up`: an empty snapshot would protect nothing, and as
   the newest snapshot it would keep [ADR 0029]'s retention from treating the last real one as the newest.
3. **Hash cache.** For each file, the core looks for a row with the same `(relative_path, size, mtime)` in the game's
   newest snapshot, and reuses its `sha256`. Otherwise it reads the file through SHA-256.
4. **Blobs.** For each hash without a `backup_blob` row, the core copies the file to
   `<root>/blobs/<aa>/<sha256>.<random>.tmp` (created with `O_EXCL` and not following links), hashing the bytes as it
   copies them. It `fsync`s the file and renames it to `<root>/blobs/<aa>/<sha256>`, then `fsync`s the folder on Unix.
   On Unix, blobs have mode `0600` and the folders of the store `0700`, whatever the umask. The hash of the copy must
   be the hash of the file. When it is not, the file changed during the snapshot: the core reads it once more, and if
   it changes again the snapshot fails with `backups.file_changed`. A blob file whose name exists without a row is
   left over from a crash, and the rename replaces it.
5. **Rows.** One transaction inserts the new `backup_blob` rows, the `backup_snapshot` row (with `file_count`,
   `total_size` and `skipped_count`) and its `backup_snapshot_file` rows.

- **No duplicate auto snapshots.** An auto snapshot whose `(relative_path, sha256)` set equals that of the game's
  newest snapshot is not created. The session changed nothing in the saves, and a copy would only push older
  snapshots out of the retention count. A manual snapshot is always created, because the user asked for it. A
  pre-restore snapshot is always created, because it is the undo of a restore.
- **Workers.** Hashing and copying run on a pool of at most **4** threads at low I/O priority: background mode on
  Windows (`THREAD_MODE_BACKGROUND_BEGIN`), and the idle I/O class on Linux (`ioprio_set`), best effort. A failure to
  lower the priority is logged once and the work goes on.
- **A manual snapshot while the game runs** is allowed. Each file is checked against its hash, but files that the game
  writes in between can be from two moments. The game page says so.

### Triggers

| Trigger       | When                                                                                     |
|---------------|------------------------------------------------------------------------------------------|
| `auto`        | On `session-ended`, when the game has a config with `auto_enabled` and the session (`ended_at − started_at`) is at least `min_session_minutes` long. `session_id` records the session |
| `manual`      | `backups_snapshot_create(game_id, note?)`. The note is 0 to 200 characters, with the name checks of `games_update` |
| `pre_restore` | Before a restore writes, when the save folder exists and holds at least one file in the scope |

An auto snapshot that fails is logged as a warning, without a path. It shows no dialog. A soft-deleted game gets no
auto snapshot (the tracker no longer tracks it), and `backups_snapshot_create` refuses it (`game.not_found`).

### One operation at a time

- One lock for each backups root covers snapshots, restores, garbage collection ([ADR 0029]) and moving the root
  ([ADR 0030]). The single-instance rule of the app makes an in-process lock enough.
- Waiting operations queue for the lock in order. For each game and kind (snapshot or restore), at most one operation
  runs or waits. A second auto snapshot of a game joins the one that waits. A second IPC request of the same kind for
  the same game fails with `backups.busy`. A script therefore cannot fill the queue.

### Restore

`backups_restore(snapshot_id, exact)` restores a snapshot into its game's save folder.

1. **Before the dialog.** The game must have a config (`backups.no_config`), and must not run: no running session and
   no session that the tracker holds and has not written yet (`backups.game_running`). The core takes the root lock
   and builds the plan: the files it writes, and for an exact restore the files it deletes. For an exact restore the
   save path check runs again, on the stored path and on its resolved form.
2. **The native confirmation.** Rust shows a native message dialog, modal to the main window, in the shell's one
   native-dialog slot. It shows the game's name (last, on its own labelled line, as in [ADR 0018]), the snapshot's
   local time and trigger, the save folder, the number of files it writes and their total size, and for an exact
   restore the files it deletes: at most 15 relative paths, then "and N more". It says that a snapshot of the current
   files is made first. A file name on disk can hold any character, so the dialog shows each control or Unicode
   format character in a path as a `\u{…}` escape: a name cannot start a line of its own or reorder the text. The
   approve button is **Restore** (**Restore and delete** for an exact restore). Any other answer returns `declined`.
   The core builds the text in a pure function; the shell shows it.
3. **After an approval.** The core checks again that the game does not run, and makes the `pre_restore` snapshot.
4. **Paths.** Every `relative_path` is checked again before any write: the cloud's path rules, no `..`, not absolute,
   no drive prefix. A stored row that fails stops the restore (`backups.unsafe_path`) before any write.
5. **Folders.** The core opens the save folder once and creates or opens each folder of a path one component at a
   time, from the handle of its parent, never by a path string. On Unix: `openat` with `O_NOFOLLOW | O_DIRECTORY`, and
   `mkdirat` for a missing one. On Windows: `NtCreateFile` relative to the parent handle with
   `FILE_OPEN_REPARSE_POINT`, refusing any component that is a reparse point. An existing component that is a link
   stops the restore with `backups.unsafe_path`. A check of the resolved path string alone is not enough, because a
   link inside the save folder can point outside it.
6. **Files.** Each file is written to `<name>.gtt-restore.tmp` in its folder, from its blob. The core hashes the bytes
   as it writes them and stops with `backups.blob_corrupt` if they do not match. It `fsync`s the file and renames it
   over `<name>`. An existing `<name>` that is a link is refused, not replaced (`backups.unsafe_path`). The file gets
   the snapshot's `mtime`, best effort. A new file gets the default permissions of the user, not the private mode of
   a blob.
7. **Exact restore** deletes the files that are in the scope of the globs and not in the snapshot. It never follows a
   link, never deletes a link (a link is left in place and listed), and never deletes a folder, also not an empty
   one. Files outside the scope are not touched.

- `backups_restore` returns `{ outcome: "restored", summary }` or `{ outcome: "declined" }`. The summary has the files
  written, the files deleted, the links left in place and the ID of the pre-restore snapshot.
- **A failure half way** stops the restore. The files written so far stay. The error says that the pre-restore
  snapshot holds the files as they were, and names its ID in the details, so the user can restore it.
- **While a restore runs** the launcher refuses to start the game (`launcher.restore_running`). A game started from
  outside GTT cannot be stopped; the restore goes on.
- **Quit during a restore** stops it between two files, as a failure does. The pre-restore snapshot stays.
- `backups_restore_preview(snapshot_id, exact)` returns the counts and, for an exact restore, the delete list (at most
  1000 paths, then a count). The page uses it to explain the choice. It decides nothing: the native dialog, built from
  the plan under the lock, is the authority.
- A restore of a soft-deleted game's snapshot is allowed, so the backups of a deleted game stay usable.

### Deleting a snapshot

`backups_snapshot_delete(id)` deletes a snapshot of any trigger, after a **native** confirmation with the game, the
snapshot's local time and trigger and its file count. The approve button is **Delete**. A script can call every
command, and without this dialog it could delete every backup the user has. Retention ([ADR 0029]) deletes without a
dialog, within the policy the user set. Blobs go with the next garbage collection.

### Deleted games and the replace import

- **Soft delete** (`games_delete`) keeps the game's config and snapshots. The game is hidden, so no auto snapshot runs.
- **Replace import.** A game that has at least one snapshot is not hard-deleted by a replace import. When its ID is not
  in the file, it stays as a soft-deleted game with its config and snapshots; its sessions, launch configs and
  matchers are deleted, as for every other game. If a game of the file has its `legacy_key` or `sgdb_id`, the kept
  game loses that value (set to `NULL`), so the file wins, and the summary lists it. When its ID is in the file, the
  file's row replaces it as for any game, and the file decides its config. The confirmation says how many games are
  kept for their backups.
- `backup_snapshot.game_id` is `ON DELETE RESTRICT`, like `game_session.game_id`: the database itself refuses to
  hard-delete a game that has snapshots.
- No view lists deleted games yet. That is an [open question](../open-questions.md).

### IPC and events

Commands, granted to the main window like every other:

- `backups_config_get(game_id)` returns the config or `null`.
- `backups_config_set_save_path_via_picker(game_id)` returns the config, or `null` when the user cancels or another
  native dialog is open.
- `backups_config_update(game_id, patch)` and `backups_config_clear(game_id)`.
- `backups_snapshots_list(game_id)` returns the snapshots, newest first: `id`, `trigger`, `created_at`, `note`,
  `file_count`, `total_size`, `skipped_count`, `session_id`.
- `backups_snapshot_files(snapshot_id, after?)` returns at most 500 files in `relative_path` order, after the given
  path.
- `backups_snapshot_create(game_id, note?)` returns the snapshot and the skipped files.
- `backups_snapshot_delete(id)` returns `deleted` or `declined`.
- `backups_restore_preview(snapshot_id, exact)` and `backups_restore(snapshot_id, exact)`.
- `backups_root_get()` and `backups_root_change_via_picker()` ([ADR 0030]).

Every native dialog of these commands (the folder pickers and the confirmations) takes the shell's one native-dialog
slot. A command that cannot claim it returns its "nothing happened" result (`null` or `declined`).

Events:

| Event             | Payload                                                                                         | When |
|-------------------|-------------------------------------------------------------------------------------------------|------|
| `backup-progress` | `{ game_id, operation, done_files, total_files, done_bytes, total_bytes, finished }`            | While a snapshot, restore, garbage collection or root move runs. `operation` is `snapshot`, `restore`, `gc` or `move`; `game_id` is `null` for `gc` and `move`. At most about 4 a second for each operation, and always one with `finished: true` |
| `backups-changed` | `{ game_id }`                                                                                   | A config changed, or a snapshot was created or deleted (also by retention) |

Error codes: `backups.no_config`, `backups.save_path_missing`, `backups.save_path_rejected`, `backups.unsafe_path`,
`backups.too_many_files`, `backups.nothing_to_back_up`, `backups.file_changed`, `backups.blob_corrupt`,
`backups.game_running`, `backups.busy`, `backups.root_unavailable`, `backups.write_failed` and
`backups.snapshot_not_found`. Messages never hold a path; the details hold IDs and reason codes only.

## Consequences

- A script in the page cannot choose a save folder, and cannot restore or delete a snapshot without a native dialog
  that names what happens. It can still turn auto snapshots on or off, change globs and retention, and make manual
  snapshots. The worst of these is a retention policy that deletes old snapshots. The newest snapshot of each game is
  never deleted ([ADR 0029]).
- The home folder, a known folder itself, or `Program Files` itself can never be a save folder. A game that saves
  directly into `Documents` (not into a subfolder) cannot be backed up. Such games are rare, and an exact restore into
  `Documents` would be far worse.
- On Linux, files with names that Windows cannot store are skipped and listed, not backed up. Their snapshot still
  restores on Windows.
- A restore can be undone through its pre-restore snapshot, also when it fails half way.
- The restore holds the root lock while its dialog is open, so what it does is what the dialog showed. Auto
  snapshots of other games wait until the user answers.
- Retention and garbage collection must keep the pre-restore snapshots long enough to be useful: they count under the
  manual policy ([ADR 0029]), which keeps everything by default.
- A replace import can leave soft-deleted games that hold only backups. They stay invisible until the deleted-games
  view exists.

[ADR 0006]: 0006-content-addressed-backups.md
[ADR 0014]: 0014-file-paths-from-native-pickers.md
[ADR 0018]: 0018-launch-confirmations.md
[ADR 0029]: 0029-retention-and-blob-garbage-collection.md
[ADR 0030]: 0030-the-backups-root-and-moving-it.md
[ADR 0031]: 0031-export-format-version-2-and-the-import-review.md
[ADR 0032]: 0032-v2-import-re-run-fills-save-backup-settings.md
