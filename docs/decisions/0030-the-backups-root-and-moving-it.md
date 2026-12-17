# 0030: The backups root is internal state, changed only through a folder picker that moves the blob store

**Status:** Accepted (2026-12-17)

## Context

desktop.md planned `backups.root_dir`, an application setting, so that users can keep save snapshots on another
drive. [ADR 0026] keeps the database backups in `<data>/backups/db/` whatever that setting says.

A registry setting can be set by `settings_set`, which takes its value from the page, and it travels in the export.
For a path, both are wrong:

- A path from the page is a typed path that names a folder the core then writes blobs into and reads from. That
  breaks the rule of [ADR 0014]: a file the app writes or reads on the user's behalf comes from a native picker.
- A path is a fact about one machine. On another PC, an imported root would point at a folder that does not exist,
  or at the wrong one.

Changing the root while snapshots exist also needs a rule. If the setting only changes, the existing snapshots point
at blobs that are no longer in the root, and every restore fails.

## Decision

### Where the root is

- The default root is `<data>/backups/`, so blobs are in `<data>/backups/blobs/`. `<data>` is the folder of the
  database ([desktop.md § Data locations](../architecture/desktop.md#data-locations)).
- Database backups stay in `<data>/backups/db/` and never move ([ADR 0026]).
- **`backups.root_dir` is internal state, not a setting.** It is a row in `application_settings` that is not in the
  settings registry, like `legacy.imported_at`. `settings_get_all` does not return it, `settings_set` refuses it as
  an unknown key, and the export leaves it out. No row means the default root. The value is an absolute path, stored
  as a JSON string.
- Only `backups_root_change_via_picker()` writes it. `backups_root_get()` returns `{ path, is_default, available }`.
- **A missing root.** The default root and its `blobs/` folder are created when the first snapshot needs them. A root
  that the user chose must exist: when it is missing (an unplugged drive, a network drive that is not connected),
  snapshots, restores, GC and moves fail with `backups.root_unavailable`, and the core creates nothing in its place.
  An auto snapshot that fails this way is logged. When the drive is back, everything works again without a restart.

### Moving the root

`backups_root_change_via_picker()` holds the shell's one native-dialog slot from the picker to the confirmation:

```mermaid
flowchart TD
  pick["Native folder picker"] --> cancel{"Cancelled?"}
  cancel -- yes --> none["Return null"]
  cancel -- no --> checks["Check the picked folder"]
  checks -- fails --> refuse["backups.root_rejected, with a reason; nothing changes"]
  checks -- passes --> confirm["Native confirmation: from, to, number and size of the blobs"]
  confirm -- "not Move" --> declined["Return declined"]
  confirm -- Move --> lock["Take the root lock"]
  lock --> copy["Copy each blob: .tmp, verify the hash, fsync, rename"]
  copy -- "any failure" --> undo["Delete what was copied; the old root stays in use; backups.move_failed"]
  copy -- done --> commit["fsync the folders, then write the new root in the database"]
  commit --> cleanup["Delete the old blobs, best effort"]
```

**Checks of the picked folder.** It becomes the new root, and the blobs go into `<picked>/blobs/`.

- the typed-path text checks of [ADR 0014]
- it is not a symbolic link, a junction or another reparse point
- `<picked>/blobs/` is absent or an empty folder. The core never merges into, or writes over, another blob store.
- it is not the current root, not inside it, and does not contain it
- it is not inside GTT's data folder, except the default root itself, so the user can move back
- it is not equal to, inside, or a parent of any game's save path. A snapshot must never read the blob store
  ([ADR 0028]).
- it is not a file-system root or a drive root, and not a system folder by the rules of the save path check

A failed check is `backups.root_rejected`, with a reason code in the details.

**The copy.**

- It runs under the root lock, so no snapshot, restore or GC runs meanwhile. It reports `backup-progress` with the
  operation `move`.
- Each blob is copied to `<new>/blobs/<aa>/<sha256>.<random>.tmp`, hashed while copied, `fsync`ed and renamed to its
  final name. A blob whose copy has another hash stops the move: the old store is damaged, and the error says so.
  Blobs and folders get the modes of [ADR 0028] on Unix.
- The database changes only after every blob is in the new root: one write of `backups.root_dir`. Until then, the old
  root stays in use, and a failure (a full disk, an unplugged drive, Quit) deletes the copied files, best effort, and
  returns `backups.move_failed`. Quit during the copy is such a failure.
- After the write, the core deletes the blob files from the old `blobs/` folder, then its empty `<aa>/` folders and
  `blobs/` itself, best effort. It never deletes the old root folder: the default root also holds `db/`. Files that
  are not blobs stay. A failure to delete is logged, and the summary says that old files are left.
- When the user picked the default root (`<data>/backups/`), the core removes the `backups.root_dir` row.

The command returns `{ outcome: "moved", root, left_behind }`, `{ outcome: "declined" }` or `null`.

## Consequences

- A script in the page cannot point the blob store at a folder of its choice. Changing the root needs a native pick
  and a native confirmation.
- Snapshots stay valid across a move: every blob exists in the new root before the database names it.
- A move needs free space for a full second copy for a while. The confirmation shows the size.
- The root does not travel in an export. On a new PC the user picks it again.
- A missing custom root stops save backups with a clear error, and never fills the system drive with a new empty
  store.

[ADR 0014]: 0014-file-paths-from-native-pickers.md
[ADR 0026]: 0026-database-backup.md
[ADR 0028]: 0028-save-snapshots-and-restore.md
