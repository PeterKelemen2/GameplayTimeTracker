# Cloud schema (Postgres)

This schema is based on the original plan. The tables after it list each change and the reason for it.

- All IDs are UUIDv7, made in Rust, and all times are `timestamptz`. Seeded roles and permissions have fixed UUIDs
  written in the migration.
- Each milestone adds one migration with its own tables ([§ Migrations and tests](#migrations-and-tests),
  [ADR 0036]). This file shows the full schema of every milestone.
- "Ownership-scoped" tables have a `user_id` column, and every query on them filters by it
  ([cloud.md § Roles and permissions](../architecture/cloud.md#roles-and-permissions)).

```dbml
Table users {
  id uuid [primary key]
  email varchar [unique, not null, note: 'trimmed, NFC-normalized and stored lower-cased; at most 254 bytes; the login name']
  username varchar [not null, note: 'display handle, stored after NFKC; unique on its NFKC, lower-cased form']
  password_hash varchar [not null, note: 'Argon2id PHC string']
  display_name varchar
  profile_picture_blob_id uuid [null, note: 'created in M5 without its foreign key; M7 adds it with blobs']
  profile_picture_updated_at timestamptz [null]
  default_visibility varchar [not null, default: 'public', note: 'public | private']
  private_mode_until timestamptz [null, note: 'private session; NULL = off, infinity = until turned off']
  storage_quota_bytes bigint [null, note: 'NULL = unlimited; at least 0']
  must_change_password boolean [not null, default: false, note: 'set when an admin resets the password']
  is_active boolean [not null, default: true]
  created_at timestamptz [not null]
  updated_at timestamptz

  indexes {
    `lower(normalize(username, NFKC))` [unique]
  }
}

Table private_mode_periods {
  user_id uuid [not null]
  started_at timestamptz [not null]
  ended_at timestamptz [null, note: 'NULL while private mode is on']

  indexes {
    (user_id, started_at) [pk]
  }
}

Table roles {
  id uuid [primary key]
  name varchar [unique, not null]
  description varchar
}

Table permissions {
  id uuid [primary key]
  name varchar [unique, not null]
  description varchar
}

Table user_roles {
  user_id uuid [not null]
  role_id uuid [not null]

  indexes {
    (user_id, role_id) [pk]
    role_id
  }
}

Table role_permissions {
  role_id uuid [not null]
  permission_id uuid [not null]

  indexes {
    (role_id, permission_id) [pk]
    permission_id
  }
}

Table invites {
  id uuid [primary key]
  token_hash varchar [unique, not null, note: 'sha256 hex of the token; the token itself is never stored']
  created_by_user_id uuid [not null]
  role_id uuid [not null]
  expires_at timestamptz [not null]
  used_by_user_id uuid [null]
  used_at timestamptz [null]
  created_at timestamptz [not null]

  indexes {
    created_by_user_id
    role_id
    used_by_user_id
  }
}

Table devices {
  id uuid [primary key]
  user_id uuid [not null]
  name varchar [not null]
  platform varchar [null, note: 'windows | linux']
  client_version varchar [null]
  can_upload boolean [not null, default: true]
  can_download boolean [not null, default: true]
  last_seen timestamptz
  revoked_at timestamptz
  created_at timestamptz [not null]

  indexes {
    user_id
  }
}

Table auth_sessions {
  id uuid [primary key]
  user_id uuid [not null]
  device_id uuid [null, note: 'NULL for web sessions; created in M5 without its foreign key; M6 adds it with devices']
  session_type varchar [not null, note: 'web | device; a web session never has a device_id, and (M6) a device session always has one (CHECK)']
  token_hash varchar [null, note: 'sha256 hex of the secret. web: cookie token; device: current access token']
  access_expires_at timestamptz [null]
  refresh_token_hash varchar [null, note: 'device only; rotated on every use (compare-and-swap)']
  previous_refresh_token_hash varchar [null, note: 'the token replaced by the last rotation; replay detection']
  refresh_rotated_at timestamptz [null, note: 'start of the 2-minute retry grace']
  expires_at timestamptz [not null, note: 'web: 30 days sliding; device: 90 days sliding, renewed on every refresh']
  last_used_at timestamptz [note: 'written at most every 5 minutes']
  last_ip inet
  user_agent varchar [note: 'stored at login, at most 256 bytes']
  revoked_at timestamptz
  created_at timestamptz [not null]

  indexes {
    user_id
    device_id
  }
}

Table oauth_authorization_codes {
  code_hash varchar [primary key]
  user_id uuid [not null]
  device_name varchar [not null]
  redirect_uri varchar [not null]
  code_challenge varchar [not null, note: 'S256 only']
  expires_at timestamptz [not null, note: '60 s']
  used_at timestamptz [null]
  session_id uuid [null, note: 'session created by the exchange; revoked if the code is reused']
  created_at timestamptz [not null]

  indexes {
    expires_at
    user_id
  }
}

Table oauth_refresh_grace {
  session_id uuid [primary key]
  replaced_hash varchar [not null, note: 'sha256 hex of the refresh secret that the rotation replaced']
  nonce bytea [not null, note: '96-bit ChaCha20-Poly1305 nonce']
  ciphertext bytea [not null, note: 'the token response, encrypted under a key derived from the old refresh secret']
  expires_at timestamptz [not null, note: 'the rotation time plus 2 minutes']
  created_at timestamptz [not null]

  indexes {
    expires_at
  }
}

Table server_settings {
  key varchar [primary key, note: 'M5: registration_mode, setup_token.<sha256 hex>']
  value jsonb [not null]
  updated_at timestamptz
}

Table games {
  id uuid [primary key]
  name varchar [not null, note: 'SGDB name, or the name sent without a key (at most 200 characters); 1 to 500 characters (CHECK)']
  release_year int
  merged_into_game_id uuid [null, note: 'set by admin merge; row kept as a redirect']
  verified_at timestamptz [null, note: 'NULL = SGDB ID not checked yet; excluded from shared stats']
  created_at timestamptz [not null]
  updated_at timestamptz

  indexes {
    merged_into_game_id
  }
}

Table game_external_ids {
  id uuid [primary key]
  game_id uuid [not null]
  provider varchar [not null, note: 'sgdb (authoritative); steam, gog… later. CHECK: sgdb only until a migration widens it']
  external_id varchar [not null, note: 'for sgdb: a positive integer of at most 2^53 - 1, as decimal text (CHECK)']

  indexes {
    (provider, external_id) [unique]
    game_id
  }
}

Table user_games {
  id uuid [primary key]
  user_id uuid [not null]
  game_id uuid [null, note: 'NULL = unidentified']
  display_name varchar [not null]
  auto_keep_last int [null]
  auto_keep_days int [null, default: 30]
  auto_keep_rule varchar [not null, default: 'or']
  manual_keep_last int [null]
  manual_keep_days int [null]
  manual_keep_rule varchar [not null, default: 'or']
  deleted_at timestamptz [null]
  created_at timestamptz [not null]
  updated_at timestamptz

  indexes {
    (user_id, game_id) [unique, note: 'partial: WHERE game_id IS NOT NULL AND deleted_at IS NULL']
    user_id
    game_id [note: 'per-game rankings and shared stats']
  }
}

Table device_game_mappings {
  id uuid [primary key]
  device_id uuid [not null]
  local_game_id uuid [not null]
  user_game_id uuid [not null]
  created_at timestamptz [not null]

  indexes {
    (device_id, local_game_id) [unique]
    user_game_id
  }
}

Table blobs {
  id uuid [primary key]
  user_id uuid [not null]
  sha256 char(64) [not null]
  size bigint [not null]
  storage_key uuid [unique, not null, note: 'server-generated; file name on disk']
  unreferenced_since timestamptz [null, note: 'set on create and when the last reference goes; GC waits 24 h']
  created_at timestamptz [not null]

  indexes {
    (user_id, sha256) [unique]
    unreferenced_since [note: 'partial: WHERE unreferenced_since IS NOT NULL']
  }
}

Table save_snapshots {
  id uuid [primary key]
  user_id uuid [not null]
  user_game_id uuid [not null]
  device_id uuid [null, note: 'NULL if created from the web UI']
  client_snapshot_id uuid [null]
  trigger varchar [not null, note: 'auto | manual | pre_restore | cloud_restore']
  file_count int [not null]
  total_size bigint [not null]
  client_created_at timestamptz [not null]
  deleted_at timestamptz [null, note: 'trash']
  created_at timestamptz [not null]

  indexes {
    (device_id, client_snapshot_id) [unique]
    (user_game_id, client_created_at)
    deleted_at [note: 'partial: WHERE deleted_at IS NOT NULL, for the trash purge']
  }
}

Table save_snapshot_entries {
  snapshot_id uuid [not null]
  path varchar [not null]
  blob_id uuid [not null]
  mtime timestamptz [not null]

  indexes {
    (snapshot_id, path) [pk]
    blob_id
  }
}

Table upload_sessions {
  id uuid [primary key]
  user_id uuid [not null]
  device_id uuid [null, note: 'NULL for web uploads (avatar)']
  expected_size bigint [not null]
  expected_sha256 char(64) [not null]
  received_size bigint [not null, default: 0]
  status varchar [not null, note: 'open | completed | failed | expired']
  blob_id uuid [null, note: 'set on completion']
  expires_at timestamptz [not null]
  created_at timestamptz [not null]

  indexes {
    (user_id, status)
    expires_at [note: 'partial: WHERE status = \'open\'']
  }
}

Table game_sessions {
  id uuid [primary key]
  user_id uuid [not null]
  user_game_id uuid [not null]
  device_id uuid
  local_session_id uuid [null, note: 'idempotency key from the desktop; UUIDv5 from the v2 data for imported sessions']
  started_at timestamptz [not null]
  ended_at timestamptz [not null]
  source varchar [not null, default: 'tracked', note: 'tracked | manual | imported']
  visibility varchar [not null, default: 'private']
  created_at timestamptz [not null]

  indexes {
    (device_id, local_session_id) [unique]
    (user_id, local_session_id) [unique, note: 'partial: WHERE source = \'imported\'; the same v2 data counts once per user']
    (user_game_id, started_at)
    (user_id, started_at)
  }
}

Table live_sessions {
  device_id uuid [not null]
  user_game_id uuid [not null]
  user_id uuid [not null]
  started_at timestamptz [not null]
  last_heartbeat_at timestamptz [not null]
  visibility varchar [not null, note: 'the more restrictive of the client value and the server setting']

  indexes {
    (device_id, user_game_id) [pk]
    last_heartbeat_at
  }
}

Table imported_offsets {
  user_id uuid [not null]
  legacy_key uuid [not null, note: 'UUIDv5 from the v2 entry; see legacy-import.md']
  user_game_id uuid [not null]
  device_id uuid [not null, note: 'the device that sent it first; the offset follows its mapping']
  seconds bigint [not null]
  created_at timestamptz [not null]

  indexes {
    (user_id, legacy_key) [pk]
    user_game_id
    device_id
  }
}

Table user_game_daily_totals {
  user_id uuid [not null]
  user_game_id uuid [not null]
  game_id uuid [null, note: 'copied from user_games; updated on identify and merge']
  day date [not null, note: 'UTC']
  tracked_seconds bigint [not null, default: 0, note: 'public play only; overlaps merged, then attributed tracked > manual > imported']
  manual_seconds bigint [not null, default: 0]
  imported_seconds bigint [not null, default: 0, note: 'the dated v2 last session; offsets are in imported_offsets']

  indexes {
    (user_game_id, day) [pk]
    (game_id, day)
    (user_id, day)
  }
}

Table admin_save_unlocks {
  id uuid [primary key]
  admin_user_id uuid [not null]
  user_game_id uuid [not null]
  expires_at timestamptz [not null, note: '15 minutes']
  created_at timestamptz [not null]

  indexes {
    (admin_user_id, user_game_id)
  }
}

Table sgdb_cache {
  cache_key varchar [primary key]
  response jsonb [not null]
  fetched_at timestamptz [not null]

  indexes {
    fetched_at
  }
}

Table audit_log {
  id uuid [primary key]
  actor_user_id uuid [null]
  action varchar [not null, note: 'user.create, role.set, invite.create, device.revoke, catalog.merge, …']
  target_type varchar
  target_id uuid
  details jsonb [null, note: 'for example the snapshot ID of an admin download']
  ip inet
  created_at timestamptz [not null, note: 'append-only: triggers refuse UPDATE, DELETE and TRUNCATE']

  indexes {
    created_at
    (target_type, target_id)
    actor_user_id
  }
}

Ref: user_roles.user_id > users.id [delete: cascade]
Ref: user_roles.role_id > roles.id [delete: restrict]
Ref: role_permissions.role_id > roles.id [delete: cascade]
Ref: role_permissions.permission_id > permissions.id [delete: cascade]
Ref: invites.created_by_user_id > users.id [delete: cascade]
Ref: invites.role_id > roles.id [delete: restrict]
Ref: invites.used_by_user_id > users.id [delete: set null]

Ref: devices.user_id > users.id
Ref: auth_sessions.user_id > users.id [delete: cascade]
Ref: auth_sessions.device_id > devices.id // added by the M6 migration
Ref: oauth_authorization_codes.user_id > users.id
Ref: oauth_refresh_grace.session_id - auth_sessions.id [delete: cascade]

Ref: game_external_ids.game_id > games.id
Ref: games.merged_into_game_id > games.id
Ref: user_games.user_id > users.id
Ref: user_games.game_id > games.id
Ref: device_game_mappings.device_id > devices.id
Ref: device_game_mappings.user_game_id > user_games.id

Ref: blobs.user_id > users.id
Ref: users.profile_picture_blob_id - blobs.id // added by the M7 migration
Ref: save_snapshots.user_id > users.id
Ref: save_snapshots.user_game_id > user_games.id
Ref: save_snapshots.device_id > devices.id
Ref: save_snapshot_entries.snapshot_id > save_snapshots.id
Ref: save_snapshot_entries.blob_id > blobs.id
Ref: upload_sessions.user_id > users.id
Ref: upload_sessions.device_id > devices.id
Ref: upload_sessions.blob_id > blobs.id

Ref: game_sessions.user_id > users.id
Ref: game_sessions.user_game_id > user_games.id
Ref: game_sessions.device_id > devices.id
Ref: live_sessions.device_id > devices.id
Ref: live_sessions.user_game_id > user_games.id
Ref: live_sessions.user_id > users.id
Ref: audit_log.actor_user_id > users.id [delete: no action]
Ref: private_mode_periods.user_id > users.id
Ref: imported_offsets.user_id > users.id
Ref: imported_offsets.user_game_id > user_games.id
Ref: imported_offsets.device_id > devices.id
Ref: user_game_daily_totals.user_id > users.id
Ref: user_game_daily_totals.user_game_id > user_games.id
Ref: user_game_daily_totals.game_id > games.id
Ref: admin_save_unlocks.admin_user_id > users.id
Ref: admin_save_unlocks.user_game_id > user_games.id
```

Postgres does not index foreign keys on its own. Every foreign key that a delete, a join or a cleanup job uses has an
index above. Without one, deleting a user or a device scans the whole child table.

The M6 migration also repeats the server's input rules as `CHECK` constraints, where a bad row would be a bug:

- Names: `devices.name` 1 to 64 characters, `user_games.display_name` 1 to 200, `games.name` 1 to 500
  (`char_length`).
- Enums: `devices.platform` (`windows` or `linux`), `game_sessions.source`, `game_sessions.visibility`,
  `user_games.auto_keep_rule` and `manual_keep_rule`, `game_external_ids.provider` (`sgdb`).
- Ranges: `devices.client_version` 1 to 32 characters, `games.release_year` 1 to 9999, the keep counts and days of
  `user_games`, `imported_offsets.seconds` 0 to 360 000 000.
- Shapes: an SGDB `external_id`, `oauth_authorization_codes.code_challenge` (43 characters), `redirect_uri` (at most
  64), `oauth_refresh_grace.nonce` (12 bytes) and `replaced_hash` (64), `sgdb_cache.cache_key` (`search:` or `game:`
  prefix).
- Sessions: `started_at` from 2000-01-01, `ended_at > started_at`, and at most 7 days long.
- `games.merged_into_game_id` is not the row's own `id`.
- No `ON DELETE` rule except `oauth_refresh_grace.session_id` (`CASCADE`): M6 deletes no user, device, game or user
  game, so everything else is `NO ACTION`.

## Migrations and tests

The server embeds its migrations (`sqlx::migrate!`) and runs them at start, then the bootstrap, under one
session-level advisory lock, so several replicas can start at once ([ADR 0036]). Each milestone adds one migration
in `crates/cloud-server/migrations/` with its own tables. The M5 tables already have every column shown above, so a
later migration adds tables, foreign keys and checks, not columns to them.

| Migration    | Tables                                                                                                 |
|--------------|--------------------------------------------------------------------------------------------------------|
| M5 (`0001`)  | `users`, `roles`, `permissions`, `user_roles`, `role_permissions`, `invites`, `auth_sessions`, `server_settings`, `audit_log` |
| M6 (`0002`)  | `devices`, `oauth_authorization_codes`, `oauth_refresh_grace`, `games`, `game_external_ids`, `user_games`, `device_game_mappings`, `game_sessions`, `imported_offsets`, `sgdb_cache` (moved from M8, [ADR 0046]); the foreign key `auth_sessions.device_id` (`NO ACTION`) and a `CHECK` that a `device` session has a `device_id` ([ADR 0043]) |
| M7 (planned) | `blobs`, `save_snapshots`, `save_snapshot_entries`, `upload_sessions`, `admin_save_unlocks`; the foreign key `users.profile_picture_blob_id` |
| M8 (planned) | `private_mode_periods`, `live_sessions`, `user_game_daily_totals`                                      |

The tables of M6 to M8 follow the [roadmap](../roadmap.md); a milestone may move one when it is built.

- **Seed data.** The M5 migration seeds the roles `admin` and `user` and the permissions `users.manage`,
  `server.settings`, `audit.read`, `catalog.merge`, `stats.view_public`, `files.read_any` and `storage.view`.
  `admin` gets all of them, `user` gets `stats.view_public`. Later milestones only add grants.
- **Append-only audit log.** `audit_log` has a `BEFORE UPDATE OR DELETE … FOR EACH ROW` trigger and a
  `BEFORE TRUNCATE … FOR EACH STATEMENT` trigger that raise an exception. The server uses one database user that owns
  the tables, so a `REVOKE` would not bind it; the trigger does. It guards against app bugs and SQL injection through
  the app, not against the owner or a superuser, who can drop it. The example setup connects as a role that is not a
  superuser, and the server logs a warning at start when its role is one ([ADR 0042]).
- **Delete rules.** M5 never deletes a user (admins disable users), but the rules say what a later feature that does
  must handle:
  - What belongs to a user goes with it: `user_roles`, `auth_sessions` and the invites that the user created
    (`CASCADE`).
  - An invite that a user redeemed stays, without the user (`SET NULL`).
  - Audit entries are history. A user with audit entries cannot be deleted (`NO ACTION`), and the trigger refuses to
    change the entries.
  - A role that users or invites hold cannot be deleted (`RESTRICT`). Its grants go with it (`CASCADE`).
- **Queries** are runtime `sqlx::query` and `query_as` with binds, not the `query!` macros, so the build needs no
  database.
- **Pool.** `GTT_DB_MAX_CONNECTIONS` connections (default 10); acquiring one times out after 5 s.

### Running the DB tests

DB tests use `#[sqlx::test]`: each test gets a fresh database, and the tests run in parallel. They need a running
Postgres named by `DATABASE_URL`. `docker/compose.test.yml` runs the pinned Postgres 17 image, the same one as the
Linux CI job, on `127.0.0.1:55432`, with its data on a tmpfs and a fixed, test-only password. It is for tests only.

```sh
docker compose -f docker/compose.test.yml up -d
DATABASE_URL=postgres://gtt_test:gtt_test@127.0.0.1:55432/gtt_test cargo test -p cloud-server
docker compose -f docker/compose.test.yml down
```

Without `DATABASE_URL`, `cargo test` passes without Docker: the build script of `cloud-server` then compiles each
DB test with `#[ignore]`, and the test output lists it as `ignored, DB test: set DATABASE_URL …`. Setting or clearing
`DATABASE_URL` rebuilds the crate. A DB test is written inside the `db_test!` macro
(`crates/cloud-server/src/testing.rs`), which adds `#[sqlx::test]` and the ignore rule. The Linux CI job sets
`DATABASE_URL` and runs the DB tests against the same image as a service container. The Windows CI job skips them,
because the server runs only on Linux.

## Changes from the original plan

| Table / column                                     | Change   | Reason                                                                                                 |
|----------------------------------------------------|----------|--------------------------------------------------------------------------------------------------------|
| `stored_files`, `file_versions`                    | replaced | Content-addressed snapshots ([ADR 0006]): `blobs` + `save_snapshots` + `save_snapshot_entries`. A snapshot is a version, and versioning and soft-delete work at snapshot level. |
| `users.profile_picture_file_id` → `profile_picture_blob_id` | changed | Avatars are blobs too. The timestamp drives two-way sync.                                       |
| `users.default_visibility`, `private_mode_until`   | added    | Spotify-like private session; the server is authoritative                                              |
| `users.storage_quota_bytes`                        | added    | Optional admin quota                                                                                   |
| `devices.public_key`                               | removed  | PKCE plus opaque rotating tokens need no device key. Bring it back if device-bound tokens (DPoP) are added later. |
| `devices.can_upload`, `can_download`, `platform`, `client_version` | added | Per-device permissions; support and diagnostics                                     |
| `auth_sessions.token_hash`, `access_expires_at`, `last_used_at`, `last_ip`, `user_agent` | added | One table for web and device sessions. Lets users see "where am I logged in". |
| `oauth_authorization_codes`                        | new      | Short-lived PKCE codes                                                                                 |
| `invites`, `server_settings`, `audit_log`          | new      | Registration modes, admin-editable settings, record of admin actions                                    |
| `games.merged_into_game_id`                        | added    | Admin merge keeps old IDs resolvable                                                                   |
| `user_games.auto_keep_*`, `manual_keep_*`, `deleted_at`; unique `(user_id, game_id)` | added | Cloud retention, with the same policy shape as the desktop; one `user_game` per identified game per user |
| `users.must_change_password`                       | added    | Admins reset passwords by hand (no email); the user must pick a new one at next login |
| `upload_sessions.expected_sha256` not null, `received_size`, `blob_id` | changed | The hash is needed for deduplication and verification; tracks resume offset          |
| `game_sessions.local_session_id`, `source`; `ended_at` not null | changed | Idempotent sync. Only finished sessions are stored here.                                 |
| `live_sessions`                                    | new      | Presence data for running sessions, kept apart from history                                            |
| `sgdb_cache`                                       | new      | SGDB proxy cache                                                                                       |
| `users.username` unique on normalized form         | changed  | `Admin` and `admin` must not both exist on the public feed                                             |
| `auth_sessions.previous_refresh_token_hash`, `refresh_rotated_at` | added | A retried refresh is not mistaken for theft, and a random secret cannot revoke a session |
| `oauth_authorization_codes.session_id`             | added    | A reused code revokes the session it created (RFC 6749 §4.1.2)                                         |
| `oauth_refresh_grace`                              | new      | The new token pair of the 2-minute retry grace, encrypted, so a lost refresh answer works on every replica and after a restart, and a dump cannot decrypt it ([ADR 0043]) |
| `auth_sessions`: a `device` session has a `device_id` (CHECK) | added | Bearer auth and revocation join the device; a device session without one would escape a device revoke ([ADR 0043]) |
| `games.verified_at`                                | added    | Catalog rows that were not checked against SGDB stay out of shared stats                               |
| `blobs.unreferenced_since`                         | added    | GC grace period, so GC never deletes a blob that a commit is about to reference                        |
| `audit_log.details`, append-only                   | changed  | Records what was downloaded; admins cannot erase their own entries. A trigger enforces it ([ADR 0036]) |
| `private_mode_periods`                             | new      | The server can tell whether private mode covered a session that synced late                            |
| `user_game_daily_totals`                           | new      | Rankings and public totals read a rollup instead of scanning every session. Seconds per source, overlaps merged ([ADR 0010]) |
| `imported_offsets`                                 | new      | Legacy v2 playtime ([ADR 0009]), deduplicated per user by `legacy_key`, so the same data imported on two PCs counts once ([ADR 0010]) |
| `game_sessions` partial unique `(user_id, local_session_id)` for imported sessions | added | The imported v2 last session counts once per user ([ADR 0010]) |
| `admin_save_unlocks`                               | new      | The 15-minute save unlock works with several replicas                                                  |
| indexes on foreign keys and cleanup columns        | added    | Postgres does not create them on its own                                                               |

## Token format

Web, access and refresh tokens use the format `<session_id>.<256-bit random secret, base64url>`, and only
`sha256(secret)` is stored, as lower-case hex. `session_id` is the hyphenated UUID of the `auth_sessions` row, and the
secret is 32 random bytes in base64url without padding (43 characters). The hash is taken over the secret's base64url
text as sent, not over the decoded bytes; setup and invite tokens are hashed the same way. A malformed token counts as
no session ([ADR 0038]).

The session ID prefix makes the lookup a primary-key read. The secret is then compared in constant time:

| Secret matches                     | Result                                                                    |
|------------------------------------|---------------------------------------------------------------------------|
| `refresh_token_hash`               | Normal rotation: a compare-and-swap on `refresh_token_hash`, plus the grace row, in one transaction. If the swap changes no row, a concurrent refresh won: read the session again and go on as for the previous hash |
| `previous_refresh_token_hash`, within 2 minutes of `refresh_rotated_at` | A retry after a lost response: decrypt the `oauth_refresh_grace` row and return the same new pair again. A missing row, or one that does not decrypt, is `401`, and nothing is revoked |
| `previous_refresh_token_hash`, later | The old token was replayed: revoke the session and its device         |
| neither                            | `401`, and nothing is revoked                                             |

**The grace row.** Its key comes from HKDF-SHA256 over the old refresh secret's base64url text as sent, with the session
ID's 16 bytes as the salt and `"gtt refresh grace v1"` as the info (32 bytes). The cipher is ChaCha20-Poly1305 with a
random 96-bit nonce, and the associated data is the session ID's bytes followed by `replaced_hash`. The server never
stores the old secret, so only a client that presents it can make the server decrypt the row; a database dump or an
SQL read cannot. A cleanup task deletes expired rows every 10 minutes ([ADR 0043]).

Only a match with a hash that was really issued can revoke a session. If any wrong secret revoked it, anyone who knows
a session ID could log its user out.

[ADR 0006]: ../decisions/0006-content-addressed-backups.md
[ADR 0009]: ../decisions/0009-legacy-import-v2-only-with-last-session.md
[ADR 0010]: ../decisions/0010-rankings-count-every-source.md
[ADR 0036]: ../decisions/0036-postgres-schema-migrations-and-test-database.md
[ADR 0038]: ../decisions/0038-web-sessions-csrf-and-permission-checks.md
[ADR 0042]: ../decisions/0042-m5-security-review-decisions.md
[ADR 0043]: ../decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
[ADR 0046]: ../decisions/0046-sgdb-proxy-search-and-game-lookup-in-m6.md
