# 0029: Retention is a pure function over each game's snapshots; garbage collection runs under the root lock

**Status:** Accepted (2026-12-17)

## Context

[desktop.md § Retention](../architecture/desktop.md#retention) gives each game two retention policies, one for auto
snapshots and one for manual snapshots. A policy keeps the newest N snapshots and/or the snapshots newer than X days.
Blobs that no snapshot references must then be deleted ([ADR 0006]). [ADR 0028] puts snapshots, restores, garbage
collection (GC) and root moves under one lock for each backups root.

Open points: the ranges of the limits, which policy covers `pre_restore`, when the policies run, what GC deletes
apart from unreferenced blobs, and how GC and a snapshot that reuses a blob stay correct.

## Decision

### Policies

- Each policy has `keep_last` (`null` or 1 to 1000), `keep_days` (`null` or 1 to 3650) and `keep_rule` (`and` or
  `or`). `null` is no limit.
- **Auto policy**: snapshots with the trigger `auto`. Default: `keep_days` 30, `keep_last` `null`, `or`.
- **Manual policy**: `manual` and `pre_restore` (and `cloud_restore` from M7). Default: no limits, so nothing is
  deleted.

| Rule  | A snapshot is kept when…                                   |
|-------|------------------------------------------------------------|
| `or`  | it is among the newest N of its policy, **or** newer than X days |
| `and` | it is among the newest N of its policy, **and** newer than X days |

- With only one limit set, the rule has no effect. With no limit, the policy deletes nothing.
- "Newest N" counts the snapshots of the same policy and the same game, by `created_at`, ties broken by ID.
- "Newer than X days" compares `created_at` with now − X × 24 h. A `created_at` in the future (the clock was set back)
  counts as new.
- **The newest snapshot of a game is never deleted**, of any trigger, whatever the policies say.
- A soft-deleted game keeps its policies, and they still run. Its newest snapshot stays.

The decision is one pure function: from a game's snapshots (ID, trigger, `created_at`), its two policies and the
current time, it returns the IDs to delete. It touches no database and no file, so its tests cover every rule and
edge (ties, the future, one limit, no limit, the newest of a game) without I/O.

### When the policies run

- After each new snapshot, for that game only, in the same operation (under the root lock).
- In a daily job for every game: the first run about 10 minutes after the core starts, then every 24 hours while the
  app runs. A missed day is not caught up; the next run deletes what is due.
- A change of a policy runs nothing at once. The next snapshot or the daily job applies it.
- The deletes for one game run in one transaction: the `backup_snapshot` rows and their `backup_snapshot_file` rows.
  Each emits `backups-changed { game_id }`.

### Garbage collection

GC runs under the root lock. Step 1 runs after every retention run and after `backups_snapshot_delete`; it reads the
database only. All four steps run after the daily retention job, because steps 2 and 3 list the whole blob store:

1. Delete each `backup_blob` row that no `backup_snapshot_file` row references, and its file. The row is deleted
   in a transaction, then the file. A crash between the two leaves a file without a row, which step 3 removes.
2. Delete leftover temporary files in `blobs/<aa>/` (`*.tmp`) that are older than one hour. The lock already keeps a
   running snapshot out, so the age is a second guard, for example against a clock jump.
3. Delete each blob file whose name is a valid hash (64 lower-case hex digits, in the folder of its first two) and
   that has no `backup_blob` row. It comes from a snapshot that died after the rename and before its transaction.
4. Leave every other name alone and log it once. GC never follows a link, and never deletes a folder other than an
   empty `blobs/<aa>/`.

GC reports its progress as `backup-progress` with the operation `gc`. A failure to delete a file is logged and
retried by the next run.

### GC and a snapshot that reuses a blob

A snapshot decides to reuse a blob when it sees its `backup_blob` row. If GC deleted that blob after the decision and
before the snapshot's transaction, the new snapshot would reference a missing file. Two rules close this:

- **The lock.** GC and a snapshot never run at the same time: both hold the root lock from their first read to their
  last write.
- **The database.** `backup_snapshot_file.sha256` references `backup_blob.sha256` with `ON DELETE RESTRICT`, and GC
  deletes a row only with `NOT EXISTS (SELECT 1 FROM backup_snapshot_file WHERE sha256 = …)` in the same statement. A
  blob that a committed snapshot references can therefore never lose its row, even if the lock had a bug.

A test runs GC and a snapshot that reuses a blob of a snapshot being deleted, both orders, and checks that every
`backup_snapshot_file` row has its blob row and its file afterwards.

## Consequences

- Defaults keep 30 days of auto snapshots and every manual and pre-restore snapshot. A user who makes many manual
  snapshots sets a manual policy.
- A game always has at least one snapshot once it has had one, until the user deletes it.
- Disk use falls after a retention run or a delete, not right after a policy change. Files left by a crash go with
  the next daily run.
- A wrong policy set by a script deletes old snapshots without a dialog at the next run. The newest one survives, and
  the native confirmation stays required for a delete by hand ([ADR 0028]).

[ADR 0006]: 0006-content-addressed-backups.md
[ADR 0028]: 0028-save-snapshots-and-restore.md
