# 0026: Database backups: `VACUUM INTO` a private temporary file, then rename; at most one a day, on exit

**Status:** Accepted (2026-12-16)

## Context

v2 had "Backup On Exit", which copied its data file on every exit. desktop.md replaces it with
`data.backup_db_on_exit`: a consistent copy of the database with `VACUUM INTO`, at most once every 24 hours, the last
N kept ([desktop.md § Export, import and database backup](../architecture/desktop.md#export-import-and-database-backup)).
The import of [ADR 0024] and [ADR 0027] also needs a backup before it writes.

Open points:

- where the copies go, and how that relates to `backups.root_dir`, which M4 adds for save snapshots
- how a copy is made so that a reader never sees half a file, and other users of the PC never see any of it. The
  database holds game paths and playtime; it is private data
- where the "once every 24 hours" state lives
- where in the exit path the copy runs, and what happens when it is slow or fails

`VACUUM INTO` creates its target itself. SQLite documents that the target must not exist, or must be an empty file.
A test with SQLite 3.54 confirmed that it writes into an existing empty file without changing the file's mode, leaves
no other files next to it, and refuses a file that is not empty.

## Decision

### Location and names

- Backups go to `<data>/backups/db/`, where `<data>` is the folder of the database
  ([desktop.md § Data locations](../architecture/desktop.md#data-locations)).
- **The folder does not follow `backups.root_dir`** (M4). That root is stored in the database, can be on a removable or
  network drive that is missing at exit, and is meant for large save snapshots. A database backup must be found
  without the database, next to it. If users ask for copies elsewhere, M4 or later can add a second, optional copy
  step; the copy in `<data>` stays.
- Names carry the UTC time, with no `:` (Windows forbids it):
  - `gtt-2026-12-16T21-30-05Z.db` for the exit backup
  - `pre-import-2026-12-16T21-30-05Z.db` before an import (both modes) or a v2 import
- If the name exists (two backups in one second), a counter is added: `…Z-2.db`.

### Making a copy

1. Take the core's backup lock (one backup at a time) and create the folder if needed. On Unix the folder is created
   with mode `0700`; an existing folder with group or other bits is set to `0700`, because only GTT writes in it.
2. Create the temporary file `.tmp-<random>.db` in the same folder with one `open`: `O_CREAT | O_EXCL | O_NOFOLLOW |
   O_CLOEXEC`, mode `0600` on Unix, as for `secrets.json` ([desktop.md § Settings](../architecture/desktop.md#settings)).
   It is empty, so `VACUUM INTO` accepts it, and it has the private mode before any byte is in it. `O_EXCL` refuses a
   planted file or symlink. Close it.
3. Run `VACUUM INTO '<temp path>'` on a pool connection. The path is bound as a parameter, never formatted into the
   SQL. SQLite writes the copy from one read transaction, so it is consistent, also with the WAL in use.
4. On Unix, check on an opened descriptor (`O_NOFOLLOW`) that the file is a regular file with mode `0600` owned by
   the user, then `fsync` it.
5. Rename it to its final name, without replacing an existing file, and `fsync` the folder on Unix.
6. Rotate: delete the oldest files of the same prefix beyond the limit.

On Windows, files in `%APPDATA%` inherit the user's private ACL, so no step changes permissions there.

### Rotation and frequency

- Exit backups: keep the newest **7** (`gtt-*.db`). Pre-import backups: keep the newest **5** (`pre-import-*.db`).
  Each prefix rotates on its own, so many imports never push out the daily copies, and the reverse.
- An exit backup runs only when the newest `gtt-*.db` is more than **24 h** old by the time in its name, or there is
  none. The time is read from the names, not stored in the database: the files are the truth, so deleting the folder
  simply makes the next exit back up again, and no setting can disagree with the folder. A name time in the future
  (the clock was set back) counts as old.
- Pre-import backups always run.
- Only names that parse as `<prefix><time>.db` or `<prefix><time>-<n>.db` count, and only those are ever rotated.
  Other files in the folder are left alone.

### Where the exit backup runs

- `Core::shutdown` runs it after the tracker stopped (so the last session ends are in the copy) and before the pool
  closes, when `data.backup_db_on_exit` is on (default `true`, see below). It runs inside the shell's existing
  shutdown timeout (10 s, [lifecycle.rs]); it gets no time of its own.
- It runs on every graceful quit: the tray's **Quit**, the window close when it does not go to the tray, and SIGTERM,
  SIGINT or SIGHUP on Linux.
- It does **not** run on the short exit after Windows' `WM_ENDSESSION` (logoff or shutdown, 3 s): Windows ends the
  process soon, and a half-written copy helps nobody. `Core::shutdown` takes a flag for this.
- A typical database is a few MiB, and the copy takes well under a second. If the timeout still fires, the process
  exits, the temporary file stays, and the next exit tries again because no new `gtt-*.db` exists.

### Failure handling

- A failed backup is logged as a warning (the path only at `debug`), and the exit goes on. It never blocks or delays
  the exit beyond the timeout, and it never shows a dialog.
- A failed pre-import backup stops the import with `transfer.backup_failed` before anything is written: an import that
  replaces data must have its backup.
- **Stale temporary files:** every backup run first deletes `.tmp-*.db` files in the folder (regular files only, not
  following links). One run holds the lock at a time, so a temporary file found then is always from a run that died.

### The setting

`data.backup_db_on_exit` (application, boolean) defaults to **`true`**. v2 defaulted to off because it copied on every
exit; one copy a day, at most 7 kept, costs little, and a user who loses the database without one loses all history.

## Consequences

- A backup is either complete under its final name or absent. Other users of the PC never see its contents on Unix.
- The backup folder holds at most 12 copies, each about the size of the database after `VACUUM`.
- Restoring is by hand in M3: quit GTT and copy a backup over `gtt.db` (and remove `gtt.db-wal` and `gtt.db-shm`).
  Image files are not in the backup; a restored database whose images are gone falls back to the default images, and
  a refresh gets them again.
- A database backup cannot follow the save snapshots to another drive. That is on purpose; it can be revisited when
  M4 designs the backups root.

[ADR 0024]: 0024-export-format-and-import-safety-in-m3.md
[ADR 0027]: 0027-v2-importer-in-m3.md
[lifecycle.rs]: ../../apps/desktop/src-tauri/src/lifecycle.rs
