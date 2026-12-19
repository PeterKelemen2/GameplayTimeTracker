# Desktop schema (SQLite)

This schema is based on the original plan. The table after it lists each change and the reason for it.

Storage conventions are in [overview.md § Cross-cutting conventions](../architecture/overview.md#cross-cutting-conventions):

- UUIDv7 IDs, stored as `BLOB(16)`
- timestamps as `INTEGER` UTC epoch milliseconds
- booleans as `INTEGER` 0/1

The connection runs with `PRAGMA journal_mode = WAL`, `foreign_keys = ON` and `busy_timeout = 5000`.

```dbml
Table local_users {
  id uuid [primary key]
  username varchar [unique, null]
  avatar_path varchar [null, note: 'relative to images/']
  avatar_updated_at timestamp [null]
  is_deleted boolean [not null, default: false]
  active_theme_profile_id uuid [null, note: 'NULL = System: built-in Dark or Light, following the OS']
  last_startup_at timestamp
  created_at timestamp [not null]
  updated_at timestamp
}

Table cloud_accounts {
  id uuid [primary key]
  local_user_id uuid [not null]
  server_url varchar [not null, note: 'normalized: scheme + host + port, no path (base paths are not supported), no trailing slash, no user info; an https scheme is pinned (never downgraded to http)']
  remote_user_id uuid [not null]
  remote_device_id uuid [not null]
  display_name varchar [not null]
  status varchar [not null, default: 'active', note: 'active | needs_reauth | disconnected']
  plain_http_acknowledged boolean [not null, default: false]
  session_sync varchar [not null, default: 'on', note: 'on | off (CHECK); off = no session goes into the outbox']
  backfill_choice varchar [null, note: 'all | from_now | none (CHECK); NULL = the backfill question is not answered yet']
  last_connected_at timestamp
  last_synced_at timestamp
  created_at timestamp [not null]
  updated_at timestamp

  indexes {
    (local_user_id, server_url) [unique]
    (server_url, remote_user_id) [unique]
  }
}

Table game {
  id uuid [primary key]
  sgdb_id int [null, unique]
  name varchar [not null]
  icon_path varchar [note: 'relative to images/: <game_id>/icon.<hash8>.png']
  hero_path varchar [note: 'relative to images/: <game_id>/hero.<hash8>.png']
  icon_source text [null, note: 'JSON icon hint of the shortcut the game was added from (ADR 0019, ADR 0020): {"file":{"path":"…","index":0}} or {"theme":{"name":"…"}}; valid JSON of at most 64 KiB; NULL for a game added from its executable']
  imported_seconds int [not null, default: 0, note: 'legacy v2 playtime with no sessions behind it']
  legacy_key uuid [null, unique, note: 'UUIDv5 from the v2 entry; stable across PCs, see legacy-import.md']
  is_deleted boolean [not null, default: false]
  added_by_id uuid [not null]
  created_at timestamp [not null]
  updated_at timestamp
}

Table game_session {
  id uuid [primary key]
  game_id uuid [not null]
  local_user_id uuid [not null]
  started_at timestamp [not null]
  ended_at timestamp [note: 'NULL while running']
  last_activity_at timestamp [note: 'heartbeat; used for crash recovery']
  source varchar [not null, default: 'tracked', note: 'tracked | manual | imported']
  visibility varchar [not null, default: 'public', note: 'snapshot of the privacy mode at session start']
  created_at timestamp [not null]
  updated_at timestamp

  indexes {
    (local_user_id, started_at)
    (game_id, started_at)
    ended_at [note: 'partial: WHERE ended_at IS NULL, for crash recovery']
  }
}

Table theme_profile {
  id uuid [primary key]
  local_user_id uuid [not null]
  name varchar [not null, note: '1 to 100 characters; the core also checks the characters']
  is_builtin boolean [not null, default: false, note: 'Dark and Light: seeded on every start, read-only']
  settings text [not null, note: 'versioned JSON, validated by the core, see desktop.md § Themes; valid JSON of at most 256 KiB']
  created_at timestamp [not null]
  updated_at timestamp

  indexes {
    (local_user_id, name) [unique, note: 'without regard to case']
  }
}

Table application_settings {
  key varchar [primary key]
  value text [not null, note: 'JSON']
  updated_at timestamp
}

Table user_settings {
  local_user_id uuid [not null]
  key varchar [not null]
  value text [not null, note: 'JSON']
  updated_at timestamp

  indexes {
    (local_user_id, key) [pk]
  }
}

Table game_launch_config {
  id uuid [primary key]
  game_id uuid [not null]
  name varchar [not null]
  kind varchar [not null, default: 'executable', note: 'executable | uri']
  target varchar [not null, note: 'executable path or URI']
  launch_arguments text
  working_directory varchar
  is_default boolean [not null, default: false]
  target_key varchar [null, note: 'executable target normalised as text, for the duplicate check; NULL for uri']
  confirmed_hash blob [null, note: 'SHA-256 (32 bytes) of the kind, target, arguments and working directory that the user confirmed for launch (ADR 0018); NULL = not confirmed; never sent over IPC']
  created_at timestamp [not null]
  updated_at timestamp

  indexes {
    game_id [unique, note: 'partial: WHERE is_default = 1']
    target_key [note: 'partial: WHERE target_key IS NOT NULL']
  }
}

Table game_processes {
  id uuid [primary key]
  game_id uuid [not null]
  match_kind varchar [not null, default: 'exe_name', note: 'exe_name | exe_path | exe_folder | cmdline_contains (ADR 0015)']
  value varchar [not null]

  indexes {
    (game_id, match_kind, value) [unique]
  }
}

Table game_backup_config {
  game_id uuid [primary key]
  save_path varchar [not null, note: 'absolute; from a native folder picker or an import review (ADR 0028)']
  include_globs text [null, note: 'JSON array of at most 32 globs; NULL = every file']
  exclude_globs text [null, note: 'JSON array of at most 32 globs; NULL = no file is left out']
  auto_enabled boolean [not null, default: false]
  min_session_minutes int [not null, default: 60, note: '0 to 1440']
  auto_keep_last int [null, note: 'newest N, 1 to 1000; NULL = no count limit']
  auto_keep_days int [null, default: 30, note: 'newer than X days, 1 to 3650; NULL = no age limit']
  auto_keep_rule varchar [not null, default: 'or', note: 'and | or']
  manual_keep_last int [null, note: 'newest N, 1 to 1000; NULL = no count limit']
  manual_keep_days int [null, note: 'newer than X days, 1 to 3650; NULL = no age limit']
  manual_keep_rule varchar [not null, default: 'or', note: 'and | or; manual policy also covers pre_restore and cloud_restore']
  cloud_sync boolean [not null, default: false, note: 'M7 (save sync) adds it; migration 0007 leaves it out']
  created_at timestamp [not null]
  updated_at timestamp
}

Table backup_blob {
  sha256 char(64) [primary key, note: 'lower-case hex; the file is <root>/blobs/<aa>/<sha256>']
  size int [not null]
  created_at timestamp [not null]
}

Table backup_snapshot {
  id uuid [primary key]
  game_id uuid [not null]
  session_id uuid [null, note: 'the session that triggered an auto backup']
  trigger varchar [not null, note: 'auto | manual | pre_restore; cloud_restore from M7']
  note varchar [null, note: '0 to 200 characters, manual snapshots only']
  file_count int [not null]
  total_size int [not null]
  skipped_count int [not null, default: 0, note: 'files the walk skipped: links, special files, invalid paths, case clashes, unreadable files']
  created_at timestamp [not null]
  cloud_synced_at timestamp [null, note: 'M7 (save sync) adds it; migration 0007 leaves it out']

  indexes {
    (game_id, created_at)
    session_id [note: 'partial: WHERE session_id IS NOT NULL; for ON DELETE SET NULL']
  }
}

Table backup_snapshot_file {
  snapshot_id uuid [not null]
  relative_path varchar [not null, note: '/-separated; passes the cloud path rules (cloud.md § Snapshots)']
  sha256 char(64) [not null]
  size int [not null]
  mtime timestamp [not null]

  indexes {
    (snapshot_id, relative_path) [pk]
    sha256
  }
}

Table game_cloud_mapping {
  cloud_account_id uuid [not null]
  game_id uuid [not null]
  remote_user_game_id uuid [not null]
  mapped_at timestamp [not null]

  indexes {
    (cloud_account_id, game_id) [pk]
    game_id [note: 'not in the original plan: a purge looks up the mappings of a game through the foreign key']
  }
}

Table sync_outbox {
  id uuid [primary key]
  cloud_account_id uuid [not null]
  kind varchar [not null, note: 'session.upsert | session.delete | snapshot.upload | game.resolve | profile.update | privacy.update']
  entity_id uuid [not null]
  payload text [null, note: 'JSON (CHECK json_valid); NULL for the M6 kinds, whose data is read from the database at send time; snapshot.upload holds upload progress']
  attempts int [not null, default: 0]
  next_attempt_at timestamp [not null]
  last_error text [null]
  created_at timestamp [not null]

  indexes {
    (cloud_account_id, next_attempt_at)
    (cloud_account_id, kind, entity_id) [unique, note: 'coalesce duplicate work']
  }
}

Table sync_rejection {
  id uuid [primary key]
  cloud_account_id uuid [not null]
  kind varchar [not null, note: 'the outbox kind of the rejected row']
  entity_id uuid [not null]
  code varchar [not null, note: 'the code from the server, such as sessions.too_long']
  message text [null]
  rejected_at timestamp [not null]

  indexes {
    (cloud_account_id, rejected_at)
  }
}

Ref: cloud_accounts.local_user_id > local_users.id
Ref: game.added_by_id > local_users.id
Ref: game_session.game_id > game.id
Ref: game_session.local_user_id > local_users.id
Ref: theme_profile.local_user_id > local_users.id
Ref: local_users.active_theme_profile_id > theme_profile.id
Ref: user_settings.local_user_id > local_users.id
Ref: game_launch_config.game_id > game.id
Ref: game_processes.game_id > game.id
Ref: game_backup_config.game_id - game.id
Ref: backup_snapshot.game_id > game.id
Ref: backup_snapshot.session_id > game_session.id
Ref: backup_snapshot_file.snapshot_id > backup_snapshot.id
Ref: backup_snapshot_file.sha256 > backup_blob.sha256
Ref: game_cloud_mapping.cloud_account_id > cloud_accounts.id [delete: cascade]
Ref: game_cloud_mapping.game_id > game.id [delete: cascade]
Ref: sync_outbox.cloud_account_id > cloud_accounts.id [delete: cascade]
Ref: sync_rejection.cloud_account_id > cloud_accounts.id [delete: cascade]
```

## Changes from the original plan

| Table / column                                   | Change    | Reason                                                                                  |
|--------------------------------------------------|-----------|-----------------------------------------------------------------------------------------|
| `local_users.avatar_path`, `avatar_updated_at`   | added     | Profile picture syncs both ways with the cloud (last write wins)                        |
| `cloud_accounts.remote_device_id`                | added     | The server identifies this install by device; needed to revoke it                       |
| `cloud_accounts.is_active` → `status`            | replaced  | Three states are needed: active, needs re-auth after a revoked token, disconnected      |
| `cloud_accounts.plain_http_acknowledged`         | added     | The user confirms the plain-HTTP warning once per server ([ADR 0003])                   |
| `game.imported_seconds`                          | added     | v2 playtime with no sessions behind it ([ADR 0009])                                     |
| `game.legacy_key`                                | added     | The same v2 data imported on two PCs counts once in the cloud ([ADR 0010])              |
| `game.icon_source`                               | added     | A later "icon from the executable" refresh needs the shortcut's icon hint, often the only local icon of a game that starts through a URI ([ADR 0020]) |
| `game_session.source`                            | added     | Manual sessions replace hand-editing of total playtime; `imported` marks the v2 last session |
| `game_session.visibility`                        | added     | The privacy mode is fixed at session start; sync sends it along                        |
| `theme_profile.is_builtin`                       | added     | Built-in themes are read-only and re-seeded on upgrade                                  |
| `game_launch_config.kind`, `executable_path` → `target` | changed | Supports URI launches (`steam://…`) next to executables                         |
| `game_launch_config.is_default`                  | added     | The Play button needs a default; a partial unique index allows one per game             |
| `game_launch_config.target_key`                  | added     | Two spellings of one path (`/a/./b`, `C:/A/B` and `c:\a\b`) must count as one game. Rust normalises the path, because SQLite cannot |
| `game_launch_config.confirmed_hash`              | added     | The launcher starts a new or changed config only after a native confirmation; the hash records what the user approved, and the page cannot set it ([ADR 0018]) |
| `game_processes.process_name` → `match_kind` + `value` | changed | Linux and Proton need path, folder and cmdline matching, not only the exe name ([ADR 0015]) |
| `game_backup_config`                             | new       | Per-game save path and triggers, as in v2's remote backup settings. Separate auto and manual retention: newest N and/or newer than X days ([ADR 0028], [ADR 0029]) |
| `game_backup_config.created_at`                  | added     | Like every other table; the export carries it ([ADR 0031])                              |
| `backup_blob`, `backup_snapshot`, `backup_snapshot_file` | new | Content-addressed local backups ([ADR 0006], [ADR 0028])                           |
| `backup_snapshot.skipped_count`                  | added     | The snapshot list shows that a snapshot left files out ([ADR 0028])                     |
| `game_backup_config.cloud_sync`, `backup_snapshot.cloud_synced_at` | deferred | Cloud columns; migration 0007 leaves them out, and M7 (save sync) adds them     |
| `game_cloud_mapping`                             | new       | Maps a local game to a remote `user_game` for each account                              |
| `sync_outbox`                                    | new       | Offline-first sync ([sync.md](../architecture/sync.md))                                 |
| `cloud_accounts.session_sync`                    | added     | The backfill choice **None**, and the session sync toggle in Settings → Cloud ([ADR 0047]) |
| `cloud_accounts.backfill_choice`                 | added     | Migration 0009: the answer to the backfill question; **From now on** changes no other data, so the answer is kept here ([ADR 0047]) |
| `cloud_accounts.server_url` without a base path  | changed   | The server serves from the root; a path is refused when the URL is normalized ([ADR 0044]) |
| `sync_rejection`                                 | new       | The sync details show what the server refused after the outbox row is gone; the newest 200 per account are kept ([ADR 0047]) |

## Notes

- **Circular reference.** `local_users.active_theme_profile_id` and `theme_profile.local_user_id` refer to each
  other. Insert the user first with a `NULL` theme, then seed the built-in themes. A new install keeps `NULL`, which
  means System mode ([ADR 0017]).
  - `theme_profile.local_user_id` is `ON DELETE CASCADE`: themes are the user's own preferences, like
    `user_settings`.
  - `local_users.active_theme_profile_id` is `ON DELETE SET NULL`: deleting the active theme returns to System mode.
- **Theme names** are unique per user without regard to case. The index uses `COLLATE NOCASE`, which folds ASCII
  only; the core also compares Unicode lower-case before it writes.
- **Built-in themes** are not in a migration. The core seeds them on every start under fixed ids
  ([desktop.md § Themes](../architecture/desktop.md#themes)).
- **Launch confirmation.** `game_launch_config.confirmed_hash` is `NULL` (not confirmed) or exactly 32 bytes. The
  launcher compares it with the hash of the current fields before each launch, so a stale value never matches, and
  `launch_configs_update` clears it. No IPC command reads or writes it ([ADR 0018]).
- **Icon hint.** `game.icon_source` is `NULL` for a game added from its executable, which uses the default launch
  config's target. For a game added from a shortcut it holds the shortcut's icon hint as JSON
  (`{"file":{"path":"…","index":0}}` or `{"theme":{"name":"…"}}`), valid and at most 64 KiB. The core checks the value
  again, as text, every time it reads it ([ADR 0019], [ADR 0020]).
- **Soft delete of games.** `game.is_deleted` hides the game and stops tracking it, but keeps its sessions, so totals
  and history survive an accidental delete. Settings → Data lists deleted games, restores them, and purges them after
  a native confirmation ([ADR 0050]).
- **Hash cache for backups.** The rows `(relative_path, size, mtime) → sha256` of the game's newest snapshot act as
  the hash cache. No separate table is needed.
- **Save backups (migration 0007).** Migration 0007 creates `game_backup_config`, `backup_blob`, `backup_snapshot` and
  `backup_snapshot_file`, without the cloud columns of M7 ([ADR 0028]). Foreign keys:
  - `game_backup_config.game_id`: `ON DELETE CASCADE`.
  - `backup_snapshot.game_id`: `ON DELETE RESTRICT`, like `game_session.game_id`. A game with snapshots cannot be
    hard-deleted; a replace import keeps it as a soft-deleted game.
  - `backup_snapshot.session_id`: `ON DELETE SET NULL`, because `sessions_delete` can delete the session.
  - `backup_snapshot_file.snapshot_id`: `ON DELETE CASCADE`.
  - `backup_snapshot_file.sha256`: `ON DELETE RESTRICT`. Garbage collection can never delete the row of a blob that a
    snapshot references ([ADR 0029]).
  - The `CHECK` constraints repeat the ranges of [ADR 0028] and [ADR 0029], and `trigger` in `auto`, `manual`,
    `pre_restore`.
- **Totals.** The view `game_totals` (migration 0001) is the one place that computes a total: the seconds of every
  ended session plus `game.imported_seconds`. A running session does not count; the UI adds its clock. Stats by day
  never use the view, because `imported_seconds` has no date ([ADR 0022]).
- **Overlaps.** The schema does not stop two sessions of one game from overlapping. The core refuses a manual session
  that overlaps any session of its game, and an import skips a session that does ([ADR 0025]).
- **Internal state.** `application_settings` also holds rows that are not settings: `legacy.imported_at` and
  `legacy.offer_dismissed_at`, as epoch milliseconds, and `backups.root_dir`, the absolute path of a backups root that
  the user chose (no row = the default root, [ADR 0030]). They are not in the settings registry, and an export leaves
  them out ([desktop.md § Settings](../architecture/desktop.md#settings)).
- **Cloud sync (migration 0008).** Migration 0008 creates `cloud_accounts` (with `session_sync`), `game_cloud_mapping`,
  `sync_outbox` and `sync_rejection` ([ADR 0047]). Foreign keys:
  - `game_cloud_mapping.game_id` and `game_cloud_mapping.cloud_account_id`: `ON DELETE CASCADE`. A purged game loses
    its mapping, and so does a forgotten account.
  - `sync_outbox.cloud_account_id` and `sync_rejection.cloud_account_id`: `ON DELETE CASCADE`. **Forget server** deletes
    the account row, and its outbox and rejections go with it.
  - `sync_outbox` has no foreign key to the row it names (`entity_id`): a `session.delete` must outlive its session.
  - In M6 only one `cloud_accounts` row may exist ([ADR 0044]). The refresh token is not in the database: it is the
    secret `cloud_refresh.<cloud_account_id>` ([desktop.md § Settings](../architecture/desktop.md#settings)).
  - `sync_rejection` keeps the newest 200 rows per account; the core deletes older ones when it adds a row. Like
    `sync_outbox`, it has no foreign key to the row it names.
  - `game_cloud_mapping(game_id)` has an index, because its primary key starts with the account and a purge looks the
    mappings up by game.
  - The `kind` CHECK of `sync_outbox` and `sync_rejection` lists every kind of the table above, also the ones that M7
    and M8 write (`snapshot.upload`, `profile.update`, `privacy.update`), so they need no migration. The CHECKs also
    cover `cloud_accounts.status`, `session_sync`, `plain_http_acknowledged`, the 16-byte IDs and a `server_url` of 1 to
    2048 characters.
- **Backfill choice (migration 0009).** Migration 0009 adds `cloud_accounts.backfill_choice` (`all`, `from_now`,
  `none` or `NULL`). `From now on` changes no data, so the answer cannot be read from the outbox or from
  `session_sync`; without the column the desktop would ask again at every start. A new pairing with the same server
  keeps the answer. A pairing for another remote user makes a new account row, which asks again.
- **Tables that no migration creates yet.** The cloud columns of the backup tables come with M7. M3 added no migration.

[ADR 0003]: ../decisions/0003-plain-http-allowed.md
[ADR 0006]: ../decisions/0006-content-addressed-backups.md
[ADR 0009]: ../decisions/0009-legacy-import-v2-only-with-last-session.md
[ADR 0010]: ../decisions/0010-rankings-count-every-source.md
[ADR 0015]: ../decisions/0015-default-matchers-name-and-folder.md
[ADR 0017]: ../decisions/0017-built-in-dark-and-light-themes.md
[ADR 0018]: ../decisions/0018-launch-confirmations.md
[ADR 0019]: ../decisions/0019-shortcut-import.md
[ADR 0020]: ../decisions/0020-sgdb-images-and-game-identity.md
[ADR 0022]: ../decisions/0022-time-zones-and-dst-for-stats.md
[ADR 0025]: ../decisions/0025-manual-sessions-and-session-deletion.md
[ADR 0028]: ../decisions/0028-save-snapshots-and-restore.md
[ADR 0029]: ../decisions/0029-retention-and-blob-garbage-collection.md
[ADR 0030]: ../decisions/0030-the-backups-root-and-moving-it.md
[ADR 0031]: ../decisions/0031-export-format-version-2-and-the-import-review.md
[ADR 0044]: ../decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
[ADR 0047]: ../decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
[ADR 0050]: ../decisions/0050-the-deleted-games-view-on-the-desktop.md
