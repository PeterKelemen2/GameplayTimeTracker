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
2. PKCE pairing runs ([cloud.md § Desktop pairing](cloud.md#desktop-pairing-oauth-20-authorization-code-with-pkce)).
3. The desktop stores a `cloud_accounts` row and keeps the refresh token in the OS credential store.
4. The first sync starts: game mapping, then a backfill of sessions, then snapshots, if the user agrees.

Disconnecting revokes the device's session on the server, if the server is reachable, and deletes the local tokens.
Synced data stays on the server until the user deletes it there.

## Game mapping

The server must know which `user_game` each local game belongs to before it accepts sessions or snapshots for that
game.

```
for each local game without a mapping for this account:
  POST /api/v1/devices/me/games/resolve
       { local_game_id, name, sgdb_id?, process_names[], imported_seconds }

  server:
    if sgdb_id is present:
        find or create the catalog game for (sgdb, sgdb_id)
        find or create the user_game for (user, that game)
        → mapped automatically
    else:
        return candidates:
          - the user's existing user_games (identified and unidentified),
            ranked by name similarity and process name overlap
          - the top SGDB search results for the name
        → needs a decision from the user
```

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
- **Backfill.** On first connect, the desktop asks whether to upload history:
  - all sessions,
  - sessions from now on only, or
  - none.
- **Deletes.** A session deleted locally sends a tombstone (`DELETE` by `local_session_id`).
- **Legacy offsets.** `game.imported_seconds` is sent with the game-mapping request and stored in
  `device_game_mappings.imported_seconds`. The total for a `user_game` is the sum of its sessions plus these offsets
  over all its devices. The offset never becomes a session.

## Snapshots

1. The outbox entry `snapshot.upload(snapshot_id)` is created when a local snapshot is created, if the game's
   backup config has `cloud_sync = true`.
2. The worker sends `POST /api/v1/blobs:check` with the snapshot's hashes. The server returns the missing ones.
3. The worker uploads each missing blob with the resumable protocol, and stores the upload offset locally, so a
   restart resumes the upload.
4. The worker commits the snapshot with `POST /user-games/{id}/snapshots`.
5. The worker marks the local snapshot `cloud_synced_at`.

**Restore from cloud.** The desktop lists the server snapshots for the mapped `user_game`, downloads the missing
blobs into the local blob store, creates a local snapshot from the server manifest, and then runs the normal local
restore. A cloud restore is therefore also a local snapshot, and gets the same safety checks and `pre_restore` backup.

**Deletes do not sync in either direction.** Local retention and cloud retention run independently. A snapshot that
expires locally may still exist in the cloud, and the other way round. This is deliberate: one side stays a backup of
the other.

## Profile and settings

- **Profile picture:** last write wins, by `profile_picture_updated_at` ([cloud.md § Profile pictures](cloud.md#profile-pictures)).
- **Privacy** (default visibility, private session): the server is authoritative. The desktop reads it on every sync
  and writes it through the API. If the server cannot be reached, the desktop's change waits in the outbox.
- Themes and desktop settings do not sync in v1.

## Failure matrix

| Situation                                 | Behavior                                                                      |
|-------------------------------------------|-------------------------------------------------------------------------------|
| Server unreachable                        | The outbox grows. The UI shows "N changes waiting". Tracking is unaffected.   |
| Access token expired                      | Refresh, then retry once.                                                     |
| Refresh token rejected (revoked or reused)| Mark the account `needs_reauth`, stop the worker, and show a banner to re-pair. |
| Server too old or too new                 | Stop the worker and show a version message. No data is touched.               |
| `422` missing blobs on commit             | Upload the missing blobs, then retry the commit.                              |
| Device lost `can_upload`                  | Pause snapshot uploads, keep the outbox entries, and show a notice.           |
| Mapping deleted on the server             | Clear the local mapping and run game mapping again.                           |
