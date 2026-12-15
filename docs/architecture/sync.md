# Desktop ↔ cloud sync

## Principles

1. **The desktop is the source of truth** for its own games, sessions and snapshots. The cloud holds a copy, plus the
   user-level data that no single device owns: the canonical game mapping, the profile picture, and privacy settings.
2. **Offline first.** Every change that needs to reach the cloud is written to the local `sync_outbox` table in the
   same transaction as the change itself. A sync worker drains the outbox when the account is reachable. Losing
   network never blocks tracking or backups.
3. **Idempotent and retry-safe.** Every push carries a client-made ID: `local_session_id`, `client_snapshot_id` or
   `local_game_id`. The server upserts on `(device_id, client_id)`, so the desktop can retry any request blindly.
4. **No server-to-desktop push in v1.** The desktop polls. It syncs on startup, on each outbox write (debounced
   5 s), and every 10 minutes. Presence is the only near-real-time channel, and it only goes up from the desktop.

## Connecting

1. The user enters the server URL. The desktop normalizes it, calls `server-info`, checks the version range, and shows
   the plain-HTTP warning if it applies.
   - If the user typed no scheme, the desktop uses `https://`. It never falls back to `http://` on its own, because an
     attacker on the network could make the HTTPS attempt fail on purpose.
   - A URL with user info (`user:pass@host`) is rejected.
   - The scheme is pinned to the account. If an account was paired over HTTPS, the desktop refuses to talk to it over
     HTTP later. Moving a server from HTTP to HTTPS updates the account. The other direction needs a new pairing.
2. PKCE pairing runs ([cloud.md § Desktop pairing](cloud.md#desktop-pairing-oauth-20-authorization-code-with-pkce)).
3. The desktop stores a `cloud_accounts` row and keeps the refresh token in the OS credential store.
4. The first sync starts: game mapping, then a backfill of sessions, then snapshots, if the user agrees.

Disconnecting revokes the device's session on the server, if the server is reachable, and deletes the local tokens.
Synced data stays on the server until the user deletes it there.

## Game mapping

The server must know which `user_game` each local game belongs to before it accepts sessions or snapshots for that
game.

```
for the local games without a mapping for this account, up to 200 per call:
  POST /api/v1/devices/me/games:resolve
       [{ local_game_id, name, sgdb_id?, process_names[], imported?: { legacy_key, seconds } }, …]

  server, for each game:
    if sgdb_id is present:
        find or create the catalog game for (sgdb, sgdb_id)
        find or create the user_game for (user, that game)
        → mapped automatically
    else:
        return candidates: the user's existing user_games (identified and
        unidentified), ranked by name similarity and process name overlap
        → needs a decision from the user
```

The server does not search SGDB during this call. The desktop asks for SGDB results (`/sgdb/search`) only when the user
opens the Identify game dialog for a game. A first sync with hundreds of unidentified games then takes a few requests,
instead of hundreds of round trips and hundreds of SGDB searches against the shared key.

When the server needs a decision, the desktop shows the **Identify game** dialog:

| User choice                             | Effect                                                                                                    |
|-----------------------------------------|-----------------------------------------------------------------------------------------------------------|
| An existing identified `user_game`      | Map to it. The desktop copies `sgdb_id` to the local game, so shared stats start working.                |
| An existing unidentified `user_game`    | Map to it. The game stays unidentified.                                                                   |
| An SGDB search result                   | Create or reuse a catalog game and a `user_game`, then map to it. The local `sgdb_id` is set.             |
| "Keep as unidentified"                  | Create a new `user_game` with `game_id = NULL`. It syncs and backs up, but does not appear in shared stats. |

The dialog says plainly that an unidentified or wrongly identified game can attach to the wrong shared stats or save
history. Users can re-identify a game later from either side.

**Adding a game while connected.** If the user has `user_games` with snapshots on the server, the add-game flow asks:
"Restore saves from an existing game?" The list shows the user's existing `user_games`, identified or not, with their
latest snapshot dates. Picking one maps the new local game to it (copying its `sgdb_id` if it has one) and offers to
restore the latest snapshot into the save path once the user sets one.

## Sessions

- When a session closes, its row goes into the outbox. Running sessions do not; presence covers them.
- **Push:** `POST /api/v1/sessions:batch` with up to 500 sessions:
  `{ local_session_id, local_game_id, started_at, ended_at, source, visibility }`. The server resolves
  `local_game_id` through `device_game_mappings`.
- A session whose game has no mapping yet waits in the outbox until the game is mapped.
- **Server-side checks.** The server rejects a session when:
  - `ended_at` is not after `started_at`
  - `ended_at` is more than 5 minutes in the future
  - `started_at` is before 2000-01-01
  - the session is longer than 7 days

  An imported offset must be between 0 and 360 000 000 seconds (100 000 h). The batch response reports each rejected
  row as a permanent failure, so the desktop removes it from the outbox and does not retry it forever. The checks
  are the same for every `source`. They catch bugs and corrupt data. They do not try to catch users who lie about
  their playtime ([ADR 0010]).
- **Imported sessions dedupe per user.** A session with `source = 'imported'` has an ID derived from the v2 data
  ([legacy-import.md § Stable IDs](../legacy-import.md#stable-ids)). The server stores it only if this user has no
  imported session with the same `local_session_id` yet, on any device. Re-sending it from a second PC succeeds, but
  stores nothing.
- The server decides each session's effective visibility
  ([cloud.md § Presence](cloud.md#presence-and-public-stats)).
- **Backfill.** On first connect, the desktop asks whether to upload history:
  - all sessions,
  - sessions from now on only, or
  - none.
- **Deletes.** A session deleted locally sends a tombstone (`DELETE` by `local_session_id`).
- **Legacy offsets.** `game.imported_seconds` and `game.legacy_key` are sent with the game-mapping request. The server
  stores them in `imported_offsets`, keyed by `(user_id, legacy_key)`. If the key already exists for this user, the
  server keeps the first row. The offset belongs to the `user_game` that its first device mapped it to, and follows
  that device's mapping if the game is re-identified later. The offset never becomes a session.
- **Totals.** The total for a `user_game` is its sessions, with overlapping time counted once, plus its imported
  offsets ([cloud.md § Rankings](cloud.md#rankings)).

## Snapshots

1. The outbox entry `snapshot.upload(snapshot_id)` is created when a local snapshot is created, if the game's
   backup config has `cloud_sync = true`.
2. The worker sends `POST /api/v1/blobs:check` with the snapshot's hashes, at most 1 000 per call. The server returns
   the missing ones.
3. The worker uploads each missing blob with the resumable protocol, and stores the upload offset locally, so a
   restart resumes the upload.
4. The worker commits the snapshot with `POST /user-games/{id}/snapshots`.
5. The worker marks the local snapshot `cloud_synced_at`.

**Restore from cloud.** The desktop lists the server snapshots for the mapped `user_game`, downloads the missing
blobs into the local blob store, creates a local snapshot from the server manifest, and then runs the normal local
restore. A cloud restore is therefore also a local snapshot, and gets the same safety checks and `pre_restore` backup.

The desktop does not trust the server more than a local file:

- It hashes each blob while it downloads, and stores the blob only if the SHA-256 matches. The local blob store
  treats a file name as the hash of its content. A blob stored under the wrong name would silently corrupt every
  snapshot that shares it, local ones included.
- It validates every path in the server manifest with the same rules as a local restore, before it writes anything.

**Deletes do not sync in either direction.** Local retention and cloud retention run independently. A snapshot that
expires locally may still exist in the cloud, and the other way round. This is deliberate: one side stays a backup of
the other.

## Profile and settings

- **Profile picture:** last write wins, by `profile_picture_updated_at` ([cloud.md § Profile pictures](cloud.md#profile-pictures)).
- **Privacy** (default visibility, private session): the server is authoritative. The desktop reads it on every sync
  and writes it through the API. If the server cannot be reached, the desktop's change waits in the outbox. The server
  also enforces privacy when data arrives: a stale `public` from the desktop never overrides a private setting on the
  server ([cloud.md § Presence](cloud.md#presence-and-public-stats)).
- Themes and desktop settings do not sync in v1.

## Failure matrix

| Situation                                 | Behavior                                                                      |
|-------------------------------------------|-------------------------------------------------------------------------------|
| Server unreachable                        | The outbox grows. The UI shows "N changes waiting". Tracking is unaffected.   |
| Access token expired                      | Refresh, then retry once.                                                     |
| Refresh response lost                     | Retry with the same refresh token within 2 minutes. The server returns the same new pair. |
| Refresh token rejected (revoked, or replayed after the grace window) | Mark the account `needs_reauth`, stop the worker, and show a banner to re-pair. |
| `429` or `503`                            | Wait at least as long as `Retry-After` says, then go on with the usual backoff. |
| A row rejected by the server checks       | Drop it from the outbox, log it, and show it in the sync details. Never retry it. |
| Server too old or too new                 | Stop the worker and show a version message. No data is touched.               |
| `422` missing blobs on commit             | Upload the missing blobs, then retry the commit.                              |
| Device lost `can_upload`                  | Pause snapshot uploads, keep the outbox entries, and show a notice.           |
| Mapping deleted on the server             | Clear the local mapping and run game mapping again.                           |

[ADR 0010]: ../decisions/0010-rankings-count-every-source.md
