# 0047: Session sync: the outbox, the sync worker, the batch API, tombstones and the history backfill

**Status:** Accepted (2026-12-18)

## Context

[sync.md § Sessions] describes session sync: a local outbox written in the same transaction as the change, a worker
that drains it, a batch API keyed by `local_session_id`, server checks, per-user dedupe of imported sessions,
tombstones and a backfill question on first connect. M6 builds it, with the desktop's first cloud tables.

Open points: the desktop migration, which changes write to the outbox and when, the backfill choices, the batch
answers, the time format, how tombstones reach the server, the effective visibility before M8 has
`private_mode_periods`, and the worker's schedule, backoff and refresh handling.

Items marked (lead) were decided by the lead engineer during the M6 implementation planning, with the reason. The
other items were decided by the project owner or come from the docs.

## Decision

### Desktop migration 0008

- `cloud_accounts`: the columns of [desktop-schema.md], plus `session_sync` text, not null, default `'on'`,
  `CHECK (session_sync IN ('on', 'off'))`.
- `game_cloud_mapping`: foreign key to `game` `ON DELETE CASCADE`, foreign key to `cloud_accounts`
  `ON DELETE CASCADE`.
- `sync_outbox`: foreign key to `cloud_accounts` `ON DELETE CASCADE`.
- (lead) `sync_rejection`: `id`, `cloud_account_id` (foreign key, `ON DELETE CASCADE`), `kind`, `entity_id`, `code`,
  `message`, `rejected_at`. The newest 200 rows per account are kept. Reason: the sync details must show what the
  server refused after the outbox row is gone, and the list must not grow forever.

### What writes to the outbox

- An outbox row is written in the same SQLite transaction as the change:
  - the end of a tracked session (a normal end and crash recovery): `session.upsert`
  - a manual session added: `session.upsert`
  - a session deleted: `session.delete`
  - a game created, a game's `sgdb_id` changed, a game restored: `game.resolve` ([ADR 0045])
- Rows are written only for an account whose status is `active` or `needs_reauth`. Session upserts are written only
  while `session_sync = 'on'`. Running sessions never are.
- (lead) A `session.delete` is written whenever an account row exists, in any status and with either `session_sync`
  value. Reason: the session may have reached the server earlier, and a deleted session must not stay there. A
  tombstone for a session the server never got is harmless: unknown IDs are fine.
- (lead) The session payload is read from the database at send time. A missing row skips the upsert. Reason: the
  outbox holds no copy that can go stale, and a session deleted in the meantime is not sent.
- (lead) A delete removes a pending `session.upsert` of the same session, and always writes the tombstone. Reason: an
  earlier attempt of the upsert may have reached the server although its answer was lost.

### The backfill

- On first connect the desktop asks: **All sessions**, **From now on** or **None**.
  - **All** enqueues every ended session of the games that are not deleted, in chunks.
  - **From now on** enqueues nothing now.
  - **None** sets `session_sync = 'off'`.
- Settings → Cloud can turn session sync on or off, and run **Upload all history** later.

### The batch API

`POST /api/v1/sessions:batch` (bearer) takes at most 500 items:
`{ local_session_id, local_game_id, started_at, ended_at, source, visibility }`.

- (lead) Times are RFC 3339 UTC strings with milliseconds (`2026-12-18T10:00:00.000Z`), in every protocol type.
  Reason: one readable format that both serde and the generated TypeScript types handle, with the desktop's
  millisecond precision.
- (lead) The body limit is 256 KiB for this route and for `games:resolve`. Reason: 500 sessions or 200 games do not fit
  in 64 KiB, and [ADR 0039] says that bigger routes get their own limit.
- The answer has one entry per item:
  - `stored`
  - `duplicate`
  - `rejected { code }`: permanent; the desktop drops the row
  - `not_mapped`: transient; the desktop waits, clears the mapping and resolves the game again
- The checks of [sync.md § Sessions]: `ended_at` after `started_at` (`sessions.invalid_range`), `ended_at` at most
  5 minutes after now (`sessions.in_future`), `started_at` from 2000-01-01 on (`sessions.too_old`), at most 7 days
  long (`sessions.too_long`), `source` in `tracked`, `manual`, `imported`, and `visibility` in `public`, `private`
  (`validation.invalid_body`).
- The insert is `ON CONFLICT DO NOTHING`. It covers `(device_id, local_session_id)` and the partial unique index on
  `(user_id, local_session_id)` for imported sessions. No row inserted: `duplicate`. Sessions are never edited.
- (lead) **Effective visibility in M6:** `public` only when the desktop sent `public`, the user's
  `default_visibility` is `public`, and `private_mode_until` is `NULL` or past. Reason: M8 adds
  `private_mode_periods` and the full rule; until then the current setting is the strictest rule the server can apply,
  and a stale `public` never leaks.

### Tombstones

(lead) `POST /api/v1/sessions:delete` (bearer) takes at most 500 `local_session_id`s. It deletes only the rows of the
calling device (`device_id = me`). Unknown IDs are fine. The answer is `{ deleted }`, the number of rows. Reason: a
batch like the upserts, and a device can delete only what it sent. A known edge: an imported session that another
device stored first is not deleted.

### The worker

(lead) One tokio task in `desktop-core`. Reason: one place owns the outbox order, the backoff and the token refresh.

- **Triggers:** the core starts; an outbox write (debounced 5 s); every 10 minutes; **Sync now**.
- **A run:** check the versions (`server-info`); refresh when the access token is missing or expires within 60 s; send
  the `game.resolve` rows (200 per call); then the tombstones; then the upserts (500 per call). Oldest first.
- **Backoff per row:** `next_attempt_at = now + min(30 s × 2^attempts, 1 h)`, with ±20 % jitter. A network error of the
  whole run uses the same formula on the worker. `429` and `503` wait at least `Retry-After`, capped at 1 hour.
- **`401 auth.token_expired`:** refresh, then retry once.
- (lead) **Any other `401 auth.unauthenticated`:** refresh once, as above. Reason: the device or its session may have
  been revoked; the refresh then fails with `401`, and the account goes to `needs_reauth` by the one path below.
- **Refresh** runs one at a time (a mutex). A network error during a refresh retries with the same refresh token while
  under 2 minutes. The new refresh token is written to the credential store before the new access token is used. A
  refresh `401` sets `needs_reauth`, deletes the stored token, stops the worker for the account and emits an event;
  the UI shows a banner with **Re-pair**.
- **Version mismatch:** pause, emit, touch no data. Checked again on **Sync now** and at the next start.
- **A rejected row:** delete it from the outbox, add it to `sync_rejection`, log it.

### Events and the UI

- `cloud-sync-changed` carries `{ status, pending, last_synced_at, paused_reason?, last_error? }`.
- The UI shows "N changes waiting" in Settings → Cloud, and a small indicator in the app header while N is above 0.

### Purge

Purging a game ([ADR 0050]) enqueues the tombstones of its sessions and removes its mapping.

## Consequences

- Tracking never waits for the network. A session that ends offline reaches the server at the next run.
- A retry never stores a session twice, and a session that the server refuses does not block the outbox.
- A user can keep history off the server (**None**), and turn it on later with **Upload all history**.
- Before M8, a session that was played in private mode but synced after private mode ended can be stored as `public`
  only if the desktop sent `public`; the desktop records the mode at session start, so a private session stays
  private.
- A lost refresh answer costs one retry, not a new pairing.

[ADR 0039]: 0039-http-hardening-headers-limits-proxies-rate-limits.md
[ADR 0045]: 0045-game-identity-and-mapping.md
[ADR 0050]: 0050-the-deleted-games-view-on-the-desktop.md
[desktop-schema.md]: ../data/desktop-schema.md
[sync.md § Sessions]: ../architecture/sync.md#sessions
